# SPDX-License-Identifier: MIT
"""Audit native A/B runs on frozen panels and named diagnostic files."""
from collections import defaultdict
import csv
from hashlib import sha256
from math import isfinite
import json
from pathlib import Path
from statistics import mean, median
import sys

from check_second_regression import EXACT_RUNS
from review import ROOT, check, load, percentiles


def audit(path, prior=None, stage=None):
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
        references = {name: ref for name, (_, ref) in EXACT_RUNS.items() if ref in meta["files"]}
        exact = "base15.dll" not in meta["files"]
        if stage:
            check(stage in references, stage + " reference DLL")
        if exact:
            check(len(references) == 1, "expected one paired baseline")
            name, ref = next(iter(references.items()))
            check(meta["git"] == EXACT_RUNS[name][0], name + " build")
            if name == "curves":
                check(meta["files"][ref] == old_meta["files"]["base24.dll"], "different baseline")
        else:
            check(not references and old_meta["files"]["base15.dll"] == meta["files"]["base15.dll"],
                  "different baseline")
        check(len(old_rows) == len(rows), "incomplete earlier run")
        for old, row in zip(old_rows, rows):
            check(old["id"] == row["id"], "different panel order")
            for digest in ("rgba_sha256", "text_sha256"):
                check(old["runs"]["native"][digest] == row["runs"]["native"][digest],
                      f"optimization changed {digest} on {row['id']}")
                if exact:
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


def check_first_page():
    base = ROOT / "blind-2"
    prior = (base / "native-profile.jsonl").read_bytes().replace(b"\r\n", b"\n")
    meta, *rows, end = load("blind-2/first-repeat.jsonl")
    expected = max([json.loads(line) for line in prior.splitlines()[1:]],
                   key=lambda r: r["runs"]["native"]["trials"][0][1])
    panel, *current = load("blind-2/native-jbig2.jsonl")
    check(meta["panel"] in {sha256(prior).hexdigest(),
                             sha256(prior.replace(b"\n", b"\r\n")).hexdigest()}, "prior panel")
    check(len(rows) == 8 and meta["width"] == 640 and meta["id"] == expected["id"], "cold sample")
    files = json.loads((base / "manifest.json").read_bytes())["documents"]
    check(meta["sha256"] == next(r["sha256"] for r in files if r["id"] == meta["id"]), "input")
    check(meta["git"] == panel["git"] == "f01f864ffb9d5f8668d5b25a9d6b3b45396816c6", "JBIG2 build")
    for key, filename in (("baseline", "base21.dll"), ("native", "libexreader.dll")):
        check(meta["libraries"][key] == panel["files"][filename][1], filename)
    for item, old in zip(current, map(json.loads, prior.splitlines()[1:])):
        check(item["id"] == old["id"], "panel order")
        for field in ("rgba_sha256", "text_sha256"):
            check(item["runs"]["native"][field] == item["runs"]["baseline"][field] ==
                  old["runs"]["native"][field], item["id"])
    engines = ["baseline", "native", "pdfium", "mupdf"]
    hashes = {}
    for i, row in enumerate(rows):
        order = engines[i % 4:] + engines[:i % 4]
        check(row["round"] == i and list(row["runs"]) == (order[::-1] if i >= 4 else order),
              "engine rotation")
        for key, run in row["runs"].items():
            check(run["rendered"] and run["targets"] == 1 and run["text_ok"] and
                  not run.get("errors") and len(run["trials"]) == 3, key)
            pair = (run["rgba_sha256"], run["text_sha256"])
            check(hashes.setdefault("native" if key == "baseline" else key, pair) == pair, key)
    actual = {k: median(row["runs"][k]["trials"][0][1] for row in rows) for k in engines}
    check(actual == end["first_ms"], "cold first-page timings")
    return actual


PANEL_BREAKDOWNS = {"turnrows", "widefill"}
FIXED_CPUS = {"glyphs": 6, "paintreuse": 6, "sampling": 6, "typeset": 6, "bookfaces": 6, "colorrows": 6,
               "fax": 6, "translations": 6, "papers": 6, "plots": 6, "rgbmatrix": 6, "edgefill": 6,
               "turnrows": 6, "widefill": 6}


FOCUS_FILES = {
    "widefill": ["prices-0003", "prices-0085", "prices-0043", "prices-0160", "prices-0273", "prices-0002",
                 "alg-0007", "acl24-0003"],
    "turnrows": ["rieti-0003", "rieti-0008", "rieti-0100", "rieti-0107", "rieti-0118", "rieti-0063",
                 "acl24-0003", "prices-0003"],
    "colorrows": ["acl24-0139", "acl24-0006"],
    "fax": ["prices-0043", "prices-0181", "prices-0160", "prices-0240", "rieti-0117", "rieti-0124"],
    "translations": ["prices-0043", "prices-0160", "alg-0024"],
    "papers": ["acl24-0226", "rieti-0124", "prices-0003", "prices-0043"],
    "plots": ["acl24-0235", "rieti-0068", "indot-0163", "acl24-0139", "rieti-0124", "prices-0085", "prices-0273", "acl24-0232", "register39-0264", "acl24-0260"],
    "rgbmatrix": ["acl24-0139", "acl24-0006", "acl24-0228", "acl24-0298", "register39-0143", "register39-0180", "prices-0003", "prices-0085", "prices-0273", "prices-0043", "acl24-0235"],
    "edgefill": ["prices-0003", "prices-0085", "prices-0043", "prices-0160", "prices-0273", "prices-0002", "acl24-0003", "register39-0003", "alg-0007", "rieti-0008"],
}


