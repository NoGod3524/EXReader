#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare the generated corpus or a frozen sample of public PDF pages."""
import argparse
from datetime import datetime, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZipFile
import zlib

import numpy as np

from generate import generate
from metrics import capture, compare
from pdf_writer import ROOT

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from bench_engine import cpu_busy_percent, cpu_times, wait_idle  # noqa: E402

ENGINES = ("native", "wasm", "pdfjs")
ZIP = ROOT / "showcase/pdfjs.zip"
ZIP_HASH = "459e1217df43ab22096ec9dcf85c4bd580fc958b40b4ed4e1a4ff5d561e8fec8"


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def node_command(runtime, node):
    if node is None:
        local = runtime / "node_modules/node-win-x64/bin/node.exe"
        node = local if local.is_file() else shutil.which("node")
    if not node:
        raise RuntimeError("Node not found")
    command = [str(Path(node).resolve())]
    test = "if (typeof Math.sumPrecise !== 'function') process.exit(2)"
    if subprocess.run([*command, "-e", test]).returncode:
        command.append("--js-sum-precise")
        subprocess.run([*command, "-e", test], check=True)
    # Check both the wrapper and the platform binary before scheduling any jobs.
    subprocess.run([*command, "-e", "require('@napi-rs/canvas').createCanvas(1,1)"], cwd=runtime, check=True)
    return command


def cpu_name():
    if os.name == "nt":
        import winreg
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
            return winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
    return platform.processor() or platform.machine()


def build_info(library):
    """Record the actual compiler and configuration without publishing local paths."""
    cache = library.parent / "CMakeCache.txt"
    if not cache.is_file():
        return {}
    keys = ("CMAKE_GENERATOR", "CMAKE_BUILD_TYPE", "EXR_ENABLE_IMAGE_AVIF", "CMAKE_C_FLAGS_RELEASE")
    values = {line.split(":")[0]: line.split("=", 1)[1]
              for line in cache.read_text(encoding="utf-8").splitlines()
              if "=" in line and line.split(":")[0] in keys}
    for path in sorted((library.parent / "CMakeFiles").glob("*/CMakeCCompiler.cmake")):
        values["cmake"] = path.parent.name
        values.update(re.findall(r'set\((CMAKE_C_COMPILER_(?:ID|VERSION)) "([^"]+)"\)',
                                 path.read_text(encoding="utf-8")))
    return values


def prepare(args):
    work = args.work
    runtime = work / "node"
    if digest(ZIP) != ZIP_HASH:
        raise ValueError("unexpected showcase/pdfjs.zip, check the PDF.js version before comparing")
    canvas = runtime / "node_modules/@napi-rs/canvas/package.json"
    if not canvas.is_file() or json.loads(canvas.read_text(encoding="utf-8"))["version"] != "1.0.13":
        raise ValueError(f"install @napi-rs/canvas@1.0.13 under {runtime}")
    node = node_command(runtime, args.node)
    with ZipFile(ZIP) as archive:
        archive.extractall(runtime / "build/pdfjs")
    corpus = work / "corpus"
    wild = getattr(args, "wild_manifest", None)
    if wild:
        from wild_fetch import load_rows
        rows = load_rows(wild)
    else:
        rows = generate(corpus)["documents"]
    if args.only:
        matches = {r[k] for r in rows for k in ("id", "category")}
        unknown = set(args.only) - matches
        if unknown:
            raise ValueError(f"no such cases or categories: {sorted(unknown)}")
        rows = [r for r in rows if r["id"] in args.only or r["category"] in args.only]

    # Invalidate checkpoints when code, binaries, inputs, settings or host change.
    scripts = [HERE / f for f in ("run_benchmark.py", "metrics.py", "run_native.py", "run_pdfjs.mjs")]
    if wild:
        scripts.append(HERE / "wild_fetch.py")
        for row in rows:
            if digest(corpus / row["path"]) != row["sha256"]:
                raise ValueError(f"stale PDF: {row['id']}")
    scripts += [ROOT / f for f in ("tools/bench_engine.py", "tools/pdfjs_node.mjs", "showcase/native.py",
                                    "wasm/pdf.mjs", "wasm/exreader.js")]
    meta = dict(revision=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
                version=(ROOT / "VERSION").read_text().strip(), host=platform.platform(), cpu=cpu_name(),
                python=platform.python_version(), zlib=zlib.ZLIB_RUNTIME_VERSION, numpy=np.__version__,
                node=subprocess.check_output([*node, "-v"], text=True).strip(), node_flags=node[1:],
                node_sha256=digest(Path(node[0])),
                pdfjs="6.5.438", canvas="1.0.13", rounds=args.rounds, timeout_s=args.timeout,
                idle_percent=args.idle_percent, selection=sorted(args.only), build=build_info(args.library),
                native_sha256=digest(args.library), wasm_sha256=digest(ROOT / "wasm/exreader.wasm"),
                pdfjs_zip_sha256=ZIP_HASH, manifest_sha256=digest(wild or corpus / "manifest.json"),
                runner_sha256=sha256("".join(map(digest, scripts)).encode()).hexdigest())
    if wild:
        meta["sampling"] = "exreader-wild-v1"
    return rows, meta, node


