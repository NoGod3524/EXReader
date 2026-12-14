#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify an integrated EXReader build on both manifests, two browsers and the desktop."""
import argparse
import json
from math import ceil
from pathlib import Path
from statistics import median
from zipfile import ZipFile

import browser_report as br
from browser_report import BROWSERS, LABEL, READERS, add, check, digest, head
import grid_report as grid
from report import ENGINES, outcome_digest, speed, validate
from wild_complete import check as check_full
from wild_fetch import write_json
from wild_scorecard import read

HERE = br.HERE / "wild"
FOLDER = HERE / "integration"
COHORTS = ("first", "second")
SHARED = ("revision", "build", "cpu", "host", "node", "node_flags", "node_sha256",
          "pdfjs", "pdfjs_zip_sha256", "canvas", "native_sha256", "wasm_sha256")
OUTPUT = ("text_sha256", "text_chars", "rgba_sha256", "white_targets", "vs_pdfjs")
AUDIT_PATHS = ("forms/authenticated", "forms/layout", "forms/verified-signatures")
FONT_RUNS = (("", "Liberation Sans"), ("-five", "Five reference faces"), ("-seven", "Seven reference faces"))


def replay_audits(run, capture=None):
    """Fingerprint the live audits and require every field to match the earlier study."""
    import signed_samples
    import wild_catalog
    import wild_layout
    import wild_unicode

    hashes = {}

    def load(study):
        name = study + ".json"
        expected = read(name)
        for key in ("native_sha256", "wasm_sha256"):
            expected[key] = run[key]
        observed = json.loads((capture / name).read_bytes()) if capture else expected
        check(observed == expected, "Changed audit / " + name)
        canonical = json.dumps(observed, sort_keys=True, separators=(",", ":"), allow_nan=False)
        hashes[name] = digest(canonical.encode())
        return observed

    totals = {}
    for suffix, label in FONT_RUNS:
        rows = wild_unicode.check_pair(*(load(f"unicode/{cohort}-compose{suffix}") for cohort in COHORTS))
        totals[label] = wild_unicode.stats(rows)
    for study, validate_study in zip(AUDIT_PATHS, (wild_catalog.check, wild_layout.check, signed_samples.check),
                                     strict=True):
        totals[study] = validate_study(load(study))
    return dict(revision=run["revision"], native_sha256=run["native_sha256"], wasm_sha256=run["wasm_sha256"],
                sha256=hashes, totals=totals)


def audit_table(lines, totals):
    lines += ["", "## Text, forms and signatures", "",
              "Every [audit](audits.json) reproduced the earlier recorded results with the same final "
              "Native and WASM binaries used in the tables above. The raw UTF-8 comparison covers each "
              "page before normalization. Each pair of implementations returned identical bytes for "
              "each [font configuration](../unicode/compose.md). Applications supply the fonts."]
    head(lines, ["Reference set", "Files", "Pages", "Files with U+FFFD", "Pages with U+FFFD", "U+FFFD", "NUL"])
    for _, label in FONT_RUNS:
        row = totals[label]
        add(lines, label, *(f"{row[k]:,}" for k in ("files", "pages", "files_with_replacements",
                                                   "pages_with_replacements", "replacements", "nul")))
    catalog, layout, signed = (totals[study] for study in AUDIT_PATHS)
    lines += ["", f"The [catalog](../forms/authenticated.json) covers {catalog['inspected']:,} documents, "
              f"including {catalog['encrypted']} encrypted files with an empty password. "
              f"EXReader found {catalog['layers']} layers across {catalog['layer_files']} documents. "
              f"The [XFA comparison](../forms/layout.json) covered {layout['files']} IRS files and "
              f"{layout['widgets']:,} hybrid widgets. Dynamic comparisons cover page and control counts. "
              f"Of the recorded calculations, {layout['computed']} produced values and "
              f"{layout['unresolved']:,} lacked inputs in two blank forms.", "",
              f"An independent [signature set](../forms/verified-signatures.json) contains "
              f"{signed['documents']} files. The verifier checked signatures on the recorded revisions "
              f"({signed['current']} current and {signed['earlier']} earlier) plus {signed['timestamps']} document timestamp. "
              "See the [test conditions](../forms/README.md) "
              "for the certificate policy and coverage of later edits."]


