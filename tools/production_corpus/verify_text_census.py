# SPDX-License-Identifier: MIT
"""Cross-check all-page PDF text and pixel evidence without exporting page text.

Usage: python tools/production_corpus/verify_text_census.py RUN_DIRECTORY
Optionally pass --before-capture and --after-capture for local text audits.
"""
from argparse import ArgumentParser
from collections import Counter
import json
from pathlib import Path

from text_recovery import ordered, private, read_capture, read_run


def census(folder):
    raw = read_run(folder / "final.jsonl")
    result = {}
    for key, row in raw.items():
        if (row.get("rendered") and row.get("pages") == row.get("draws") == row.get("texts")
                and row.get("count_match") and not row.get("failed")):
            result[key] = row
    segmented = []
    checks = folder / "pages.jsonl"
    if checks.exists():
        for line in checks.read_bytes().splitlines():
            check = json.loads(line)
            key = check["id"]
            if (not check["diagnostic_only"] or key in result
                    or raw[key].get("error") != "TimeoutError"):
                raise ValueError(f"Unexpected segmented result for {key}")
            segmented.append(key)
            result[key] = check
    if raw.keys() != result.keys():
        raise ValueError(f"Missing pages for {sorted(raw.keys()-result.keys())}")
    return result, sorted(segmented)


def verify(folder, before_capture=None, after_capture=None):
    original, _ = census(folder.parent / "pdf-07")
    before, prior_segments = census(folder.parent / "pdf-text-recovery")
    after, segments = census(folder)
    if after.keys() != original.keys() or before.keys() != original.keys():
        raise ValueError("Document sets differ")
    ids = {k for k, row in before.items() if row["replacement"]}
    counts = []
    for seq in (original, before, after):
        counts.append(dict(documents=len(seq), pages=sum(r["pages"] for r in seq.values()),
                           affected=sum(bool(r["replacement"]) for r in seq.values()),
                           replacements=sum(r["replacement"] for r in seq.values())))
    result = dict(stages=counts, previous_segmented=prior_segments, final_segmented=segments,
                  changed_pages_or_pixels=sorted(k for k in original if
                      any(original[k][f] != after[k][f] for f in ("pages", "rgba"))),
                  increased=sorted(k for k in after if after[k]["replacement"] > before[k]["replacement"]),
                  text_changed_outside_affected=sorted(k for k in after.keys()-ids
                                                       if before[k]["text"] != after[k]["text"]))
    if bool(before_capture) != bool(after_capture):
        raise ValueError("Supply both local captures")
    if before_capture:
        left = read_capture(before_capture, before, ids)
        right = read_capture(after_capture, after, ids)
        flags = {"ordered_run_exceptions": [], "added_private_use": [], "added_nul": []}
        totals = Counter()
        for key in sorted(ids):
            for i, (x, y) in enumerate(zip(left[key], right[key], strict=True), 1):
                totals["pages"] += 1
                totals["changed"] += x != y
                totals["nul_before"] += x.count("\0")
                totals["nul_after"] += y.count("\0")
                if x == y:
                    continue
                if not ordered(x, y):
                    flags["ordered_run_exceptions"].append([key, i])
                if private(y) - private(x):
                    flags["added_private_use"].append([key, i])
                if y.count("\0") > x.count("\0"):
                    flags["added_nul"].append([key, i])
        result["local_audit"] = dict(documents=len(ids), **totals, **flags)
    return result


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--before-capture", type=Path)
    parser.add_argument("--after-capture", type=Path)
    report = verify(**vars(parser.parse_args()))
    print(json.dumps(report, indent=2))
    if (report["changed_pages_or_pixels"] or report["increased"] or
            report["text_changed_outside_affected"] or report["stages"][-1]["replacements"] or
            any(report.get("local_audit", {}).get(k) for k in ("added_private_use", "added_nul"))):
        raise SystemExit(1)
