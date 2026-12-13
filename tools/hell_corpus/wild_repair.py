#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Recheck every page of incomplete holdout files and compact the separate sample replay."""
import argparse
from hashlib import sha256
import json
from pathlib import Path

from pdf_writer import ROOT
from report import ENGINES, outcome_digest, validate_measurements
from wild_compare import summary, validate
from wild_fetch import write_json
from wild_followup import targets
from wild_holdout import validate as validate_holdout
from wild_recheck import differences
from wild_report import PUBLISHED

FOLDER = PUBLISHED / "holdout"
MANIFEST = FOLDER / "manifest.json"
BLIND = FOLDER / "blind-500.json"


def original():
    validate_holdout(MANIFEST)
    data = json.loads(BLIND.read_bytes())
    validate(data, MANIFEST)
    return data


def check_full(data):
    old = original()
    run, rows = data["run"], data["documents"]
    selected = targets(old)
    if (run["scope"] != "all-failed-files" or run["rounds"] or
            run["selection"] != sorted(r["id"] for r in selected) or
            run["original_sha256"] != sha256(BLIND.read_bytes()).hexdigest() or
            any(run[k] != old["run"][k] for k in ("pdfjs_zip_sha256", "manifest_sha256"))):
        raise ValueError("wrong replay settings")
    for r, prior in zip(rows, selected, strict=True):
        if r["indices"] != list(range(prior["pages"])) or any(
                r[k] != prior[k] for k in ("id", "sha256", "pages", "width", "tile", "url")):
            raise ValueError("changed page plan")
        for e in ENGINES:
            m = r[e]
            if not m["rendered"] or not m["text_ok"] or m.get("errors") or m.get("white_targets"):
                raise ValueError(f"incomplete {e} on {r['id']}")
            if m["sizes"] != r["pdfjs"]["sizes"] or len(m["sizes"]) != r["pages"]:
                raise ValueError("unpaired captures")
        for k in ("text_sha256", "rgba_sha256"):
            if r["native"][k] != r["wasm"][k]:
                raise ValueError(f"different outputs on {r['id']}")
    validate_measurements(rows, run, sampled=True)
    if outcome_digest(data) != data["outcomes_sha256"] or summary(rows) != data["summary"]:
        raise ValueError("incorrect replay statistics")


def compact(data, full):
    old = original()
    validate(data, MANIFEST)
    check_full(full)
    if data["run"]["scope"] != "sample" or any(
            data["run"][k] != full["run"][k] for k in ("native_sha256", "wasm_sha256", "runner_sha256",
                                                         "node_sha256", "pdfjs_zip_sha256", "manifest_sha256")):
        raise ValueError("different builds")
    delta = differences(old["documents"], data["documents"])
    if set(delta) != {r["id"] for r in targets(old)} or data["issues"]:
        raise ValueError("unexpected holdout outcomes")
    peaks = {r["id"]: {e: r[e]["peak_mib"] for e in ("native", "wasm")}
             for r in data["documents"] if r["id"] in delta}
    return dict(schema=1, run=data["run"], changed=delta, peaks=peaks, summary=data["summary"],
                original_sha256=sha256(BLIND.read_bytes()).hexdigest(), outcomes_sha256=data["outcomes_sha256"])


def replay(record, full):
    data = original()
    for row in data["documents"]:
        if entry := record["changed"].get(row["id"]):
            for e in ("native", "wasm"):
                row[e] = dict(entry, peak_mib=record["peaks"][row["id"]][e])
    data.update(run=record["run"], summary=record["summary"], issues={}, outcomes_sha256=record["outcomes_sha256"])
    if compact(data, full) != record:
        raise ValueError("incorrect replay delta")


def measure(args):
    import run_benchmark as bench
    args.work = args.work.resolve()
    args.library = args.library.resolve(strict=True)
    args.wild_manifest = MANIFEST
    args.only = [r["id"] for r in targets(original())]
    args.rounds, args.idle_percent, args.timeout = 0, 100, 240
    plan, run, node = bench.prepare(args)
    run.update(scope="all-failed-files", original_sha256=bench.digest(BLIND),
               replay_sha256=bench.digest(Path(__file__)))
    rows = []
    for i, r in enumerate(plan):
        item = bench.run_document(args, node, dict(r, indices=list(range(r["pages"]))), i)
        for e in ENGINES:
            item[e].pop("timings", None)
        rows.append(item)
        print(r["id"], r["pages"], {e: item[e].get("errors", []) for e in ENGINES}, flush=True)
    data = dict(schema=1, run=run, documents=rows, summary=summary(rows))
    data["outcomes_sha256"] = outcome_digest(data)
    check_full(data)
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--node", type=Path)
    parser.add_argument("--out", required=True, type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--library", type=Path)
    mode.add_argument("--compact", type=Path, help="path to a full wild_compare.py sample result")
    parser.add_argument("--full", type=Path, default=FOLDER / "full-3.json")
    args = parser.parse_args()
    if args.compact:
        full = json.loads(args.full.read_bytes())
        result = compact(json.loads(args.compact.read_bytes()), full)
        replay(result, full)
    else:
        result = measure(args)
    write_json(args.out, result)
    print(result["summary"])
