#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Recreate the two-cohort comparison tables from captures without loading any PDF."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
from statistics import median

from report import ENGINES, fmt, pair, speed, table, validate as validate_controls
from wild_compare import validate
from wild_holdout import validate as validate_holdout
from wild_report import NAMES, PUBLISHED, group_stats


def read(name):
    return json.loads((PUBLISHED / name).read_bytes())


def cohort(lines, label, data):
    rows, summary = data["documents"], data["summary"]
    count, pages = len(rows), summary["sampled_pages"]
    lines.extend([f"## {label}", ""])
    table(lines, ("Engine", "Open", "All targets rendered", "Pages rendered", "Text complete",
                  "White pages", "Exits", "Timeouts"),
          [(name, f"{s['opened']}/{count}", f"{s['rendered']}/{count}",
            f"{s['captured_pages']}/{pages}", f"{s['text_ok']}/{count}",
            s["white_pages"], s["exits"], s["timeouts"])
           for e, name in zip(ENGINES, ("Native", "WASM", "PDF.js"), strict=True)
           for s in (summary[e],)])
    pixels, text = summary["pixels_agreement"], summary["text_agreement"]
    lines.extend([f"Native and WASM match on {pixels[0]}/{pixels[1]} complete raster sets "
                  f"and {text[0]}/{text[1]} complete normalized text sets.", ""])
    scores = []
    for key, name in NAMES.items():
        group = group_stats([r for r in rows if key == "All" or r["category"] == key])
        def both(metric, digits=None, factor=1):
            def value(engine):
                v = group[engine][metric]
                return v if digits is None else fmt(v*factor if v is not None else None, digits)
            return pair(value("native"), value("wasm"))
        scores.append((name, group["sampled_pages"], both("captured_pages"), group["pdfjs"]["captured_pages"],
                       both("visual_pairs"), both("ssim", 4), both("mae", 2),
                       f"{both('text_nonempty_exact')}/{both('text_nonempty')}", both("similarity", 2, 100)))
    table(lines, ("Source", "Pages", "EXReader", "PDF.js", "Visual pairs", "SSIM", "RGB MAE",
                  "Exact text", "Similarity %"), scores)
    failures = []
    for r in rows:
        for engine in ENGINES:
            for message in r[engine].get("errors", []):
                failures.append((f"[{r['id']}]({r['url']})", engine, message.replace("|", "\\|")))
    if failures:
        table(lines, ("File", "Engine", "Diagnostic"), failures, numeric=False)
    lines.extend([f"Outcome digest `{data['outcomes_sha256']}`", ""])


def controls(lines, stem, title):
    stages = [read(f"{stem}-{stage}.json") for stage in ("before", "after")]
    for data in stages:
        validate_controls(data)
    before, after = (data["documents"] for data in stages)
    if any(a["sha256"] != b["sha256"] for a, b in zip(before, after, strict=True)):
        raise ValueError("unpaired controls")
    lines.extend([f"## {title}", "",
                  f"[Before]({stem}-before.json) · [After]({stem}-after.json)", "",
                  "Median open plus render time in milliseconds. Each file contributes the median of five paired "
                  "sums. Axial and radial rows are subsets of the vector group. PDF.js ran in both rounds.", ""])
    times = []
    for name, prefix in (("All vectors", "vectors-shadings/"),
                         ("Axial and radial", ("vectors-shadings/axial", "vectors-shadings/radial")),
                         ("Axial", "vectors-shadings/axial"),
                         ("Radial", "vectors-shadings/radial"), ("CMYK tensor patch", "real-samples/shading-mesh7-cmyk"),
                         ("Function shading", "real-samples/shading-function-inks")):
        groups = [[r for r in rows if r["id"].startswith(prefix)] for rows in (before, after)]
        times.append((name, len(groups[0]), *(fmt(median(speed(r[e]) for r in g)) for e in ENGINES for g in groups)))
    table(lines, ("Control", "Files", "Native before", "After", "WASM before", "After", "PDF.js before", "After"), times)


def render(full, blind):
    validate(full, PUBLISHED / "manifest.json")
    manifest = PUBLISHED / "holdout/manifest.json"
    validate_holdout(manifest)
    validate(blind, manifest)
    if (full["run"]["scope"], blind["run"]["scope"]) != ("all", "sample"):
        raise ValueError("wrong coverage")
    for key in ("native_sha256", "wasm_sha256", "runner_sha256", "comparison_sha256", "pdfjs_zip_sha256"):
        if full["run"][key] != blind["run"][key]:
            raise ValueError(f"different builds or runners for {key}")
    lines = ["# Public PDF comparison tables", "",
             "[Study notes](../../../docs/validation/PDFJS_FULL_AND_HOLDOUT.md) · "
             "[Full results](final-6729.json) · [Blind results](holdout/blind-500.json)", "",
             "Each source contributes 100 files per cohort. EXReader and PDF.js columns in the source tables "
             "count rendered pages. A single EXReader value applies to both builds when they agree. "
             "Otherwise Native comes first. Visual metrics compare files with all rasters and matching dimensions. "
             "Exact text and similarity use complete, nonempty pairs. Each file has equal weight.", ""]
    cohort(lines, "First 500 PDFs, every page", full)
    cohort(lines, "Next 500 PDFs, blind sample", blind)
    controls(lines, "perf", "Gradient controls")
    controls(lines, "gradient", "Gradient sampling after holdout repairs")
    lines.extend(["## Reproduction", "", "Run `python tools/hell_corpus/wild_scorecard.py --out build/wild/tables.md` "
                  "from the repository root. The command reads the published JSON files offline.", ""])
    for key, text in (("native_sha256", "Native DLL"), ("wasm_sha256", "WASM"),
                      ("pdfjs_zip_sha256", "PDF.js archive")):
        lines.append(f"- {text} SHA-256 `{full['run'][key]}`")
    lines.append(f"- Holdout manifest SHA-256 `{sha256(manifest.read_bytes()).hexdigest()}`")
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    report = render(read("final-6729.json"), read("holdout/blind-500.json"))
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(report, encoding="utf-8", newline="\n")
