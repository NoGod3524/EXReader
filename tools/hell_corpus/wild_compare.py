#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Full pages or a reserved sample. Parallel correctness checks without timed trials."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from pathlib import Path

from pdf_writer import ROOT
from report import ENGINES, outcome_digest, validate_measurements
from wild_report import audit_selection, group_stats, issues
from wild_fetch import write_json


def plan(manifest, all_pages):
    rows = audit_selection(manifest)
    if all_pages:
        for row in rows:
            if not row["pages"]:
                raise ValueError("independent page count required for a full check")
            row["indices"] = list(range(row["pages"]))
    return rows


def summary(rows):
    groups = group_stats(rows)
    fields = ("opened", "rendered", "captured_pages", "text_ok", "exits", "timeouts")
    pairs = ("visual_pairs", "ssim", "mae", "text_nonempty", "text_nonempty_exact", "similarity")
    info = {k: groups[k] for k in ("sampled_pages", "pixels_agreement", "text_agreement")}
    for e in ENGINES:
        info[e] = {k: groups[e][k] for k in fields + (() if e == "pdfjs" else pairs)}
        info[e]["white_pages"] = sum(len(r[e].get("white_targets", [])) for r in rows)
    return info


def validate(data, manifest):
    run, rows = data["run"], data["documents"]
    if (run["manifest_sha256"] != sha256(manifest.read_bytes()).hexdigest() or
            run["rounds"] or run["selection"] or run["scope"] not in ("all", "sample")):
        raise ValueError("wrong study identity")
    for r, target in zip(rows, plan(manifest, run["scope"] == "all"), strict=True):
        if any(r[k] != v for k, v in target.items()):
            raise ValueError(f"changed target {target['id']}")
        for e in ENGINES:
            item = r[e]
            if "timings" in item or item["targets"] != len(item.get("sizes", [])):
                raise ValueError("incorrect measured slots")
            if e != "pdfjs" and "ssim" in item["vs_pdfjs"]:
                if (item["sizes"] != r["pdfjs"]["sizes"] or
                        sum(w*h for w,h in item["sizes"]) != item["vs_pdfjs"]["pixels"]):
                    raise ValueError("unpaired pixels")
    validate_measurements(rows, run, sampled=True)
    if (summary(rows) != data["summary"] or outcome_digest(data) != data["outcomes_sha256"]
            or issues(rows) != data["issues"]):
        raise ValueError("wrong outcome digest or statistics")


def main():
    import run_benchmark as bench
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--wild-manifest", type=Path, required=True)
    parser.add_argument("--scope", choices=["all", "sample"], required=True)
    parser.add_argument("--node", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--resume", action="store_true")
    args = parser.parse_args()
    args.library = args.library.resolve(strict=True)
    args.work = args.work.resolve()
    args.only, args.rounds, args.idle_percent, args.timeout = [], 0, 100, 240
    rows = plan(args.wild_manifest, args.scope == "all")
    _, run, node = bench.prepare(args)
    run.update(scope=args.scope, comparison_sha256=bench.digest(Path(__file__)))
    temp = args.work / (args.out.stem + "-captures")
    temp.mkdir(exist_ok=True)
    identity = temp / "run.json"
    if args.resume:
        if json.loads(identity.read_bytes()) != run:
            raise ValueError("checkpoint settings or binary changed")
    else:
        if identity.exists():
            raise ValueError("use --resume or a different output name")
        write_json(identity, run)

    def perform(i):
        path = temp / f"{i}.json"
        if args.resume and path.exists():
            return json.loads(path.read_bytes())
        item = bench.run_document(args, node, rows[i], i)
        for engine in ENGINES:
            item[engine].pop("timings", None)
        scratch = path.with_suffix(".tmp")
        write_json(scratch, item)
        scratch.replace(path)
        return item

    measured = []
    with ThreadPoolExecutor(max_workers=args.jobs) as workers:
        for i, row in enumerate(workers.map(perform, range(len(rows))), 1):
            measured.append(row)
            if i % 10 == 0 or any(row[e].get("errors") for e in ENGINES):
                print(i, row["id"], sum(r["native"]["targets"] for r in measured),
                      {e:row[e]["errors"][:2] for e in ENGINES if row[e].get("errors")}, flush=True)
    data = dict(schema=1, run=run, documents=measured, summary=summary(measured), issues=issues(measured))
    data["outcomes_sha256"] = outcome_digest(data)
    validate(data, args.wild_manifest)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    write_json(args.out, data)
    print(data["summary"])


if __name__ == "__main__":
    main()
