#!/usr/bin/env python3
"""Validate the complete 2,000-document four-reader record and summarize it."""
from argparse import ArgumentParser
from collections import defaultdict
from hashlib import sha256
from math import ceil, isfinite
import json
from pathlib import Path
from statistics import median
import sys

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "docs/validation/blind-2"
MANIFEST_SHA = "dcf2ff1bbd2f0e886a162c9c8d7c4073dd56378c4de37b3739630bb906da6e2b"
BEFORE_GIT = "ad7e384766a4ea32700a4b172d66131c6b5f5ad0"
AFTER_GIT = "615935ecc4467930d37074cfaa7f83fe367ec7dc"
BEFORE_SHA = "969c3502afa6d5bcc5be689266d772186069d1a39ccdb5451422d0c91e6a3825"
AFTER_SHA = "c33c0735153d6dfd1a1ccf13f33b8175d3de44b27f1bcac1e444850db441126d"
READERS = ("baseline", "native", "pdfium", "mupdf")
METRICS = ("rgba", "bitmap", "first")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def pct(values, fraction):
    values = sorted(values)
    return values[max(0, ceil(fraction * len(values)) - 1)]


def stat(values):
    return dict(min=min(values), p50=median(values), p75=pct(values, .75), p90=pct(values, .90),
                p95=pct(values, .95), p99=pct(values, .99), max=max(values), sum=sum(values))


def load_jsonl(path):
    lines = path.read_bytes().splitlines()
    require(len(lines) >= 2, f"{path}: short file")
    header = json.loads(lines[0])
    footer = json.loads(lines[-1])
    rows = [json.loads(line) for line in lines[1:-1]]
    require(set(footer) == {"end"}, f"{path}: no end marker")
    return header, rows, footer


def validate_schedule(evidence, schedule, docs, expected):
    path = evidence / (schedule + ".jsonl")
    header, rows, footer = load_jsonl(path)
    require(header["schema"] == "whole-2000-v1", schedule + ": schema")
    require(header["manifest"] == MANIFEST_SHA, schedule + ": manifest")
    require(header["documents"] == 2000 and header["pages"] == 40280, schedule + ": manifest shape")
    require(header["rounds"] == 8 and header["width"] == 640 and header["breakdown"] is True, schedule + ": protocol")
    require(header["schedule"] == schedule, schedule + ": schedule")
    require(header.get("cpu") == (6 if schedule == "fixed" else None), schedule + ": cpu")
    require(header["before_git"] == BEFORE_GIT and header["after_git"] == AFTER_GIT, schedule + ": git")
    require(header["baseline_sha256"] == BEFORE_SHA and header["native_sha256"] == AFTER_SHA, schedule + ": dll")
    require(len(rows) == 2000 and [r["id"] for r in rows] == [d["id"] for d in docs], schedule + ": document coverage")
    require(sum(r["pages"] for r in rows) == 40280, schedule + ": pages")
    hashes = {}
    for index, (row, doc) in enumerate(zip(rows, docs)):
        require(row["pages"] == doc["pages"], f"{schedule}:{row['id']}: pages")
        require(len(row["runs"]) == 8 and len(row["details"]) == 8, f"{schedule}:{row['id']}: rounds")
        for round_index, (run, detail) in enumerate(zip(row["runs"], row["details"])):
            require(set(run) == set(READERS), f"{schedule}:{row['id']}: run readers")
            require(set(detail) == set(READERS), f"{schedule}:{row['id']}: detail readers")
            for name in READERS:
                require(isfinite(run[name]) and run[name] > 0, f"{schedule}:{row['id']}: {name} time")
                require(set(detail[name]) == {"first", "bitmap"}, f"{schedule}:{row['id']}: detail fields")
                require(all(isfinite(detail[name][key]) and detail[name][key] > 0 for key in ("first", "bitmap")),
                        f"{schedule}:{row['id']}: detail time")
        require(set(row["hashes"]) == set(READERS), f"{schedule}:{row['id']}: hashes")
        require(all(len(v) == 64 and all(c in "0123456789abcdef" for c in v)
                    for v in row["hashes"].values()), f"{schedule}:{row['id']}: digest format")
        require(row["hashes"]["baseline"] == row["hashes"]["native"],
                f"{schedule}:{row['id']}: EXReader pixel parity")
        require(len(row["regression_rgba"]) == 64 and row["regression_rgba"] == expected[row["id"]],
                f"{schedule}:{row['id']}: regression hash")
        hashes[row["id"]] = row["hashes"]
    return header, rows, hashes


