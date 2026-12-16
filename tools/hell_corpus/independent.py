# SPDX-License-Identifier: MIT
"""Append-only paired SDK benchmark. Run from the repository root."""
import argparse
from collections import defaultdict
import importlib.metadata as md
import json
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
from zipfile import ZipFile
from run_benchmark import (ROOT, HERE, ZIP, ZIP_HASH, digest, node_command,
                           cpu_name, build_info, timestamp)
from metrics import capture, compare

ENGINES = ["native", "pdfium", "mupdf", "wasm", "pdfjs"]
PAIRS = [("native", "pdfium"), ("native", "mupdf"), ("pdfium", "mupdf"),
         ("wasm", "pdfjs"), ("native", "wasm")]


def reference_inputs():
    """Describe the same installed wheels for both native timing protocols."""
    versions, binaries = {}, []
    for package in ["pypdfium2", "pymupdf", "numpy", "Pillow"]:
        dist = md.distribution(package)
        versions[package] = dist.version
        binaries.extend(Path(dist.locate_file(f)) for f in dist.files if f.suffix == ".dll")
    return versions, binaries


def run_one(name, directory, row, path, runtime, node, lib):
    directory.mkdir()
    job = dict(file=str(path), output=str(directory), sha256=row["sha256"],
               pages=row["pages"], width=640, tile=None, rounds=2,
               library=str(lib), engine=name, profile=True)
    if "indices" in row:
        job["indices"] = row["indices"]
    request = directory / "job.json"
    request.write_text(json.dumps(job), encoding="utf8")
    cmd = ([*node, HERE / "run_pdfjs.mjs"] if name in ("wasm", "pdfjs")
           else [sys.executable, "-B", HERE / ("run_native.py" if name == "native"
                                              else "reference_worker.py")])
    raw = dict(pages=0, text=[], surfaces=[], timings=[], errors=[])
    try:
        proc = subprocess.run([*cmd, request], cwd=runtime, capture_output=True, timeout=120)
        if proc.returncode:
            raw["errors"] = [f"worker exit {proc.returncode}",
                             proc.stderr.decode(errors="replace").splitlines()[-1:]]
        else:
            raw = json.loads((directory / "result.json").read_text(encoding="utf8"))
    except subprocess.TimeoutExpired:
        raw["errors"] = ["timeout 120s"]
    try:
        result = capture(directory, row, raw, 2)
    except ValueError as exc:
        result = (dict(opened=raw["pages"] > 0, rendered=False, text_ok=False,
                       errors=[*raw["errors"], str(exc)]), None, {})
    for key in ("init_ms", "trials"):
        if key in raw:
            result[0][key] = raw[key]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--manifest", type=Path, default=ROOT/"docs/validation/blind/manifest.json")
    parser.add_argument("--per-group", type=int, default=2, help="0 for all")
    parser.add_argument("--first-page", action="store_true")
    parser.add_argument("--native-only", action="store_true",
                        help="Rotate only EXReader Native, PDFium and MuPDF")
    parser.add_argument("--baseline", type=Path, help="Additional pre-change native library")
    args = parser.parse_args()
    work = args.work.resolve()
    runtime = work / "node"
    lib = work / "native/libexreader.dll"
    engines = ENGINES[:3] if args.native_only else ENGINES
    pairs_to_check = [(a, b) for a, b in PAIRS if a in engines and b in engines]
    baseline = args.baseline.resolve() if args.baseline else None
    if baseline:
        if not args.native_only:
            parser.error("--baseline requires --native-only")
        engines = ["baseline", *engines]
        pairs_to_check = [(a, b) for a in ("native", "baseline") for b in ("pdfium", "mupdf")]
    node = None
    if not args.native_only:
        if digest(ZIP) != ZIP_HASH:
            raise ValueError("Unexpected reference archive")
        with ZipFile(ZIP) as archive:
            archive.extractall(runtime / "build/pdfjs")
        node = node_command(runtime, None)
    binaries = [lib, Path(sys.executable)]
    if baseline:
        if baseline.name == lib.name:
            parser.error("use a distinct filename for the baseline library")
        binaries.append(baseline)
    if node:
        binaries.extend([ROOT/"wasm/exreader.wasm", ZIP, Path(node[0])])
    versions, references = reference_inputs()
    binaries.extend(references)
    if node:
        binaries.extend(runtime.glob("node_modules/@napi-rs/*/*.node"))
    meta = dict(start=timestamp(), cpu=cpu_name(), os=platform.platform(), build=build_info(lib),
                git=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                versions=versions, python=platform.python_version(),
                node=subprocess.check_output([node[0], "-v"], text=True).strip() if node else None,
                manifest=digest(args.manifest), per_group=args.per_group, first_page=args.first_page,
                files={f.name: [f.stat().st_size, digest(f)] for f in binaries})
    if baseline:
        from run_native import FONT
        meta["fallback_sha256"] = digest(runtime / "build/pdfjs" / FONT)
    groups = defaultdict(list)
    for doc in json.loads(args.manifest.read_text(encoding="utf8"))["documents"]:
        groups[doc["split"], doc["category"]].append(doc)
    with args.out.open("x", encoding="utf8") as out:
        print(json.dumps(meta), file=out, flush=True)
        i = 0
        for key in sorted(groups):
            for doc in sorted(groups[key], key=lambda r: r["id"])[:args.per_group or None]:
                path = (work / "corpus" / doc["file"]).resolve()
                if not path.is_relative_to(work / "corpus") or digest(path) != doc["sha256"]:
                    raise ValueError(doc["id"])
                row = dict(doc, tile=None)
                if args.first_page:
                    row["indices"] = [0]
                # Alternate A/B order as each pair moves around the references.
                offset = i % len(engines)
                order = engines[offset:] + engines[:offset]
                if baseline and i % 8 >= 4:
                    order.reverse()
                i += 1
                with tempfile.TemporaryDirectory(dir=work) as temp:
                    root = Path(temp)
                    data = {n: run_one("native" if n == "baseline" else n, root/n, row, path,
                                       runtime, node, baseline if n == "baseline" else lib)
                            for n in order}
                    pairs = {}
                    for a, b in pairs_to_check:
                        # Both libraries were independently timed and hashed.
                        # Avoid another large pixel comparison for equal output.
                        if a == "baseline" and all(data[a][0].get(k) and
                                                   data[a][0][k] == data["native"][0].get(k)
                                                   for k in ("rgba_sha256", "text_sha256")):
                            pairs[a+"-"+b] = pairs["native-"+b]
                        else:
                            pairs[a+"-"+b] = compare(data[a], data[b], root/a, root/b)
                    print(json.dumps(dict(id=doc["id"], split=key[0], category=key[1],
                                          runs={n: d[0] for n, d in data.items()}, pairs=pairs)),
                          file=out, flush=True)


if __name__ == "__main__":
    main()
