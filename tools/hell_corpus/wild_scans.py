#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay every page of both ACL archive cohorts against the frozen reference."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from statistics import mean

from pdf_writer import ROOT
from wild_fetch import write_json
from wild_scorecard import read

HERE = Path(__file__).with_name("wild")
GROUP = "acl-archive"


def reference():
    for cohort in ("first", "second"):
        for row in read("full/" + cohort + ".json")["documents"]:
            if row["category"] == GROUP:
                yield row


def summarize(data):
    rows = data["documents"]
    originals = list(reference())
    if len(rows) != len(originals) or len(rows) != 200:
        raise ValueError("incomplete ACL archive study")
    for before, after in zip(originals, rows, strict=True):
        if (any(before[k] != after[k] for k in ("id", "sha256", "pages")) or
                after["pdfjs"] != before["pdfjs"]["rgba_sha256"] or
                len(after["ssim"]) != after["pages"] or
                any(not -1 <= x <= 1 for x in after["ssim"]) or not 0 <= after["mae"] <= 255 or
                len(bytes.fromhex(after["native"])) != 32 or after["native"] != after["wasm"]):
            raise ValueError("inconsistent comparison " + before["id"])
    old = [r["native"]["vs_pdfjs"] for r in originals]
    return dict(files=len(rows), pages=sum(r["pages"] for r in rows),
                before_ssim=mean(r["ssim"] for r in old), after_ssim=mean(mean(r["ssim"]) for r in rows),
                before_mae=mean(r["mae"] for r in old), after_mae=mean(r["mae"] for r in rows),
                improved=sum(mean(r["ssim"]) > p["ssim"] for p, r in zip(old, rows)),
                lower=sum(mean(r["ssim"]) < p["ssim"] for p, r in zip(old, rows)))


def replay(args):
    import run_benchmark as bench
    originals = list(reference())
    args.work = args.work.resolve()
    args.library = args.library.resolve(strict=True)
    args.node, args.only, args.rounds, args.idle_percent, args.timeout = None, [GROUP], 0, 100, 240
    targets, runs = [], []
    for folder in (HERE, HERE / "holdout"):
        args.wild_manifest = folder / "manifest.json"
        rows, run, node = bench.prepare(args)
        for row in rows:
            row["indices"] = list(range(row["pages"]))
        targets.extend(rows)
        runs.append(run)
    if [r["sha256"] for r in originals] != [r["sha256"] for r in targets]:
        raise ValueError("archive cohort changed")

    def measure(i):
        row = bench.run_document(args, node, targets[i], i)
        for engine in bench.ENGINES:
            actual = row[engine]
            if not actual["rendered"] or actual["targets"] != row["pages"] or actual.get("errors"):
                raise ValueError("incomplete rendering " + row["id"])
        scores = row["native"]["vs_pdfjs"]
        if row["pdfjs"]["rgba_sha256"] != originals[i]["pdfjs"]["rgba_sha256"]:
            raise ValueError("reference output changed " + row["id"])
        if row["native"]["rgba_sha256"] != row["wasm"]["rgba_sha256"]:
            raise ValueError("native/web mismatch " + row["id"])
        return dict(id=row["id"], sha256=row["sha256"], pages=row["pages"],
                    ssim=scores.get("ssim_by_target", [scores["ssim"]]), mae=scores["mae"],
                    **{e: row[e]["rgba_sha256"] for e in bench.ENGINES})

    measured = []
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for row in pool.map(measure, range(len(targets))):
            measured.append(row)
            if len(measured) % 10 == 0:
                print(len(measured), row["id"], sum(r["pages"] for r in measured), flush=True)
    for run in runs:
        if (bench.digest(ROOT / "wasm/exreader.wasm") != run["wasm_sha256"] or
                bench.digest(args.library) != run["native_sha256"]):
            raise ValueError("engine changed during replay")
    data = dict(runs=runs, documents=measured)
    data["summary"] = summarize(data)
    return data


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--library", type=Path)
    ap.add_argument("--work", type=Path, default=ROOT / "build/wild")
    ap.add_argument("--jobs", type=int, default=3)
    ap.add_argument("--out", type=Path)
    ap.add_argument("--check", type=Path)
    args = ap.parse_args()
    if args.check:
        data = json.loads(args.check.read_bytes())
        if data["summary"] != summarize(data):
            raise ValueError("summary mismatch")
    elif args.library and args.out:
        data = replay(args)
        write_json(args.out, data)
    else:
        ap.error("supply --check or --library and --out")
    print(data["summary"])


if __name__ == "__main__":
    main()