def measure(rows, docs):
    out = {}
    for metric in METRICS:
        series = {name: [] for name in READERS}
        for row in rows:
            if metric == "rgba":
                for name in READERS:
                    series[name].append(median(x[name] for x in row["runs"]))
            else:
                for name in READERS:
                    series[name].append(median(x[name][metric] for x in row["details"]))
        out[metric] = {name: stat(series[name]) for name in READERS}
        winners = sum(series["native"][i] < min(series["pdfium"][i], series["mupdf"][i]) for i in range(len(rows)))
        fastest = sum(series["native"][i] < min(series["baseline"][i], series["pdfium"][i], series["mupdf"][i])
                      for i in range(len(rows)))
        beat_baseline = sum(series["native"][i] < series["baseline"][i] for i in range(len(rows)))
        beat_pdfium = sum(series["native"][i] < series["pdfium"][i] for i in range(len(rows)))
        beat_mupdf = sum(series["native"][i] < series["mupdf"][i] for i in range(len(rows)))
        out[metric]["counts"] = {"native_faster_than_both": winners, "native_faster_than_baseline": beat_baseline,
                                 "native_faster_than_pdfium": beat_pdfium, "native_faster_than_mupdf": beat_mupdf,
                                 "native_fastest_of_all_four": fastest,
                                 "documents": len(rows)}
        groups = defaultdict(list)
        for index, doc in enumerate(docs):
            groups[doc["category"]].append(index)
        out[metric]["by_category"] = {}
        for group, indices in sorted(groups.items()):
            out[metric]["by_category"][group] = {
                name: {"p50": median(series[name][i] for i in indices), "p95": pct([series[name][i] for i in indices], .95)}
                for name in READERS
            }
    return out


def main():
    parser = ArgumentParser()
    parser.add_argument("evidence", nargs="?", type=Path, default=BASE / "whole-20261218")
    parser.add_argument("--summary-json", type=Path)
    args = parser.parse_args()
    evidence = args.evidence.resolve()
    manifest_bytes = (BASE / "manifest.json").read_bytes()
    require(sha256(manifest_bytes).hexdigest() == MANIFEST_SHA, "manifest digest")
    docs = json.loads(manifest_bytes)["documents"]
    require(len(docs) == 2000 and sum(d["pages"] for d in docs) == 40280, "manifest shape")
    regression_rows = [json.loads(line) for line in (BASE / "regression-widefill.jsonl").read_bytes().splitlines()[1:-1]]
    expected = {r["id"]: r["rgba"] for r in regression_rows}
    require(len(expected) == 2000, "regression map")
    default_header, default_rows, default_hashes = validate_schedule(evidence, "default", docs, expected)
    fixed_header, fixed_rows, fixed_hashes = validate_schedule(evidence, "fixed", docs, expected)
    for doc in docs:
        require(default_hashes[doc["id"]] == fixed_hashes[doc["id"]], doc["id"] + ": schedule hashes")
    summary = {"manifest": MANIFEST_SHA, "documents": 2000, "pages": 40280,
               "before_git": BEFORE_GIT, "after_git": AFTER_GIT, "before_sha256": BEFORE_SHA,
               "after_sha256": AFTER_SHA,
               "start": {"default": default_header["start"], "fixed": fixed_header["start"]}}
    for name, rows in (("default", default_rows), ("fixed", fixed_rows)):
        summary[name] = measure(rows, docs)
    if args.summary_json:
        args.summary_json.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf8", newline="\n")
    print("Checked 2,000 documents / 40,280 pages in both schedules.")
    print("All 8 rounds x 4 readers present per document; baseline/native hashes identical; regression hashes match; default/fixed hashes identical.")
    for schedule in ("default", "fixed"):
        print("\n" + schedule)
        for metric in METRICS:
            s = summary[schedule][metric]
            print(metric, " | ".join(f"{name} P50 {s[name]['p50']:.2f} P95 {s[name]['p95']:.2f} P99 {s[name]['p99']:.2f} sum {s[name]['sum']:.1f}" for name in READERS))
            print("  counts", s["counts"])

if __name__ == "__main__":
    main()
