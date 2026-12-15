# SPDX-License-Identifier: MIT
"""Audit whole-document native A/B runs on the frozen 40-document panel."""
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
from statistics import mean, median
import sys

from review import ROOT, check, percentiles


def audit(path, prior=None):
    base = ROOT / "blind-2"
    manifest = (base / "manifest.json").read_bytes()
    meta, *rows = map(json.loads, path.read_bytes().splitlines())
    check(meta["manifest"] == sha256(manifest).hexdigest(), "manifest changed")
    check(meta["per_group"] == 2 and not meta["first_page"], "whole documents required")
    groups = defaultdict(list)
    for item in json.loads(manifest)["documents"]:
        groups[item["split"], item["category"]].append(item)
    expected = [doc for key in sorted(groups)
                for doc in sorted(groups[key], key=lambda d: d["id"])[:2]]
    check(len(rows) == len(expected) == 40 and sum(d["pages"] for d in expected) == 595, "panel")
    engines = ["baseline", "native", "pdfium", "mupdf"]
    result = {}
    for doc, row in zip(expected, rows):
        name = doc["id"]
        check(all(doc[k] == row[k] for k in ("id", "category", "split")), name)
        runs = row["runs"]
        check(set(runs) == set(engines), name)
        for run in runs.values():
            check(run["opened"] and run["rendered"] and run["text_ok"] and not run.get("errors"), name)
            check(run["pages"] == run["targets"] == doc["pages"], name)
            check(len(run["timings"]) == 2 and len(run["trials"]) == 3, name)
            check(all(len(pair) == 2 and min(pair) >= 0 and sum(pair) > 0 for pair in run["timings"]), name)
        check(runs["native"]["text_sha256"] == runs["baseline"]["text_sha256"], name)
        check(runs["native"].get("white_targets") == runs["baseline"].get("white_targets"), name)
    if prior is not None:
        old_meta, *old_rows = map(json.loads, prior.read_bytes().splitlines())
        if "base15.dll" in meta["files"]:
            check(old_meta["files"]["base15.dll"] == meta["files"]["base15.dll"], "different baseline")
        else:
            check("base18.dll" in meta["files"] and meta["git"] == "1d2e8e1f1bf18c3b0f09598bca6bbc340f43e8cb",
                  "unexpected profile run")
        check(len(old_rows) == len(rows), "incomplete earlier run")
        for old, row in zip(old_rows, rows):
            check(old["id"] == row["id"], "different panel order")
            for digest in ("rgba_sha256", "text_sha256"):
                check(old["runs"]["native"][digest] == row["runs"]["native"][digest],
                      f"optimization changed {digest} on {row['id']}")
                if "base18.dll" in meta["files"]:
                    check(row["runs"]["baseline"][digest] == row["runs"]["native"][digest],
                          f"baseline mismatch on {row['id']}")
    times = {}
    for engine in engines:
        runs = [row["runs"][engine] for row in rows]
        times[engine] = [median(sum(pair) for pair in r["timings"]) for r in runs]
        result[engine] = dict(warm_ms=percentiles(times[engine]), total_ms=round(sum(times[engine]), 2),
                              first_ms=percentiles(r["trials"][0][1] for r in runs),
                              peak_mib=percentiles(r["peak_mib"] for r in runs))
    for other in ("baseline", "pdfium", "mupdf"):
        result[other]["native_faster"] = sum(a < b for a, b in zip(times["native"], times[other]))
    result["changed_documents"] = sum(row["runs"]["baseline"]["rgba_sha256"] !=
                                      row["runs"]["native"]["rgba_sha256"] for row in rows)
    for ref in ("pdfium", "mupdf"):
        for engine in ("baseline", "native"):
            key = engine + "-" + ref
            pairs = [r["pairs"][key] for r in rows]
            samples = [p["ssim"] for p in pairs if "ssim" in p]
            check(len(samples) + sum("geometry_mismatch" in p for p in pairs) == 40, key)
            result[key] = dict(grids=len(samples), mean_ssim=round(mean(samples), 6))
    return result


if __name__ == "__main__":
    if len(sys.argv) > 1:
        summary = audit(Path(sys.argv[1]), Path(sys.argv[2]) if len(sys.argv) > 2 else None)
    else:
        original = ROOT / "blind-2/native-ab.jsonl"
        combined = ROOT / "blind-2/native-final.jsonl"
        summary = {"embedded": audit(original), "combined": audit(combined, original),
                   "profile": audit(ROOT / "blind-2/native-profile.jsonl", combined)}
    print(json.dumps(summary, indent=2))