def patch_engine(engine, changes):
    check(set(changes) <= set(OUTPUT), "Unexpected output field")
    for field, value in changes.items():
        check(engine.get(field) != value, "Redundant result")
        if value is None:
            del engine[field]
        else:
            engine[field] = value


def unpack(label, record):
    raw = (HERE / "full" / (label + ".json")).read_bytes()
    check(digest(raw) == record["base"], "Wrong original measurements")
    base = json.loads(raw)
    data = {key: record[key] for key in ("schema", "run", "outcomes_sha256", "summary", "issues")}
    rows = data["documents"] = base["documents"]
    changes = record["changes"]
    check(set(changes) <= {r["id"] for r in rows}, "Unknown input")
    for row, counters in zip(rows, record["resources"], strict=True):
        row["cpu_pct"], *peaks = counters
        for name, peak in zip(ENGINES, peaks, strict=True):
            row[name]["peak_mib"] = peak
            if name != "pdfjs" and row["id"] in changes:
                patch_engine(row[name], changes[row["id"]])
    check(outcome_digest(data) == data["outcomes_sha256"], "Public output digest changed")
    return data


def compact(label, capture):
    """Store each changed output once. Refuse to lose any other measured field."""
    raw = (HERE / "full" / (label + ".json")).read_bytes()
    record = {k: v for k, v in capture.items() if k != "documents"}
    record.update(base=digest(raw), changes={}, resources=[])
    for prior, row in zip(json.loads(raw)["documents"], capture["documents"], strict=True):
        record["resources"].append([row["cpu_pct"], *(row[e]["peak_mib"] for e in ENGINES)])
        item = row["native"]
        delta = {k: item.get(k) for k in OUTPUT if prior["native"].get(k) != item.get(k)}
        if delta:
            record["changes"][row["id"]] = delta
    check(unpack(label, record) == capture, "Lossy public capture or divergent reader results")
    return record


def check_controls(folder, standard):
    desktop = json.loads((folder / "node-controls.json").read_bytes())
    validate(desktop)
    keys = grid.controls()
    run = desktop["run"]
    check(run["rounds"] == 5 and sorted(run["selection"]) == sorted(keys), "Control plan")
    for key in (*SHARED, "runner_sha256", "manifest_sha256", "idle_percent"):
        check(run[key] == standard["run"][key], "Changed control build or settings / " + key)
    plan, manifests = br.plans(standard)["standard"]
    plan = [r for r in plan if r["category"] in keys or r["id"] in keys]
    check(len(plan) == 56, "Missing paint controls")
    reference = read("speed/reader-node.json")
    validate(reference)
    for row, ref, earlier in zip(desktop["documents"], plan, reference["documents"], strict=True):
        check(all(row[k] == ref[k] for k in ("id", "sha256", "width", "pages", "tile")), "Changed controls")
        check(row["id"] == earlier["id"] and row["sha256"] == earlier["sha256"], "Changed reference")
        check(0 <= row["pre_cpu_pct"] <= run["idle_percent"], "Busy desktop before " + row["id"])
        for name in ENGINES:
            check(len(row[name]["timings"]) == 5 and row[name]["text_ok"], row["id"])
            for field in ("rgba_sha256", "text_sha256"):
                check(row[name][field] == ref[name][field] == earlier[name][field],
                      f"Desktop drift / {row['id']} / {name} / {field}")
    with ZipFile(br.ZIP) as archive:
        assets = dict(zip=digest(br.ZIP.read_bytes()),
                      font=digest(archive.read("standard_fonts/LiberationSans-Regular.ttf")),
                      modules=[digest(archive.read("build/"+f)) for f in ("pdf.min.mjs", "pdf.worker.min.mjs")])
    runs = {"node": desktop}
    for browser in BROWSERS:
        data = runs[browser] = json.loads((folder / (browser + "-controls.json")).read_bytes())
        br.validate_browser(data, browser, "standard", (plan, manifests), standard, assets, keys)
        for row, ref in zip(data["documents"], plan, strict=True):
            check(all(br.stable(row, name) for name in READERS), "Unstable control / " + row["id"])
            for name in READERS[:2]:
                for field in ("rgba", "text"):
                    check(row[name][field] == ref["native"][field+"_sha256"], "Browser drift / " + row["id"])
    return runs