def check_whole_repeat(panel_name, repeat_name, cpu=None, extension=False, block=None,
                       breakdown=False, focus=None):
    base = ROOT / "blind-2"
    panel = (base / panel_name).read_bytes().replace(b"\r\n", b"\n")
    source, *expected = map(json.loads, panel.splitlines())
    meta, *rows, end = map(json.loads, (base / repeat_name).read_bytes().splitlines())
    check(meta["panel"] == sha256(panel).hexdigest() and meta["git"] == source["git"], "repeat panel")
    if "fallback_sha256" in source:
        check(meta.get("fallback_sha256") == source["fallback_sha256"] and
              len(bytes.fromhex(source["fallback_sha256"])) == 32, "substitute font digest")
    check(meta["rounds"] == 8 and meta["width"] == 640 and meta["start"] < end["end"], "repeat protocol")
    check(meta.get("cpu") == cpu, "unexpected processor selection")
    check(meta.get("extension", False) == extension, "unexpected extension setting")
    check(meta.get("block") == block and not (extension and block is not None), "invalid block")
    check(meta.get("breakdown", False) == breakdown, "invalid timing mode")
    check(len(expected) == 40, "panel count")
    expected = [(r["id"], r["runs"]["native"]["pages"]) for r in expected]
    if extension or block is not None:
        excluded = {name for name, _ in expected}
        manifest = json.loads((base / "manifest.json").read_bytes())
        groups = defaultdict(list)
        for doc in manifest["documents"]:
            if doc["id"] not in excluded:
                groups[doc["split"], doc["category"]].append((doc["sha256"], doc["id"], doc["pages"]))
        expected = [(name, pages) for key in sorted(groups)
                    for _, name, pages in sorted(groups[key])[:10]]
        fingerprint = sha256("".join(name + "\n" for name, _ in expected).encode()).hexdigest()
        check(fingerprint == "7f48c5a1df32eadec8ce99622e7a16c507072b4f411ec76a8ea994c9d842b469", "extension sample")
        check(len(expected) == 200 and sum(p for _, p in expected) == 3387, "extension size")
        if block is not None:
            check(0 <= block < 22, "block number")
            remaining = [(name, pages) for key in sorted(groups)
                         for _, name, pages in sorted(groups[key])[10:]]
            fingerprint = sha256("".join(name + "\n" for name, _ in remaining).encode()).hexdigest()
            check(fingerprint == "28bd24a89ec547df95e917dfed47ced8c2f1990ca01f31d5c5d07efe7bad648b", "blocks sample")
            check(len(remaining) == 1760 and sum(p for _, p in remaining) == 36298, "blocks size")
            expected = remaining[80 * block:80 * (block + 1)]
    check(meta.get("focus") == focus, "unexpected diagnostic files")
    if focus is not None:
        check(not extension and block is None and breakdown and len(set(focus)) == len(focus) > 0,
              "invalid diagnostic panel")
        manifest = json.loads((base / "manifest.json").read_bytes())
        counts = {doc["id"]: doc["pages"] for doc in manifest["documents"]}
        expected = [(name, counts[name]) for name in focus]
    if breakdown and (focus is not None or panel_name in {f"native-{name}.jsonl" for name in PANEL_BREAKDOWNS}):
        census = (base / panel_name.replace("native-", "regression-", 1)).read_bytes()
        pixels = {r["id"]: r["rgba"] for r in map(json.loads, census.splitlines()) if "id" in r}
        for row in rows:
            check(row["regression_rgba"] == pixels[row["id"]], row["id"] + " regression pixels")
    check(len(rows) == len(expected), "repeat count")
    if cpu is not None and block is None and focus is None:
        normal = (base / repeat_name.replace("fixed-", "repeat-", 1)).read_bytes().splitlines()
        check(len(normal) == len(rows) + 2, "missing paired repeat")
        for row, raw in zip(rows, normal[1:-1]):
            other = json.loads(raw)
            check(row["id"] == other["id"] and row["hashes"] == other["hashes"] and
                  row.get("regression_rgba") == other.get("regression_rgba"), row["id"] + " processor parity")
    engines = ["baseline", "native", "pdfium", "mupdf"]
    times = {key: [] for key in engines}
    for i, (row, ref) in enumerate(zip(rows, expected)):
        name, pages = ref
        check(row["id"] == name and row["pages"] == pages, name)
        check(len(row["runs"]) == 8 and row["hashes"]["baseline"] == row["hashes"]["native"], name)
        if breakdown:
            check(len(row["details"]) == 8 and len(bytes.fromhex(row["regression_rgba"])) == 32, name)
        else:
            check("details" not in row and "regression_rgba" not in row, name)
        for rep, run in enumerate(row["runs"]):
            if breakdown:
                timings = row["details"][rep]
                check(list(timings) == list(run), name)
                for engine, values in timings.items():
                    check(set(values) == {"bitmap", "first"}, name)
                    check(all(isfinite(t) and 0 < t <= run[engine] for t in values.values()), name)
            offset = (i + rep) % 4
            order = engines[offset:] + engines[:offset]
            check(list(run) == (order[::-1] if rep >= 4 else order), name)
            check(all(isfinite(value) and value > 0 for value in run.values()), name)
        for key in engines:
            check(len(bytes.fromhex(row["hashes"][key])) == 32, name)
            times[key].append(median(run[key] for run in row["runs"]))
    return {key: dict(warm_ms=percentiles(values), total_ms=round(sum(values), 2))
            for key, values in times.items()}


