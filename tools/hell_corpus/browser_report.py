#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Rebuild the browser tables from frozen manifests and per-document measurements."""
import argparse
from hashlib import sha256
import json
from math import ceil
from pathlib import Path
import re
from statistics import median
from zipfile import ZipFile

from report import validate, speed, outcome_digest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PUBLISHED = HERE / "wild" / "browser"
BROWSERS = ("chrome", "firefox")
READERS = ("direct", "worker", "pdfjs")
SUITES = ("standard", "public")
LABEL = dict(direct="EXReader", worker="EXReader Worker", pdfjs="PDF.js", chrome="Chrome", firefox="Firefox")
ZIP = ROOT / "showcase/pdfjs.zip"


def check(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return sha256(data).hexdigest()


def is_hash(value):
    return isinstance(value, str) and re.fullmatch("[a-f0-9]{64}", value)


def plans(standard):
    validate(standard)
    check(len(standard["documents"]) == 472 and standard["run"]["rounds"] == 5, "Wrong standard run")
    check(not standard["run"]["selection"], "Expected the full standard suite")
    small = [{**r, "cohort": 0} for r in standard["documents"]]
    public, hashes = [], []
    for index, folder in enumerate((HERE/"wild", HERE/"wild/holdout"), 1):
        data = (folder/"manifest.json").read_bytes()
        hashes.append(digest(data))
        m = json.loads(data)
        public.extend(dict(**r, cohort=index, width=m["width"], tile=None) for r in m["documents"])
    check(len(public) == len({r["sha256"] for r in public}) == 1000, "Public input count")
    check(sum(r["pages"] for r in public) == 13550, "Public page count")
    return {"standard": (small, [standard["run"]["manifest_sha256"]]), "public": (public, hashes)}


def complete(row, name):
    item = row[name]
    return item["pages"] == row["pages"] and item["targets"] == row["pages"] + bool(row["tile"])


def stable(row, name):
    item = row[name]
    return (complete(row, name) and item["textPages"] == row["pages"] and
            not any(item.get(k) for k in ("errors", "rasterChanges", "textChanges")))


def validate_browser(data, browser, suite, plan, standard, assets, selection=()):
    expected, hashes = plan
    run = data["run"]
    check(run["schema"] == 1 and run["suite"] == suite and sorted(run["selection"]) == sorted(selection) and
          run["browser"] == browser and run["headless"] and run["version"], "Browser identity")
    check(run["columns"] == ["open", "render", "text"] and run["units"] == "microseconds" and
          run["order"] == list(READERS) and run["rounds"] == (5 if suite == "standard" else 3),
          "Timing method")
    check(run["manifest"] == hashes and run["documents"] == len(data["documents"]) == len(expected),
          "Manifest or document count")
    check(run["wasm"] == standard["run"]["wasm_sha256"] and
          run["zip"] == standard["run"]["pdfjs_zip_sha256"] == assets["zip"] and
          run["font"] == assets["font"] and run["modules"] == assets["modules"] and
          run["pdfjs"] == standard["run"]["pdfjs"] and is_hash(run["driver"]), "Runtime digest")
    for i, (row, ref) in enumerate(zip(data["documents"], expected, strict=True)):
        doc = ref["id"]
        for key in ("id", "category", "cohort", "sha256", "pages", "width", "tile"):
            check(row[key] == ref[key], f"Input mismatch on {doc} / {key}")
        check(row["offset"] == i % 3, f"Wrong engine rotation on {doc}")
        check(row["cpuPct"] is None or 0 <= row["cpuPct"] <= 100, "CPU measurement on "+doc)
        if i % run["refresh"] == 0 or "startup" in row:
            init = row["startup"]
            check(init["webWorker"] and init["isolated"] and init["tickUs"] > 0 and
                  all(init[k] == run[k] for k in ("font", "wasm", "pdfjs")), f"Bad engine startup at {doc}")
        for name in READERS:
            s = row[name]
            ident = f"{doc} / {name}"
            targets = row["pages"] + bool(row["tile"])
            check(0 <= s["targets"] <= targets and 0 <= s["textPages"] <= row["pages"], "Count on "+ident)
            check(s["pages"] == row["pages"] or (s.get("errors") and not s["targets"] and not s["textPages"]),
                  "Page count on "+ident)
            check((s["targets"] > 0) == bool(is_hash(s.get("rgba"))) and
                  (s["textPages"] == row["pages"]) == bool(is_hash(s.get("text"))), "Digest on "+ident)
            white = s.get("white", [])
            check(sorted(set(white)) == white and all(1 <= v <= targets for v in white), "Blank pages on "+ident)
            if s.get("errors"):
                check(len(s["timings"]) == max(0, s.get("failedRound", 0)-1) < run["rounds"], "Failed trial on "+ident)
                for stage, slot, error in s["errors"]:
                    check(stage in ("open", "pages", "text", "render", "alpha") and -1 <= slot < targets and error,
                          "Unexpected failure on "+ident)
            else:
                check(complete(row, name) and s["textPages"] == row["pages"] and
                      len(s["timings"]) == run["rounds"], "Incomplete evidence on "+ident)
            for sample in s["timings"]:
                check(len(sample) == 3 and all(type(t) is int and t >= 0 for t in sample), "Invalid trial on "+ident)
            for key in ("rasterChanges", "textChanges"):
                changes = s.get(key, [])
                flags = [item["round"] for item in changes]
                check(flags == sorted(set(flags)) and all(1 <= v <= len(s["timings"]) for v in flags),
                      "Repeat mismatch on "+ident)
                for item in changes:
                    slots = item["slots"]
                    last = targets if key == "rasterChanges" else row["pages"]
                    check(slots and slots == sorted(set(slots)) and all(1 <= v <= last for v in slots),
                          "Invalid changed slot on "+ident)


def load(folder):
    standard = json.loads((folder/"node-standard.json").read_bytes())
    inputs = plans(standard)
    with ZipFile(ZIP) as package:
        assets = dict(zip=digest(ZIP.read_bytes()), font=digest(package.read("standard_fonts/LiberationSans-Regular.ttf")),
                      modules=[digest(package.read("build/"+f)) for f in ("pdf.min.mjs", "pdf.worker.min.mjs")])
    runs = {}
    for browser in BROWSERS:
        for suite in SUITES:
            data = json.loads((folder/f"{browser}-{suite}.json").read_bytes())
            validate_browser(data, browser, suite, inputs[suite], standard, assets)
            runs[browser, suite] = data
        a, b = (runs[browser, s]["run"] for s in SUITES)
        check(a["version"] == b["version"], "Browser version changed")
    for key in ("host", "node", "playwright", "driver", "pdfjs", "font", "wasm"):
        check(all(r["run"][key] == runs["chrome", "standard"]["run"][key] for r in runs.values()),
              "Runtime changed across the runs / "+key)
    return standard, runs


def time_ms(item, mode="total"):
    values = item["timings"]
    if mode == "total":
        return median(a+b for a, b, _ in values)/1000
    return median(t[mode] for t in values)/1000


def finished(row, name):
    sample = row[name]
    return complete(row, name) and sample["textPages"] == row["pages"] and not sample.get("errors")


def paired(runs, suite, accept=stable):
    left, right = (runs[b, suite]["documents"] for b in BROWSERS)
    return [i for i, pair in enumerate(zip(left, right, strict=True)) if all(
        accept(row, name) for row in pair for name in READERS)]


def wins(rows, name):
    # Symmetric 1.10 threshold. Ratios compare two measurements on the
    # same document, which can differ from the ratio of group medians.
    times = [(time_ms(r[name]), time_ms(r["pdfjs"])) for r in rows]
    ahead = sum(b > 1.10*a for a, b in times)
    behind = sum(a > 1.10*b for a, b in times)
    ratios = [b/a for a, b in times if a > 0 and b > 0]
    return ahead, len(times)-ahead-behind, behind, med(ratios)


def variable_slots(rows, name, field):
    return sum(len({slot for trial in r[name].get(field, []) for slot in trial["slots"]}) for r in rows)


def fmt(value):
    return f"{value:,.3f}" if value is not None else "—"


def med(values):
    seq = list(values)
    return median(seq) if seq else None


def head(lines, columns):
    lines.extend(["", "| " + " | ".join(columns) + " |", "| --- " + "| ---: "*(len(columns)-1) + "|"])


def add(lines, *cells):
    lines.append("| " + " | ".join(map(str, cells)) + " |")


def render(standard, runs):
    metadata = runs["chrome", "standard"]["run"]
    versions = " and ".join(LABEL[b]+" "+runs[b, "standard"]["run"]["version"] for b in BROWSERS)
    indexes = {s: paired(runs, s) for s in SUITES}
    lines = ["# PDF performance in Chrome and Firefox", "",
             f"Headless {versions} ran on {metadata['host'][-1]} ({' '.join(metadata['host'][:3])}). "
             f"Playwright {metadata['playwright']} used the browser engines on a loopback origin. "
             f"Both EXReader modes loaded the same WASM binary. PDF.js {metadata['pdfjs']} used its own dedicated worker.",
             "", "## Completion and repeatability", "",
             "A complete render covers every expected page and requested tile on the warm-up pass. A complete text pass "
             "returns a string for every page, which may be empty. Stable files also finished every timed trial with "
             "unchanged raster and normalized text digests. The last two columns count files with differences across repeats."]
    head(lines, ["Set / browser / reader", "Files", "Full renders", "Images", "Text", "Stable", "Pixel changes", "Text changes"])
    for suite in SUITES:
        for browser in BROWSERS:
            data = runs[browser, suite]
            rows = data["documents"]
            for name in READERS:
                add(lines, f"[{suite} / {LABEL[browser]}]({browser}-{suite}.json) / {LABEL[name]}", len(rows),
                    sum(complete(r, name) for r in rows), sum(r[name]["targets"] for r in rows),
                    sum(r[name]["textPages"] == r["pages"] for r in rows), sum(stable(r, name) for r in rows),
                    sum(bool(r[name].get("rasterChanges")) for r in rows), sum(bool(r[name].get("textChanges")) for r in rows))
    lines += ["", "The standard suite has 644 pages and three extra tiles in 472 files. The two public cohorts cover "
              "13,550 pages in 1,000 files. Files marked for expected rejection remain in the completion denominator.",
              "", "## Paired latency in milliseconds", "",
              "For each file the main value is the median of paired open plus full render time. The tables give "
              "each file equal weight. P95 uses nearest rank. Render per image and text per page divide each file's "
              "median by its own count before aggregation. The paired set is stable on all three readers in both browsers."]
    head(lines, ["Set / browser / reader", "Paired files", "Open", "Render / image", "Text / page", "Open + render", "P95"])
    for suite in SUITES:
        for browser in BROWSERS:
            paired_rows = [runs[browser, suite]["documents"][i] for i in indexes[suite]]
            for name in READERS:
                values = sorted(time_ms(r[name]) for r in paired_rows)
                add(lines, f"{suite} / {LABEL[browser]} / {LABEL[name]}", len(values),
                    fmt(med(time_ms(r[name], 0) for r in paired_rows)),
                    fmt(med(time_ms(r[name], 1)/r[name]["targets"] for r in paired_rows)),
                    fmt(med(time_ms(r[name], 2)/r["pages"] for r in paired_rows)), fmt(med(values)),
                    fmt(values[ceil(.95*len(values))-1] if values else None))
    lines += ["", "### Per-file comparisons with PDF.js", "",
              "Each row counts files where the EXReader mode wins or loses by a factor greater than 1.10. "
              "Smaller differences are near ties. The ratio is the median of PDF.js time divided by EXReader time "
              "on each file with positive times. A ratio above 1 favours EXReader. All rows use the same stable "
              "set as the latency table."]
    head(lines, ["Set / browser / mode", "Faster", "Near tie", "Slower", "Median ratio"])
    for suite in SUITES:
        for browser in BROWSERS:
            subset = [runs[browser, suite]["documents"][i] for i in indexes[suite]]
            for name in READERS[:2]:
                ahead, tie, behind, factor = wins(subset, name)
                add(lines, f"{suite} / {LABEL[browser]} / {LABEL[name]}", ahead, tie, behind, fmt(factor))
    lines += ["", "### Effect of repeat differences", "",
              "The second comparison includes every file for which all six configurations finished all timed "
              "trials, including trials with different output digests. Comparing these medians with the stable "
              "subset shows the effect of excluding those files. Values are open plus render in milliseconds. "
              "A changed image or text page counts once even if it changed in several trials."]
    head(lines, ["Set / browser", "Files", "Images", "EXReader", "EXReader Worker", "PDF.js",
                 "Changed images (direct / Worker / PDF.js)", "Changed text pages (direct / Worker / PDF.js)"])
    for suite in SUITES:
        coverage = paired(runs, suite, finished)
        for browser in BROWSERS:
            subset = [runs[browser, suite]["documents"][i] for i in coverage]
            add(lines, f"{suite} / {LABEL[browser]}", len(subset), sum(r["direct"]["targets"] for r in subset),
                *(fmt(med(time_ms(r[n]) for r in subset)) for n in READERS),
                *(" / ".join(str(variable_slots(subset, n, k)) for n in READERS)
                  for k in ("rasterChanges", "textChanges")))
    coverage = paired(runs, "public", finished)
    public = runs["chrome", "public"]["documents"]
    if len(indexes["public"]) != len(coverage):
        # This table has the same sampling frame in both browsers, even
        # if only one of them had variable pixels on an individual file.
        excluded = set(coverage).difference(indexes["public"])
        categories = sorted({public[i]["category"] for i in excluded})
        counts = [f"{sum(public[i]['category']==c for i in excluded)} from `{c}`" for c in categories]
        lines += ["", "The stable set omits "+str(len(excluded))+" fully timed public files, including "
                  +", ".join(counts)+". The mix of source types changes substantially. To compare the same "
                  "public workload across browsers, read the full-trial table as well as the stable results."]
    lines += ["", "### Paint controls and public sources", "",
              "Times are median open plus render per file, in milliseconds. The twelve gradients are included "
              "in the vector group. Each of the two listed individual shadings represents one file."]
    head(lines, ["Group", "Files"]+[f"{LABEL[b]} / {LABEL[n]}" for b in BROWSERS for n in READERS])
    icc = set(json.loads((HERE/"wild/speed/icc-after.json").read_bytes())["run"]["selection"])
    controls = [("Axial and radial", lambda r: r["id"].startswith(("vectors-shadings/axial-", "vectors-shadings/radial-"))),
                ("Vectors and shadings", lambda r: r["category"]=="vectors-shadings"),
                ("CMYK tensor mesh", lambda r: r["id"]=="real-samples/shading-mesh7-cmyk"),
                ("Constant function", lambda r: r["id"]=="real-samples/shading-function-inks"),
                ("Colour controls", lambda r: r["id"] in icc)]
    public = [(k, lambda row, k=k: row["category"] == k)
              for k in sorted({r["category"] for r in runs["chrome","public"]["documents"]})]
    for suite, groups in (("standard", controls), ("public", public)):
        for label, include in groups:
            subset = [i for i in indexes[suite] if include(runs["chrome", suite]["documents"][i])]
            add(lines, label, len(subset), *(fmt(med(time_ms(runs[b, suite]["documents"][i][n]) for i in subset))
                                            for b in BROWSERS for n in READERS))
    lines += ["", "## Raster and text parity", "",
              "Equality compares whole-document SHA-256 values on the same inputs. Raster pairs require full "
              "coverage on both sides. Raster checks include the "
              "surface dimensions and slot. Text uses Unicode NFC and collapses whitespace. Browser canvas text "
              "and antialiasing can differ across PDF.js platforms."]
    head(lines, ["Set / comparison", "Comparable rasters", "Identical", "Comparable texts", "Identical"])

    def compare(label, pairs):
        scores = []
        for key in ("rgba", "text"):
            selected = [(a[key], b[key]) for a, b, full in pairs if a.get(key) and b.get(key)
                        and (key == "text" or full)]
            scores.extend((len(selected), sum(a==b for a, b in selected)))
        add(lines, label, *scores)

    for suite in SUITES:
        chrome, firefox = (runs[b,suite]["documents"] for b in BROWSERS)
        for b, rows in zip(BROWSERS, (chrome,firefox), strict=True):
            compare(f"{suite} / {LABEL[b]} direct and Worker",
                    [(r["direct"], r["worker"], complete(r,"direct") and complete(r,"worker")) for r in rows])
            if suite == "standard":
                compare(f"standard / {LABEL[b]} direct and Node WASM",
                        [(r["direct"], dict(rgba=s["wasm"].get("rgba_sha256"), text=s["wasm"].get("text_sha256")),
                          complete(r,"direct") and s["wasm"]["rendered"])
                         for r,s in zip(rows,standard["documents"],strict=True)])
        for name in READERS:
            compare(f"{suite} / {LABEL[name]} across browsers",
                    [(c[name], f[name], complete(c,name) and complete(f,name))
                     for c,f in zip(chrome,firefox,strict=True)])
    lines += ["", "## Native and Node cross-check", "",
              "The [separate five-trial desktop run](node-standard.json) uses the pinned Node canvas backend. "
              "Its timers have a different process and graphics model from the browser timers. "
              "The shared timing set requires complete trials in Native, Node WASM and PDF.js."]
    shared = [s for s in standard["documents"] if all(len(s[e].get("timings", []))==5 for e in ("native","wasm","pdfjs"))]
    head(lines, ["Reader", "Opened", "All targets", "Text", "Paired files", "Median ms"])
    for e in ("native","wasm","pdfjs"):
        add(lines, e, *(sum(r[e][k] for r in standard["documents"]) for k in ("opened","rendered","text_ok")),
            len(shared), fmt(med(speed(s[e]) for s in shared)))
    negative = {r["id"] for r in standard["documents"] if "oracle-rejection" in r["tags"]}
    regular = [r for r in standard["documents"] if r["id"] not in negative]
    lines += ["", "Outcome digest `"+outcome_digest(standard)+"`.", "", "### First-table recovery", "",
              "The [initial run](node-before-recovery.json) missed `recovery-damaged/xref-cut`. The page and content "
              "objects were complete. The file ends inside the first classic cross-reference table. Read-only "
              "recovery now recognizes a zero-based table prefix beginning with the free entry, discards its offsets "
              "and rebuilds the index from the objects. A torn incremental revision still falls back to the last "
              "complete one. Editing requires the original writer checks. The two runs share commit "
              "`c8cd3f703` as the base revision. The second run identifies the repaired working tree by its "
              "executable and module digests."]
    head(lines, ["Reader", "Regular complete", "Regular files", "Expected rejections rendered", "Rejection cases"])
    for name in ("native", "wasm", "pdfjs"):
        add(lines, name, sum(s[name]["rendered"] for s in regular), len(regular),
            sum(s[name]["rendered"] for s in standard["documents"] if s["id"] in negative), len(negative))
    lines += ["", "## Failures and variable outputs", "",
              "Rows name files that could not enter the paired set. Each label identifies a browser and reader. "
              "An alpha failure means the white-background readback had at least one non-opaque pixel. "
              "Errors use zero-based slots. Repeat changes list one-based slots, with the optional tile after all "
              "pages. Standard cases tagged for expected rejection are marked."]
    head(lines, ["Case", "Expected rejection", "Reader and reason"])
    for suite in SUITES:
        for i, row in enumerate(runs["chrome",suite]["documents"]):
            if i in indexes[suite]:
                continue
            problems = []
            for b in BROWSERS:
                for name in READERS:
                    item = runs[b,suite]["documents"][i][name]
                    reasons = {x[0] for x in item.get("errors", [])}
                    if item.get("rasterChanges"):
                        reasons.add("variable pixels")
                    if item.get("textChanges"):
                        reasons.add("variable text")
                    if reasons:
                        problems.append(f"{LABEL[b]} {LABEL[name]} ({', '.join(sorted(reasons))})")
            add(lines, "`"+row["id"]+"`", "yes" if row["id"] in negative else "", " / ".join(problems))
    if any(r["id"]=="acl-modern/2023.acl-long.609" and ["alpha", 14, "Error"] in r["pdfjs"].get("errors", [])
           for r in runs["chrome","public"]["documents"]):
        lines += ["", "### White-background recheck", "",
                  "PDF.js returned non-opaque pixels on page 15 of `acl-modern/2023.acl-long.609` "
                  "in Chrome. That page failed the mandatory white-background check. The same failure "
                  "recurred on the capture pass of all five separate Chrome launches "
                  "([1](chrome-recheck.json), [2](chrome-alpha-2.json), [3](chrome-alpha-3.json), "
                  "[4](chrome-alpha-4.json), [5](chrome-alpha-5.json)). PDF.js therefore has no timed "
                  "Chrome trials for this file. In the [Firefox recheck](firefox-recheck.json) all three "
                  "readers completed all 18 pages, including five timed trials. Both EXReader modes also "
                  "completed all Chrome rechecks. The original series and its denominators are unchanged."]
    lines += ["", "## Host load", "",
              "Each JSON row includes CPU use over the whole browser triplet, including hashes. "
              "The runs use ordinary desktop scheduling. Load and timer precision can affect small differences."]
    head(lines, ["Browser and suite", "Median CPU %", "Min clock tick (µs)", "Page starts"])
    for (b, suite), data in runs.items():
        init = [r["startup"]["tickUs"] for r in data["documents"] if "startup" in r]
        add(lines, LABEL[b]+" / "+suite, fmt(med(r["cpuPct"] for r in data["documents"] if r["cpuPct"] is not None)),
            min(init), len(init))
    lines += ["", "## Method", "",
              "Every document gets one untimed pass and then five trials on the standard corpus or three on the "
              "public corpus. A trial reopens the in-memory bytes and requests all pages, then all text. The first "
              "engine rotates by file and by trial. Only one engine is timed at once. The browser opens a fresh "
              "page and readers every 40 documents. Engine startup, PDF download, digest verification and close are outside the timer. "
              "Times include any worker messages, caller-preserving input copies, rendering and RGBA readback. "
              "A browser timer can report zero for a very short operation. The startup records include clock precision.",
              "", "EXReader uses the bundled Liberation Sans fallback and the same full-page and tile targets as the "
              "desktop suite. PDF.js disables system fonts and uses its pinned worker, CMaps, standard fonts, "
              "ICC tables and WASM decoders. A local server supplies assets. The tests check the input digests "
              "both before serving and after download. Raw PDFs, pixels and extracted strings stay local.",
              "", "## Reproduction", "",
              "See [the browser runner instructions](../README.md#browser-replay). Regenerate this document with "
              "`python -B tools/hell_corpus/browser_report.py --out build/browser.md`."]
    return "\n".join(lines)+"\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--folder", type=Path, default=PUBLISHED)
    parser.add_argument("--out", type=Path)
    options = parser.parse_args()
    output = render(*load(options.folder))
    if options.out:
        options.out.write_bytes(output.encode())
    else:
        print(output, end="")
