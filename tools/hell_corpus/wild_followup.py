#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay every page of every incomplete file from the first full sweep."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path

from pdf_writer import ROOT
from report import ENGINES, outcome_digest, validate_measurements
from wild_compare import summary, validate as validate_full
from wild_fetch import write_json
from wild_report import PUBLISHED


def targets(original):
    return [r for r in original["documents"] if not all(
        r[e]["rendered"] and r[e]["text_ok"] for e in ENGINES)]


def validate(data, raw):
    old = json.loads(raw)
    validate_full(old, PUBLISHED / "manifest.json")
    run, rows = data["run"], data["documents"]
    if (run["original_sha256"] != sha256(raw).hexdigest() or run["rounds"] or
            run["selection"] != sorted(r["id"] for r in targets(old)) or
            run["pdfjs_zip_sha256"] != old["run"]["pdfjs_zip_sha256"]):
        raise ValueError("different reference")
    for prior, row in zip(targets(old), rows, strict=True):
        for k in ("id", "sha256", "width", "pages", "indices", "tile"):
            if row[k] != prior[k]:
                raise ValueError("wrong target")
        for e in ENGINES:
            if not row[e]["rendered"] or not row[e]["text_ok"] or row[e].get("errors"):
                raise ValueError(f"incomplete {row['id']} {e}")
        for k in ("rgba_sha256", "text_sha256"):
            if row["native"][k] != row["wasm"][k] or row["pdfjs"][k] != prior["pdfjs"][k]:
                raise ValueError("different captures")
        if row["native"]["text_sha256"] != prior["native"]["text_sha256"]:
            raise ValueError("text changed")
    validate_measurements(rows, run, sampled=True)
    if outcome_digest(data) != data["outcomes_sha256"] or summary(rows) != data["summary"]:
        raise ValueError("outcome drift")


def main():
    import run_benchmark as bench
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--node", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    raw = (PUBLISHED / "all-6729.json").read_bytes()
    prior = targets(json.loads(raw))
    args.library = args.library.resolve(strict=True)
    args.work = args.work.resolve()
    args.only = [r["id"] for r in prior]
    args.wild_manifest = PUBLISHED / "manifest.json"
    args.rounds, args.idle_percent, args.timeout = 0, 100, 240
    plan, run, node = bench.prepare(args)
    run.update(original_sha256=sha256(raw).hexdigest(), scope="all-failed-files",
               followup_sha256=bench.digest(Path(__file__)))

    def capture(i):
        row = bench.run_document(args, node, dict(plan[i], indices=prior[i]["indices"]), i)
        for e in ENGINES:
            row[e].pop("timings", None)
        print(row["id"], row["native"]["targets"], row["wasm"]["targets"], row["pages"], flush=True)
        return row

    with ThreadPoolExecutor(max_workers=4) as workers:
        rows = list(workers.map(capture, range(len(plan))))
    data = dict(schema=1, run=run, documents=rows, summary=summary(rows))
    data["outcomes_sha256"] = outcome_digest(data)
    write_json(args.work / "full-retry.json", data)
    validate(data, raw)
    write_json(args.out, data)
    print(data["summary"])


if __name__ == "__main__":
    main()