def verify(folder):
    standard, runs = br.load(folder)
    audits = replay_audits(standard["run"])
    check(audits == json.loads((folder / "audits.json").read_bytes()), "Changed integrated audits")
    controls = check_controls(folder, standard)
    for browser in BROWSERS:
        for key in ("version", "wasm", "driver", "host", "playwright", "node"):
            check(controls[browser]["run"][key] == runs[browser, "standard"]["run"][key],
                  f"Changed browser / {browser} / {key}")
    records = json.loads((folder / "public.json").read_bytes())
    public = [unpack(k, records[k]) for k in COHORTS]
    check_full(*public, read("full/second-initial.json"))
    for data in public:
        for key in SHARED:
            check(data["run"][key] == standard["run"][key], "Different reader / " + key)
    for suite, rows in (("standard", standard["documents"]), ("public", [r for d in public for r in d["documents"]])):
        for i, row in enumerate(rows):
            name, expected = row["id"], row["native"]
            if not expected["rendered"]:
                check("oracle-rejection" in row.get("tags", ()), "Unexpected rejection / " + name)
            check(expected["text_ok"] and row["wasm"]["text_ok"], "Missing text pass / " + name)
            for field in ("rendered", "targets", "pages", "rgba_sha256", "text_sha256"):
                check(expected.get(field) == row["wasm"].get(field), f"Desktop parity / {name} / {field}")
            for browser in BROWSERS:
                view = runs[browser, suite]["documents"][i]
                check(view["id"] == name and view["sha256"] == row["sha256"], "Browser input / " + name)
                for mode in READERS[:2]:
                    item = view[mode]
                    check(br.stable(view, mode) == expected["rendered"] and item["targets"] == expected["targets"],
                          f"Browser coverage / {browser} / {mode} / {name}")
                    for field in ("rgba", "text"):
                        check(item.get(field) == expected.get(field+"_sha256"),
                              f"Browser parity / {browser} / {mode} / {name} / {field}")
    return standard, public, runs, controls, audits["totals"]


def groups(rows):
    vectors = [r["id"] for r in rows if r["category"] == "vectors-shadings"]
    gradients = [d for d in vectors if d.split("/")[1].startswith(("axial-", "radial-"))]
    patterns = [d for d in vectors if d.startswith("vectors-shadings/pattern-")]
    colours = set(grid.controls()) - set(grid.IDS) - {"vectors-shadings"}
    check(list(map(len, (gradients, vectors, patterns, colours))) == [12, 28, 2, 8], "Wrong paint controls")
    return {"Axial and radial": gradients, "Vectors and shadings": vectors, "CMYK mesh": [grid.MESH],
            "Constant function": [grid.CONSTANT], "Patterns": patterns, "Colour controls": colours}


def times(rows, ids, desktop):
    entries = [r for r in rows if r["id"] in ids]
    check(len(entries) == len(ids), "Incomplete paint group")
    measure, engines = (speed, ENGINES) if desktop else (br.time_ms, READERS)
    return [median(measure(r[e]) for r in entries) for e in engines]


