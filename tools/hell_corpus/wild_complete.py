#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check both frozen cohorts and publish one evidence file per all-page sweep."""
import argparse
import json
from pathlib import Path

from report import ENGINES
from wild_compare import validate
from wild_holdout import validate as validate_holdout
from wild_report import PUBLISHED
from wild_scorecard import cohort, read


def remaining():
    """Count unique pages already covered by the sample and targeted replay."""
    sample = read("holdout/blind-500.json")
    expanded = read("holdout/full-3.json")
    seen = {r["id"]: set(r["indices"]) for r in sample["documents"]}
    for r in expanded["documents"]:
        seen[r["id"]].update(r["indices"])
    return {row["id"]: missing for row in validate_holdout(PUBLISHED / "holdout/manifest.json")
            if (missing := set(range(row["pages"])) - seen[row["id"]])}


def check(first, second, original):
    validate_holdout(PUBLISHED / "holdout/manifest.json")
    for data, prefix in ((first, ""), (second, "holdout/"), (original, "holdout/")):
        validate(data, PUBLISHED / prefix / "manifest.json")
        if data["run"]["scope"] != "all" or len(data["documents"]) != 500:
            raise ValueError("expected every page of 500 files")
    settings = ("node_sha256", "pdfjs_zip_sha256", "comparison_sha256", "runner_sha256",
                "native_sha256", "wasm_sha256")
    if any(first["run"][k] != second["run"][k] for k in settings):
        raise ValueError("different readers between final cohorts")
    for before, after in zip(original["documents"], second["documents"], strict=True):
        if any(before["pdfjs"][k] != after["pdfjs"][k] for k in ("rgba_sha256", "text_sha256")):
            raise ValueError("changed reference output")
    for data in first, second:
        for row in data["documents"]:
            for engine in ENGINES:
                e = row[engine]
                if (not e["rendered"] or e["targets"] != row["pages"] or not e["text_ok"] or
                        e.get("errors") or e["sizes"] != row["pdfjs"]["sizes"]):
                    raise ValueError(f"incomplete {engine} on {row['id']}")


def render(first, second, original):
    check(first, second, original)
    missing = remaining()
    pages = sum(s["summary"]["sampled_pages"] for s in (first, second))
    lines = ["# Every page in the two public PDF cohorts", "",
             f"All three engines rendered **{pages:,} pages** and completed text extraction in **1,000 PDFs**. "
             f"This includes {sum(map(len, missing.values())):,} previously untested pages in {len(missing)} "
             "files from the second cohort. The [blind sample](../tables.md) retains its original results.", "",
             "Each run checked the frozen source digests and independent page counts. "
             "Pages were rendered at 640 pixels wide. Some oversized images use 2,048-pixel previews. A successful text read can be "
             "empty or contain replacement characters. Pixel similarity uses PDF.js as a reference. "
             "The averages weight each fully paired file equally. These parallel runs have no timing trials.", "",
             "The first all-page pass of the second cohort exposed progressive JPEG workspace pressure, "
             "oversized images with PNG predictors, an empty Type 3 glyph with inverted bounds, scaled text "
             "offsets, repeated accounting for partial Flate output and inactive edges, and dash endpoints "
             "rounded onto a vertex. The second pass keeps the original work and memory limits.", ""]
    for data, heading in ((first, "First 500 after repairs"), (second, "Second 500 after repairs"),
                          (original, "Second 500 before all-page repairs")):
        cohort(lines, heading, data)
    return "\n".join(lines)


def publish(folder, first, second, original):
    report = render(first, second, original)
    folder.mkdir(parents=True, exist_ok=True)
    for stem, data in (("first", first), ("second", second), ("second-initial", original)):
        # Keep each document on one line. Raw text and page images never enter this output.
        header = {k: v for k, v in data.items() if k != "documents"}
        records = [json.dumps(row, sort_keys=True, separators=(",", ":")) for row in data["documents"]]
        text = json.dumps(header, sort_keys=True, indent=2)[:-2] + ',\n  "documents": [\n    '
        text += ",\n    ".join(records) + "\n  ]\n}\n"
        (folder / (stem + ".json")).write_bytes(text.encode())
    (folder / "README.md").write_bytes(report.encode())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("first", type=Path)
    parser.add_argument("second", type=Path)
    parser.add_argument("original", type=Path)
    parser.add_argument("--out", type=Path, default=PUBLISHED / "full")
    args = parser.parse_args()
    publish(args.out, *(json.loads(p.read_bytes()) for p in (args.first, args.second, args.original)))
