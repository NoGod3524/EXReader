#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check every page of files that still failed after the OCR recheck."""
import argparse
import json
from pathlib import Path

from pdf_writer import ROOT
from report import ENGINES, outcome_digest, validate_measurements
from wild_fetch import write_json
from wild_recheck import replay, score
from wild_report import PUBLISHED


def targets():
    rows = replay((PUBLISHED / "results.json").read_bytes(), json.loads((PUBLISHED / "recheck.json").read_bytes()))
    return [dict(id=r["id"], sha256=r["sha256"], pages=r["pages"], indices=list(range(r["pages"])))
            for r in rows if not all(r[e]["rendered"] and r[e]["text_ok"] for e in ENGINES)]


def validate(data):
    rows = data["documents"]
    for row, target in zip(rows, targets(), strict=True):
        if any(row[k] != v for k, v in target.items()) or row["width"] != 640 or row["tile"] is not None:
            raise ValueError("unexpected full-paper target")
        for engine in ENGINES:
            item = row[engine]
            if not item["rendered"] or not item["text_ok"] or item.get("errors"):
                raise ValueError(f"incomplete {row['id']} {engine}: {item.get('errors')}")
            if len(item["sizes"]) != target["pages"]:
                raise ValueError("wrong number of captured pages")
        for key in ("rgba_sha256", "text_sha256", "vs_pdfjs"):
            if row["native"][key] != row["wasm"][key]:
                raise ValueError(f"Native / WASM {key} mismatch in {row['id']}")
    validate_measurements(rows, data["run"], sampled=True)
    if outcome_digest(data) != data["outcomes_sha256"] or score(rows) != data["score"]:
        raise ValueError("inconsistent full-paper evidence")


def main():
    import run_benchmark as bench
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", required=True, type=Path)
    parser.add_argument("--node", type=Path)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    args.work = args.work.resolve()
    args.library = args.library.resolve(strict=True)
    args.wild_manifest = PUBLISHED / "manifest.json"
    plan = targets()
    args.only = [item["id"] for item in plan]
    args.rounds, args.idle_percent, args.timeout = 0, 100, 180
    inputs, run, node = bench.prepare(args)
    run.update(sampling="all-pages-of-previous-failures", previous_sha256=bench.digest(PUBLISHED / "recheck.json"),
               full_runner_sha256=bench.digest(Path(__file__)))
    rows = []
    for i, (row, target) in enumerate(zip(inputs, plan, strict=True)):
        item = bench.run_document(args, node, dict(row, indices=target["indices"]), i)
        for engine in ENGINES:
            item[engine].pop("timings", None)
        rows.append(item)
        print(item["id"], *(f"{e}={item[e]['targets']}/{item['pages']}" for e in ENGINES), flush=True)
    data = dict(schema=1, run=run, documents=rows, score=score(rows))
    data["outcomes_sha256"] = outcome_digest(data)
    write_json(args.work / "full-recheck.json", data)
    validate(data)
    if args.out:
        write_json(args.out, data)
    print(data["score"])


if __name__ == "__main__":
    main()