def paint(lines, controls):
    prior, colour, current = read("gradient-after.json"), read("speed/icc-after.json"), controls["node"]
    for recorded in (prior, colour):
        validate(recorded)
        for key in ("rounds", "idle_percent", "manifest_sha256", "node_sha256", "build", "cpu",
                    "canvas", "pdfjs_zip_sha256", "node_flags"):
            check(recorded["run"][key] == current["run"][key], "Different historical method / " + key)
    selected = groups(current["documents"])
    lines += ["", "## Paint controls", "",
              "[Previous desktop run](../gradient-after.json) · [Desktop](node-controls.json) · "
              "[Chrome](chrome-controls.json) · [Firefox](firefox-controls.json)", "",
              "The 56 controls use one warm-up and five timed trials. Each table reports the median across "
              "files of the median paired open plus render time, in milliseconds. Lower is faster. "
              "The 12 ramps and two patterns also count in the 28 vectors. The eight colour cases use "
              "the [earlier ICC run](../speed/icc-after.json) as their baseline. The mesh and constant function entries "
              "each cover one file. The constant case uses a Type 1 shading with a constant result."]
    head(lines, ["Group", "Files", "Native before", "Native now", "Node WASM before", "Node WASM now",
                 "Node PDF.js before", "Node PDF.js now"])
    for label, ids in selected.items():
        reference = colour if label == "Colour controls" else prior
        before, after = (times(d["documents"], ids, True) for d in (reference, current))
        add(lines, label, len(ids), *(f"{x:.2f}" for pair in zip(before, after) for x in pair))
    head(lines, ["Group", "Chrome", "Chrome Worker", "Chrome PDF.js", "Firefox", "Firefox Worker", "Firefox PDF.js"])
    for label, ids in selected.items():
        add(lines, label, *(f"{x:.2f}" for b in BROWSERS for x in times(controls[b]["documents"], ids, False)))
    loads = [r["pre_cpu_pct"] for r in current["documents"]]
    lines += ["", "All 56 controls matched the image and normalized text digests of the "
              "[previous reader](../speed/reader-node.json) and the full standard run. The older "
              "[CMYK patch comparison](../speed/README.md#rendering-checks) documents the small raster "
              "change between the gradient baseline and that reader.", "",
              "Each desktop engine starts a fresh process per document. Pre-trial CPU use ranged from "
              f"{min(loads):.2f}% to {max(loads):.2f}% under the 25% limit. Browser runs rotate the "
              "engine order. Prefer within-run comparisons. Power state and host load were not fixed. "
              "The unchanged PDF.js reference also shows substantial timing differences across runs."]


def repeat_times(lines, desktop, seven):
    validate(seven)
    check(desktop["run"]["rounds"] == 5 and seven["run"]["rounds"] == 7, "Wrong repeat count")
    for key in (*SHARED, "manifest_sha256", "runner_sha256", "idle_percent"):
        check(desktop["run"][key] == seven["run"][key], "Changed desktop repeat / " + key)
    check(outcome_digest(desktop) == outcome_digest(seven), "Different desktop outcomes")
    lines += ["", "### Desktop repeatability", "",
              "The [five-trial run](node-standard.json) and [seven-trial run](../../baseline.json) "
              "each covered all 472 files. Both produced the same page and text hashes, coverage and "
              "comparison scores. The table shows the same groups as the 56-file study, measured again "
              "in the two complete runs. Each column gives the median open plus render time in milliseconds."]
    head(lines, ["Group", "Native ×5", "Native ×7", "WASM ×5", "WASM ×7", "PDF.js ×5", "PDF.js ×7"])
    for label, ids in groups(desktop["documents"]).items():
        first, second = (times(d["documents"], ids, True) for d in (desktop, seven))
        add(lines, label, *(f"{v:.2f}" for pair in zip(first, second, strict=True) for v in pair))
    lines += ["", "The vector group includes the axial and radial cases. Compare each engine with "
              "PDF.js in the same session. Variations between sessions also affect the reference engine."]