def run_worker(args, node, row, name, directory, *, runtime=None, profile=False):
    directory.mkdir()
    job = dict(file=str(args.work / "corpus" / row["path"]), output=str(directory),
               sha256=row["sha256"], pages=row["pages"], width=row["width"], tile=row["tile"],
               rounds=args.rounds, library=str(args.library), engine=name)
    if profile:
        job["profile"] = True
    if "indices" in row:
        job["indices"] = row["indices"]
    if "region" in row:
        job["region"] = row["region"]
    path = directory / "job.json"
    path.write_text(json.dumps(job), encoding="utf-8")
    command = ([sys.executable, "-B", str(HERE / "run_native.py")] if name == "native" else
               [*node, str(HERE / "run_pdfjs.mjs")])
    failure = None
    try:
        proc = subprocess.run([*command, str(path)], cwd=runtime or args.work / "node", capture_output=True,
                              timeout=args.timeout)
        if proc.returncode:
            if proc.returncode in (1, 2):
                # Infrastructure errors are fatal. Do not turn a missing runtime
                # or a bad harness into hundreds of apparent engine failures.
                raise RuntimeError(f"{row['id']} {name}: {proc.stderr[-2500:].decode('utf-8', 'replace')}")
            failure = f"process exit {proc.returncode}"
    except subprocess.TimeoutExpired:
        failure = f"timeout after {args.timeout}s"
    if failure:
        raw = dict(pages=0, text=[], surfaces=[], timings=[], errors=[failure])
    else:
        raw = json.loads((directory / "result.json").read_text(encoding="utf-8"))
    result, normalized, frames = capture(directory, row, raw, args.rounds)
    if "region" in row:
        region = row["region"]
        if any((f["width"], f["height"]) != (region["w"], region["h"]) for f in frames.values()):
            raise ValueError("unexpected viewport dimensions")
    if profile:
        result["trials"] = raw.get("trials", [])
        result["text_pages"] = sum(isinstance(s, str) for s in raw["text"])
        if result["text_ok"]:
            # Hash each page before any normalization, including blank strings.
            result["utf8"] = [sha256(s.encode("utf-8")).hexdigest() for s in raw["text"]]
            result["replacements"] = sum(s.count("\ufffd") for s in raw["text"])
            result["replacement_pages"] = sum("\ufffd" in s for s in raw["text"])
            result["nulls"] = sum(s.count("\0") for s in raw["text"])
    return result, normalized, frames