FRESH_CHECKS = {
    "edgefill": ["register39-0003", "indot-0003", "prices-0003", "acl24-0003"],
    "rgbmatrix": ["register39-0003", "register39-0024", "register39-0001", "acl24-0003", "prices-0002"],
    "bookfaces": ["register39-0003", "acl24-0003", "prices-0003", "alg-0007"],
    "translations": ["register39-0024", "rieti-0008", "register39-0003",
                     "prices-0002", "prices-0003", "acl24-0003"],
}


def check_fresh_pairs(stage):
    """Check the order and two-pass measurements of the independent worker processes."""
    docs = FRESH_CHECKS[stage]
    with (ROOT / f"blind-2/fresh-check-{stage}.csv").open(encoding="ascii", newline="") as f:
        rows = list(csv.DictReader(f))
    check(len(rows) == len(docs) * 24, stage + " worker count")
    fields = ("open1_ms", "render1_ms", "open2_ms", "render2_ms", "peak_mib")
    index = 0
    results = {}
    for cpu in ("default", "6"):
        samples = defaultdict(list)
        for pair in range(6):
            for pos in range(len(docs)):
                slot = (pos + pair) % len(docs)
                name = docs[slot]
                order = ["baseline", "native"]
                if (slot + pair) % 2:
                    order.reverse()
                values = {}
                for rank, build in enumerate(order, 1):
                    row = rows[index]
                    index += 1
                    check((row["document"], row["cpu"], row["pair"], row["order"], row["build"]) ==
                          (name, cpu, str(pair + 1), str(rank), build), stage + " worker order")
                    timings = [float(row[k]) for k in fields]
                    check(all(isfinite(v) and v > 0 for v in timings), stage + " worker values")
                    values[build] = (sum(timings[:4]) / 2, timings[4])
                samples[name].append(values)
        results[cpu] = {
            name: {
                "ms": [median(r[b][0] for r in pairs) for b in ("baseline", "native")],
                "peak_mib": [median(r[b][1] for r in pairs) for b in ("baseline", "native")],
                "faster": sum(r["native"][0] < r["baseline"][0] for r in pairs),
            } for name, pairs in samples.items()
        }
    return results


if __name__ == "__main__":
    if len(sys.argv) > 1:
        summary = audit(Path(sys.argv[1]), Path(sys.argv[2]) if len(sys.argv) > 2 else None)
    else:
        original = ROOT / "blind-2/native-ab.jsonl"
        combined = ROOT / "blind-2/native-final.jsonl"
        summary = {"embedded": audit(original), "combined": audit(combined, original),
                   "jbig2": audit(ROOT / "blind-2/native-jbig2.jsonl"),
                   "first_repeat_ms": check_first_page()}
        prior = combined
        for name in EXACT_RUNS:
            # The intervening JBIG2 panel has no separate full census.
            if name == "tail":
                prior = ROOT / "blind-2/native-jbig2.jsonl"
            panel = ROOT / f"blind-2/native-{name}.jsonl"
            summary[name] = audit(panel, prior, name)
            if name == "throughput":
                summary["whole_repeat"] = check_whole_repeat(panel.name, "repeat-whole.jsonl")
            elif name not in ("profile", "tail"):
                summary[name + "_repeat"] = check_whole_repeat(
                    panel.name, f"repeat-{name}.jsonl", breakdown=name in PANEL_BREAKDOWNS)
            if name in FIXED_CPUS:
                summary[name + "_fixed"] = check_whole_repeat(
                    panel.name, f"fixed-{name}.jsonl", FIXED_CPUS[name], breakdown=name in PANEL_BREAKDOWNS)
            if name in FRESH_CHECKS:
                summary[name + "_workers"] = check_fresh_pairs(name)
            if name in FOCUS_FILES:
                summary[name + "_focus"] = check_whole_repeat(
                    panel.name, f"focus-{name}.jsonl", FIXED_CPUS[name], breakdown=True,
                    focus=FOCUS_FILES[name])
            prior = panel
    print(json.dumps(summary, indent=2))