def compare_display(lines, folder, desktop, controls):
    previous = folder / "prior"
    old = json.loads((previous / "node-standard.json").read_bytes())
    captures = check_controls(previous, old)
    repeat = json.loads((previous / "node-seven.json").read_bytes())
    validate(repeat)
    check(repeat["run"]["rounds"] == 7 and old["run"]["rounds"] == 5, "Wrong repeat count")
    check(old["run"]["revision"] == "ddacfde8d967fa99c003dea441c811c0a1742fba", "Wrong earlier build")
    for key in (*SHARED, "manifest_sha256", "runner_sha256", "idle_percent"):
        check(old["run"][key] == repeat["run"][key], "Changed repeat / " + key)
        if key not in ("revision", "native_sha256", "wasm_sha256"):
            check(old["run"][key] == desktop["run"][key], "Incompatible desktop / " + key)
    check(outcome_digest(old) == outcome_digest(repeat) == outcome_digest(desktop),
          "The two desktop builds disagree")
    for b in BROWSERS:
        for key in ("version", "driver", "host", "playwright", "node"):
            check(controls[b]["run"][key] == captures[b]["run"][key], "Changed browser / " + key)

    ids = groups(desktop["documents"])["Colour controls"]
    lines += ["", "### Display colour and magnification", "",
              "The final pass reuses completely opaque rows with identical sample positions and skips "
              "invisible source colours under matching nearest-neighbour masks. A path outside a CMYK "
              "group can use the document’s CMYK display transform without preparing a reverse conversion. "
              "The [image tests](../../../../tests/check_pdf_gradients.py) include 96 image and ink cases "
              "captured before this change.", "",
              "Page 15 of [2023.acl-long.92](https://aclanthology.org/2023.acl-long.92.pdf) "
              "failed a full-page preview during integration. It reuses CMYK images through text clips. "
              "The image cache now reuses direct colour defaults within a resolved resource dictionary. "
              "It includes soft-mask coverage in the matte conversion key. Rasterization limits sampling "
              "to the clip bounds. Partial tiles can skip image decoding outside the visible area.", "",
              "The [tile check](../../check_display_tiles.mjs) compares a 640-pixel preview and "
              "two tile grids with native reference hashes. The grids cover full pages at widths of 840, "
              "1,200 and 2,000 pixels and a 1,279 × 1,197 pixel region at width 6,000. The grids overlap "
              "the same region at different boundaries to expose seams. The ordinary full-page run remains "
              "independent of this check.", "",
              "The [five-trial](prior/node-standard.json) and [seven-trial](prior/node-seven.json) runs of "
              "`ddacfde8d` produced the same outcomes as the final five-trial run across all 472 inputs. "
              "The table compares the eight colour controls from the separate five-trial sessions. "
              "All times are in milliseconds. Both PDF.js columns use the same reference package. "
              "The mixed workload includes two images, a solid fill, four ICC rendering-intent cases "
              "and one soft mask with a matte."]
    head(lines, ["Environment", "Mode", "Earlier", "Current", "PDF.js earlier", "PDF.js current"])
    for env in ("node", *BROWSERS):
        native = env == "node"
        label = "Desktop" if native else LABEL[env]
        earlier, now = (times(dataset[env]["documents"], ids, native) for dataset in (captures, controls))
        modes = ("Native", "WASM") if native else ("Direct", "Worker")
        for i, name in enumerate(modes):
            add(lines, f"[{label}](prior/{env}-controls.json)", name, f"{earlier[i]:.2f}", f"{now[i]:.2f}",
                f"{earlier[2]:.2f}", f"{now[2]:.2f}")


def public_latency(lines, browsers):
    lines += ["", "### All completed public trials", "",
              "This comparison retains files with variable results when all six browser configurations "
              "completed every timed trial. Files with failed trials remain in the coverage table above. "
              "Medians and nearest-rank P95 cover whole documents, including open and render, in milliseconds. "
              "Source rows separate recurring templates and long documents from the overall result."]
    head(lines, ["Browser", "Source", "Files", "Pages", "Direct", "Worker", "PDF.js", "P95 direct",
                 "P95 Worker", "P95 PDF.js"])
    complete = br.paired(browsers, "public", br.finished)
    for b in BROWSERS:
        docs = browsers[b, "public"]["documents"]
        rows = [docs[i] for i in complete]
        sources = sorted({r["category"] for r in docs})
        for source in ["All", *sources]:
            group = [r for r in rows if source == "All" or r["category"] == source]
            times = [sorted(br.time_ms(r[n]) for r in group) for n in READERS]
            add(lines, LABEL[b], source, len(group), f"{sum(r['pages'] for r in group):,}",
                *(f"{median(t):.2f}" if t else "—" for t in times),
                *(f"{t[ceil(.95*len(t))-1]:.2f}" if t else "—" for t in times))
    if len(complete) < len(browsers[BROWSERS[0], "public"]["documents"]):
        lines += ["", "The following cases lacked a complete set of timed trials. An alpha failure "
                  "means the white-background capture contained non-opaque pixels. Page numbers start at one."]
        head(lines, ["Browser", "Reader", "File", "Stage", "Page"])
        for b in BROWSERS:
            for row in browsers[b, "public"]["documents"]:
                for name in READERS:
                    if br.finished(row, name):
                        continue
                    for stage, slot, _ in row[name].get("errors") or [("incomplete", -1, "")]:
                        add(lines, LABEL[b], LABEL[name], f"`{row['id']}`", stage,
                            slot+1 if 0 <= slot < row["pages"] else "—")
    lines += ["", "Only one engine runs at a time. The order rotates between files and trials. "
              "The timer includes reopening the in-memory file, Worker communication and RGBA readback. "
              "It excludes downloads, engine initialization, text extraction and hashing. Each page context "
              "serves up to 40 files. The JSON includes text timings, CPU usage for each triplet and "
              "the specific pages with changed digests. See the [earlier browser measurements](../browser/README.md) "
              "for a previous reader build."]


