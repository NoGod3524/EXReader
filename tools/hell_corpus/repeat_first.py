# SPDX-License-Identifier: MIT
"""Repeat first-page measurements on the slowest file of a frozen native panel."""
from argparse import ArgumentParser
from hashlib import sha256
from pathlib import Path
from statistics import median
import json
import platform
import subprocess
import tempfile

from independent import run_one
from run_benchmark import ROOT, digest, timestamp


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    work = args.work.resolve()
    base = ROOT / "docs/validation/blind-2"
    panel = (base / "native-profile.jsonl").read_bytes()
    prior = [json.loads(line) for line in panel.splitlines()[1:]]
    name = max(prior, key=lambda r: r["runs"]["native"]["trials"][0][1])["id"]
    docs = json.loads((base / "manifest.json").read_bytes())["documents"]
    doc = next(item for item in docs if item["id"] == name)
    path = (work / "corpus" / doc["file"]).resolve()
    if not path.is_relative_to(work / "corpus") or digest(path) != doc["sha256"]:
        raise ValueError(name)
    libs = {"baseline": args.baseline.resolve(), "native": work / "native/libexreader.dll"}
    engines = ["baseline", "native", "pdfium", "mupdf"]
    timings = {k: [] for k in engines}
    hashes = {}
    row = dict(doc, indices=[0], tile=None)
    with args.out.open("x", encoding="utf8") as out:
        meta = dict(start=timestamp(), id=name, sha256=doc["sha256"], width=640,
                    git=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
                    panel=sha256(panel).hexdigest(), os=platform.platform(),
                    libraries={k: digest(v) for k, v in libs.items()})
        print(json.dumps(meta), file=out)
        for i in range(8):
            order = engines[i % 4:] + engines[:i % 4]
            if i >= 4:
                order.reverse()
            results = {}
            with tempfile.TemporaryDirectory(dir=work) as temp:
                for key in order:
                    engine = "native" if key in libs else key
                    run, _, _ = run_one(engine, Path(temp)/key, row, path, work/"node", None,
                                        libs.get(key, libs["native"]))
                    if run.get("errors") or not run["rendered"] or not run["text_ok"]:
                        raise ValueError((key, run.get("errors")))
                    pair = (run["rgba_sha256"], run["text_sha256"])
                    if hashes.setdefault(engine, pair) != pair:
                        raise ValueError((key, "output changed"))
                    timings[key].append(run["trials"][0][1])
                    results[key] = run
            print(json.dumps(dict(round=i, runs=results)), file=out, flush=True)
        summary = dict(first_ms={k: median(v) for k, v in timings.items()}, end=timestamp())
        print(json.dumps(summary), file=out)
        print(summary)


if __name__ == "__main__":
    main()
