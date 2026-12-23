# SPDX-License-Identifier: MIT
"""Validate complete evidence before computing a paired summary. No SDK required."""
from collections import Counter, defaultdict
from hashlib import sha256
import json
from math import ceil
from pathlib import Path
from statistics import median, mean

ROOT = Path(__file__).resolve().parents[2] / "docs/validation"
MANIFEST = ROOT / "blind/manifest.json"
ENGINES = ("native", "pdfium", "mupdf", "wasm", "pdfjs")


def check(condition, message):
    if not condition:
        raise ValueError(message)


def load(path):
    return [json.loads(line) for line in (ROOT/path).read_bytes().splitlines()]


def percentiles(values):
    values = sorted(values)
    if not values:
        return None
    return [round(values[ceil(len(values)*p/100)-1], 4) for p in (50, 95, 99)]


def summarize(fresh=False):
    source = ROOT / "blind-2/manifest.json" if fresh else MANIFEST
    inputs = json.loads(source.read_bytes())["documents"]
    expected = {r["id"]: r for r in inputs}
    check(len(inputs) == len(expected) == len({r["sha256"] for r in inputs}) == 2000, "manifest")
    meta, *rows, end = load(source.with_name("native-all.jsonl"))
    header, *panel = load("blind-2/panel.jsonl" if fresh else "panel.jsonl")
    check(meta["all_pages"] and end["end"] and header["per_group"] == 2 and not header["first_page"], "scope")
    check(sha256(source.read_bytes()).hexdigest() == meta["files"]["manifest.json"] == header["manifest"], "manifest hash")
    check(meta["files"]["libexreader.dll"] == header["files"]["libexreader.dll"][1], "library")
    check(Counter(r["id"] for r in rows) == Counter(expected.keys()), "census coverage")
    groups = defaultdict(list)
    for r in inputs:
        groups[r["split"], r["category"]].append(r["id"])
    check([r["id"] for r in panel] == [i for key in sorted(groups) for i in sorted(groups[key])[:2]], "panel selection")
    results = {}
    for split in ("diagnostic", "holdout", "all"):
        subset = [r for r in rows if split == "all" or split == r["split"]]
        totals, errors = Counter(), Counter()
        for r in subset:
            source = expected[r["id"]]
            check(r["split"] == source["split"], "split mismatch")
            totals.update(files=1, expected_pages=source["pages"], opened=int(r.get("opened", False)),
                          rendered_files=int(r.get("rendered", False)), rendered_pages=r.get("draws", 0),
                          extracted_pages=r.get("texts", 0), white=len(r.get("white_pages", [])),
                          replacements=r.get("replacement", 0))
            if r.get("error"):
                errors["document / "+r["error"]] += 1
            if r.get("opened"):
                check(r["pages"] == source["pages"], "page count")
                for stage, key in [("draw", "draws"), ("text", "texts")]:
                    failures = [x for x in r["failed"] if x[1] == stage]
                    check(len(failures)+r[key] == r["pages"], "stage count")
                    errors.update(stage+" / "+x[2] for x in failures)
        results[split] = dict(totals=dict(totals), failures=dict(errors.most_common()))
    for r in panel:
        src = expected[r["id"]]
        check(src["category"] == r["category"] and src["split"] == r["split"], "panel metadata")
        check(set(r["runs"]) == set(ENGINES), "missing engine")
    results["panel_pages"] = sum(expected[r["id"]]["pages"] for r in panel)
    for group in [ENGINES[:3], ENGINES[3:]]:
        paired = [r for r in panel if all(len(r["runs"][k].get("timings", [])) == 2 for k in group)]
        for name in group:
            runs = [r["runs"][name] for r in panel]
            timed = [r["runs"][name] for r in paired]
            results[name] = dict(opened=sum(r["opened"] for r in runs),
                complete=sum(r["rendered"] for r in runs), text=sum(r["text_ok"] for r in runs),
                failures={row["id"]:row["runs"][name]["errors"] for row in panel if row["runs"][name].get("errors")},
                paired=len(timed), warm_ms=percentiles(median(sum(t) for t in r["timings"]) for r in timed),
                first_ms=percentiles(r["trials"][0][1] for r in timed),
                init_ms=percentiles(r["init_ms"] for r in timed),
                peak_mib=percentiles(r["peak_mib"] for r in timed))
    for key in panel[0]["pairs"]:
        pairs = [r["pairs"][key] for r in panel]
        results[key] = {}
        for metric in ("ssim", "mae", "similarity"):
            vals = [r[metric] for r in pairs if metric in r]
            results[key][metric] = [len(vals), round(mean(vals), 7) if vals else None]
        results[key]["geometry_mismatches"] = sum("geometry_mismatch" in r for r in pairs)
    return results


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fresh", action="store_true", help="Review the second blind corpus")
    print(json.dumps(summarize(parser.parse_args().fresh), indent=2))