def render(folder, baseline=br.HERE / "baseline.json"):
    desktop, public, browsers, controls, audits = verify(folder)
    run = desktop["run"]
    variants = [browsers[b, "public"]["run"] for b in BROWSERS]
    versions = " and ".join(LABEL[v["browser"]] + " " + v["version"] for v in variants)
    rejected = sum(not r["native"]["rendered"] for r in desktop["documents"])
    count = len(desktop["documents"])
    total = sum(s["summary"]["sampled_pages"] for s in public)
    lines = ["# Integrated PDF validation", "",
             f"Build `{run['revision']}` completed all {total:,} pages of 1,000 public PDFs. "
             "Native, Node WASM and both direct and Worker views in Chrome and Firefox "
             "returned identical complete raster sets and normalized text digests. The checks "
             "compare readers with the same Liberation Sans fallback. An empty text result "
             "is allowed. See the [separate Unicode audit](../unicode/compose.md) for raw text "
             "with additional fonts.", "",
             f"The [standard run](node-standard.json) covers {count} inputs, 644 pages and three tiles. "
             f"EXReader rendered {count-rejected} files completely. All {rejected} other files are tagged "
             "for expected rejection in the input manifest. The tables retain these inputs.", "",
             f"The desktop used {run['cpu']}, Node {run['node']} and @napi-rs/canvas {run['canvas']}. "
             f"Playwright {variants[0]['playwright']} ran headless {versions} on the same computer. "
             f"PDF.js {run['pdfjs']} used its own browser worker. The desktop comparison uses the same "
             "Release configuration with AVIF disabled as the earlier benchmark. The Windows showcase "
             "ships the default codecs.", "",
             "## Public page coverage", "",
             "[Replay data](public.json) · [Original page sets](../full/README.md) · "
             "[Scan comparison](../full/visual.md)", "",
             "Each file has equal weight in the SSIM and mean absolute RGB error columns. The reference "
             "is Node PDF.js. The all-page capture checks every page with no timing rounds. "
             "The last column counts nonempty documents with identical normalized strings."]
    head(lines, ["Cohort", "Files", "Pages", "EXReader white pages", "PDF.js white pages",
                 "SSIM", "RGB error (0–255)", "Text similarity", "Exact nonempty text"])
    for label, data in zip(COHORTS, public, strict=True):
        item = data["summary"]["native"]
        add(lines, label.title(), item["rendered"], f"{item['captured_pages']:,}",
            item["white_pages"], data["summary"]["pdfjs"]["white_pages"],
            f"{item['ssim']:.4f}", f"{item['mae']:.2f}", f"{item['similarity']:.2%}",
            f"{item['text_nonempty_exact']}/{item['text_nonempty']}")
    paint(lines, controls)
    repeat_times(lines, desktop, json.loads(baseline.read_bytes()))
    compare_display(lines, folder, desktop, controls)
    lines += ["", "## Full browser runs", "",
              "Each browser runs every page once for capture, then five measured trials on the standard set "
              "and three on the public set. Complete images and page text must match the initial digests on "
              "every repeat to count as stable. The last two columns count files with a difference across repeats."]
    head(lines, ["Input and browser", "Reader", "Files", "Full renders", "Images", "Full text passes",
                 "Stable", "Pixel changes", "Text changes"])
    for suite in br.SUITES:
        for b in BROWSERS:
            rows = browsers[b, suite]["documents"]
            for name in READERS:
                add(lines, f"[{suite} / {LABEL[b]}]({b}-{suite}.json)", LABEL[name], len(rows),
                    sum(br.complete(r, name) for r in rows), sum(r[name]["targets"] for r in rows),
                    sum(r[name]["textPages"] == r["pages"] for r in rows), sum(br.stable(r, name) for r in rows),
                    *(sum(bool(r[name].get(k)) for r in rows) for k in ("rasterChanges", "textChanges")))
    lines += ["", "The paired subset is stable on all three modes in both browsers. Times are medians of "
              "per-file open plus full render times in milliseconds. Each ratio is the median of the "
              "per-file PDF.js time divided by the EXReader time. Ratios above one favour EXReader. "
              "The faster and slower counts use a symmetric factor of 1.10."]
    head(lines, ["Set", "Browser", "Paired files", "Mode", "EXReader ms", "PDF.js ms",
                 "Median ratio", "Faster", "Near tie", "Slower"])
    for suite in br.SUITES:
        paired = br.paired(browsers, suite)
        check(paired, "No stable browser pairs")
        for b in BROWSERS:
            rows = [browsers[b, suite]["documents"][i] for i in paired]
            reference = median(br.time_ms(r["pdfjs"]) for r in rows)
            for name in READERS[:2]:
                ahead, ties, behind, ratio = br.wins(rows, name)
                add(lines, suite, LABEL[b], len(paired), LABEL[name],
                    f"{median(br.time_ms(r[name]) for r in rows):.2f}", f"{reference:.2f}",
                    f"{ratio:.3f}×", ahead, ties, behind)
    public_latency(lines, browsers)
    audit_table(lines, audits)
    lines += ["", "## Reproduction", "",
              f"- The Native library SHA-256 is `{run['native_sha256']}`.",
              f"- The WASM SHA-256 is `{run['wasm_sha256']}`.",
              "- Run `python -B tools/hell_corpus/integration_report.py --check` to reconstruct both cohorts, "
              "verify the input plans, reader identities, timings, outcomes and six-way parity, then compare "
              "the tables to this file. It needs only the checkout and Python.",
              "- Keep the five measurements under `prior/` for comparison with the previous display "
              "implementation. Both standard runs cover identical manifests and compare outcomes without "
              "timings or peak memory.",
              "- Follow the [input and runtime setup](../README.md). Use `run_benchmark.py` for the full "
              "standard set and the controls with five rounds and `--idle-percent 25`. Repeat the standard "
              "set with seven rounds and pass that record to `integration_report.py --baseline FILE`. Use "
              "`run_browsers.mjs` for each browser with `--suite standard --rounds 5` and "
              "`--suite public --rounds 3`. Pass the control files’ `run.selection` values as repeated "
              "`--only` options for the separate five-round standard controls.",
              "- Run `wild_compare.py --scope all` on both manifests. Pass those two outputs in order to "
              "`integration_report.py --capture FIRST SECOND --audits AUDITS --folder DIR`, alongside the desktop and "
              "browser JSON files with the same names as here. The public data stores the build identity, "
              "resource measurements and output changes relative to the two original all-page runs. "
              "Run `node tools/hell_corpus/check_display_tiles.mjs build/wild` with the downloaded files "
              "to replay the separate comparison of CMYK tiles. "
              "The verifier requires a lossless reconstruction of every measured field.",
              "- Under `AUDITS`, save the six [raw text](../unicode/compose.md) and three "
              "[form and signature](../forms/README.md) checks at the relative paths in "
              "[audits.json](audits.json). The capture compares every result after substituting the "
              "two new binary hashes in the earlier studies. Each SHA-256 covers the complete measured "
              "object serialized as compact JSON with sorted keys and ASCII escapes.", ""]
    return "\n".join(lines)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--folder", type=Path, default=FOLDER)
    cli.add_argument("--baseline", type=Path, default=br.HERE / "baseline.json")
    cli.add_argument("--audits", type=Path, help="Directory containing the live unicode/ and forms/ studies")
    mode = cli.add_mutually_exclusive_group(required=True)
    mode.add_argument("--capture", type=Path, nargs=2, metavar=("FIRST", "SECOND"))
    mode.add_argument("--check", action="store_true")
    args = cli.parse_args()
    if bool(args.capture) != bool(args.audits):
        cli.error("--capture requires --audits, and --check reads the recorded audit fingerprints")
    target = args.folder / "README.md"
    if args.capture:
        measurements = [json.loads(p.read_bytes()) for p in args.capture]
        check_full(*measurements, read("full/second-initial.json"))
        write_json(args.folder / "audits.json", replay_audits(measurements[0]["run"], args.audits))
        write_json(args.folder / "public.json",
                   {k: compact(k, v) for k, v in zip(COHORTS, measurements, strict=True)})
    text = render(args.folder, args.baseline)
    if args.check:
        check(text == target.read_text(encoding="utf-8"), "Stale integration report")
        print("Verified desktop and browser measurements for 472 standard and 1,000 public PDFs")
    else:
        target.write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