def run_document(args, node, row, index):
    order = ENGINES[index % 3:] + ENGINES[:index % 3]
    if (index // 3) % 2:
        order = order[::-1]
    result = dict(row, order=list(order))
    if args.idle_percent < 100:
        idle = wait_idle(args.idle_percent, args.idle_timeout)
        if idle is None:
            raise RuntimeError(f"CPU above {args.idle_percent:g}% before {row['id']}. Retry with --resume.")
        result["pre_cpu_pct"] = round(idle, 2)
    with tempfile.TemporaryDirectory(prefix="doc-", dir=args.work) as temp:
        folder = Path(temp)
        before = cpu_times()
        outputs = {name: run_worker(args, node, row, name, folder / name) for name in order}
        result["cpu_pct"] = round(cpu_busy_percent(before, cpu_times()), 2)
        for name in ENGINES:
            result[name] = outputs[name][0]
            if name == "pdfjs":
                continue
            if name == "wasm" and outputs[name][1:] == outputs["native"][1:] and all(
                    result[name][k] == result["native"][k] for k in ("rendered", "text_ok")):
                result[name]["vs_pdfjs"] = result["native"]["vs_pdfjs"].copy()
            else:
                result[name]["vs_pdfjs"] = compare(outputs[name], outputs["pdfjs"], folder / name, folder / "pdfjs")
    return result


def timestamp():
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def run(args):
    rows, meta, node = prepare(args)
    prefix = ("wild-selection-" if args.only else "wild-") if args.wild_manifest else ""
    checkpoint = args.work / (prefix + "progress.jsonl")
    measured = []
    if args.resume:
        with checkpoint.open(encoding="utf-8") as src:
            header = json.loads(next(src))
            if header["run"] != meta:
                raise ValueError("checkpoint inputs, runner, host or settings have changed")
            measured = [json.loads(line) for line in src]
        if [r["id"] for r in measured] != [r["id"] for r in rows[:len(measured)]]:
            raise ValueError("checkpoint order mismatch")
    else:
        header = dict(schema=1, start_utc=timestamp(), run=meta)
        checkpoint.write_text(json.dumps(header) + "\n", encoding="utf-8", newline="\n")
    print(f"{len(rows)} PDFs, {args.rounds} trials, {meta['revision'][:9]}, {meta['node']}", flush=True)
    with checkpoint.open("a", encoding="utf-8", newline="\n") as progress:
        for index in range(len(measured), len(rows)):
            sample = run_document(args, node, rows[index], index)
            measured.append(sample)
            progress.write(json.dumps(sample, allow_nan=False) + "\n")
            progress.flush()
            status = " ".join(name + "=" + ("ok" if sample[name]["rendered"] else "failed") for name in ENGINES)
            print(f"{index+1}/{len(rows)} {sample['id']} {status} cpu {sample['cpu_pct']}%", flush=True)

    # Keep one full JSON object per document line for machine replay and local diffs.
    header["end_utc"] = timestamp()
    output = args.out or args.work / (prefix + "results.json")
    output.parent.mkdir(parents=True, exist_ok=True)
    prefix = json.dumps(header, indent=2)[:-2] + ',\n  "documents": [\n'
    lines = [json.dumps(r, allow_nan=False, separators=(",", ":")) for r in measured]
    output.write_text(prefix + ",\n".join("    " + s for s in lines) + "\n  ]\n}\n", encoding="utf-8", newline="\n")
    print(f"Wrote {output} ({digest(output)})")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path)
    parser.add_argument("--wild-manifest", type=Path, help="frozen public PDF sample from wild_fetch.py")
    parser.add_argument("--library", type=Path)
    parser.add_argument("--node", type=Path)
    parser.add_argument("--rounds", type=int, default=5, help="timed reopens after the capture pass")
    parser.add_argument("--only", action="append", default=[], help="category or full case ID, repeatable")
    parser.add_argument("--timeout", type=int, default=180, help="per worker in seconds")
    parser.add_argument("--idle-percent", type=float, default=25, help="maximum CPU load before a triplet, 100 disables")
    parser.add_argument("--idle-timeout", type=int, default=900)
    parser.add_argument("--resume", action="store_true", help="resume the matching progress.jsonl")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if min(args.rounds, args.timeout, args.idle_timeout) < 1 or not 0 < args.idle_percent <= 100:
        parser.error("rounds and timeouts must be positive, CPU threshold in (0, 100]")
    args.work = (args.work or ROOT / ("build/wild" if args.wild_manifest else "build/f5")).resolve()
    args.library = (args.library or args.work / "libexreader.dll").resolve(strict=True)
    run(args)


if __name__ == "__main__":
    main()
