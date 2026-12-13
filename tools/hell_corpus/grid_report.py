#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the paint follow-ups and rebuild the three-runtime timing tables."""
import argparse
import json
from pathlib import Path
from statistics import median
from zipfile import ZipFile

import browser_report as br

ROOT = br.PUBLISHED.parent / "speed"
STAGES = ("before", "after")
PLATFORMS = ("node", "chrome", "firefox")
DESKTOP = ("native", "wasm", "pdfjs")
AXES = ["real-samples/shading-function-"+str(n) for n in (0, 1, 2, 4, 5, 6, 52, 53)]
INKS = [f"real-samples/native-radial-{i}-{m}" for i in range(3) for m in ("normal", "multiply", "screen")]
SAMPLED = "real-samples/shading-function-3"
CONSTANT = "real-samples/shading-function-inks"
MESH = "real-samples/shading-mesh7-cmyk"
IDS = [CONSTANT, MESH, *AXES[:3], SAMPLED, *AXES[3:], *INKS]


def controls():
    colours = json.loads((ROOT/"icc-after.json").read_bytes())["run"]["selection"]
    return ["vectors-shadings", *IDS, *colours]


def check_reader_build(run, replay_dir):
    import wild_replay

    main = ROOT.parent
    proof = (replay_dir or main/"full")/"replay.json"
    forms = (replay_dir or main/"forms")/"irs-forms.json"
    replay = json.loads(proof.read_bytes())
    wild_replay.check(replay, json.loads(forms.read_bytes()))
    for cohort in replay["cohorts"].values():
        for key in ("native_sha256", "wasm_sha256", "cpu", "host", "node", "node_flags", "build"):
            br.check(run[key] == cohort["run"][key], "All-page build mismatch / "+key)
    br.check(br.is_hash(run["runner_sha256"]) and run["idle_percent"] == 25, "Trial settings")


def load(folder, integrated=False, replay_dir=None):
    standard = json.loads((br.PUBLISHED/"node-standard.json").read_bytes())
    full, manifest = br.plans(standard)["standard"]
    keys = controls() if integrated else IDS
    plan = [d for d in full if d["id"] in keys or d["category"] in keys]
    br.check(len(plan) == (56 if integrated else 20) and len(keys) == len(set(keys)), "Unexpected selection")
    with ZipFile(br.ZIP) as package:
        assets = dict(zip=br.digest(br.ZIP.read_bytes()), font=br.digest(package.read("standard_fonts/LiberationSans-Regular.ttf")),
                      modules=[br.digest(package.read("build/"+f)) for f in ("pdf.min.mjs", "pdf.worker.min.mjs")])
    runs = {}
    for stage in (("reader",) if integrated else STAGES):
        prefix = "reader" if integrated else "grid-"+stage
        for platform in PLATFORMS:
            data = json.loads((folder/f"{prefix}-{platform}.json").read_bytes())
            runs[stage, platform] = data
            run = data["run"]
            if platform == "node":
                br.validate(data)
                br.check(run["rounds"] == 5 and sorted(run["selection"]) == sorted(keys), "Desktop trials")
                for k in ("manifest_sha256", "node_sha256", "pdfjs_zip_sha256", "build", "canvas", "pdfjs"):
                    br.check(run[k] == standard["run"][k], "Reference changed / "+k)
                if integrated:
                    check_reader_build(run, replay_dir)
                else:
                    br.check(run["runner_sha256"] == standard["run"]["runner_sha256"], "Runner changed")
                for row, ref in zip(data["documents"], plan, strict=True):
                    for key in ("id", "sha256", "width", "pages", "tile"):
                        br.check(row[key] == ref[key], "Input changed / "+key)
                    for engine in DESKTOP:
                        sample = row[engine]
                        br.check(len(sample["timings"]) == 5 and sample["text_ok"] and sample["rendered"],
                                 "Desktop incomplete: "+row["id"])
                        for k in ("rgba_sha256", "text_sha256"):
                            br.check(sample[k] == ref[engine][k], f"Desktop changed: {row['id']} / {engine} / {k}")
                continue
            desktop = runs[stage, "node"]
            br.validate_browser(data, platform, "standard", (plan, manifest), desktop, assets, keys)
            for row, ref in zip(data["documents"], plan, strict=True):
                for engine in br.READERS:
                    br.check(br.stable(row, engine), "Unstable: "+row["id"]+" / "+engine)
                    if engine != "pdfjs":
                        for key in ("text", "rgba"):
                            br.check(row[engine][key] == ref["wasm"][key+"_sha256"], "Browser mismatch: "+row["id"])
            if stage == "after":
                old = runs["before", platform]
                for k in ("version", "host", "playwright", "node", "zip", "font", "modules", "selection"):
                    br.check(run[k] == old["run"][k], "Browser environment changed / "+k)
                for r, a in zip(data["documents"], old["documents"], strict=True):
                    for k in ("rgba", "text"):
                        br.check(r["pdfjs"][k] == a["pdfjs"][k], f"PDF.js output changed: {r['id']}")
    return runs


def render(runs):
    lines = ["# Two-input functions and CMYK transparency groups", "",
             "The [browser series](../browser/README.md) identified additional slow cases. "
             "These twenty files were selected after inspection. The numbers describe this workload only.",
             "", "## Paired timings", "",
             "Each cell gives the median before → after in milliseconds. Each file contributes one median "
             "of five paired open and render trials following a warm-up. The last two rows of each group are "
             "controls. The desktop row uses Native, Node WASM and the pinned Node PDF.js canvas backend. "
             "Browser rows use direct WASM, a dedicated EXReader Worker and PDF.js with its dedicated worker."]
    br.head(lines, ["Runtime", "Group", "Files", "Native or direct WASM", "Node WASM or Worker", "PDF.js"])
    groups = [("Calculator", AXES), ("Sampled function", [SAMPLED]), ("CMYK disks", INKS),
              ("Constant function", [CONSTANT]), ("CMYK mesh", [MESH])]
    for platform in PLATFORMS:
        desktop = platform == "node"
        for label, ids in groups:
            def cell(engine):
                def aggregate(stage):
                    rows = runs[stage, platform]["documents"]
                    timing = br.speed if desktop else br.time_ms
                    return median(timing(r[engine]) for r in rows if r["id"] in ids)
                return " → ".join(f"{aggregate(s):.2f}" for s in STAGES)
            row_name = "Desktop" if desktop else br.LABEL[platform]
            br.add(lines, row_name, label, len(ids), *(cell(n) for n in (DESKTOP if desktop else br.READERS)))
    lines += ["", "## What is cached", "",
              "- A two-input calculator can reuse its diagonal only if every intermediate value depends on "
              "one axis at most. Mixed axes, branches and computed stack operations use the full evaluator. "
              "The same 512 × 512 texels are painted and charged to the original work budget.",
              "- Small bilinear tables unpack samples once. Horizontal positions are prepared once for the "
              "whole grid. The four corners accumulate in the original order to retain byte rounding.",
              "- A constant CMYK disk can share one composite over a full row with identical isolated "
              "backdrop values. The fast path bounds transform error and checks that interpolation error "
              "cannot move any of the four ink values into a different float rounding interval. "
              "Partial coverage, masks, knockout, tracked shapes and nonuniform rows retain scalar composition.",
              "", "## Checks and reproduction", "",
              "For both builds, the hashes for every EXReader image and normalized text agree with "
              "the full [desktop reference](../browser/node-standard.json) in all six EXReader modes. "
              "PDF.js repeated its own results within each runtime. The additional generated checks in "
              "[check_pdf_gradients.py](../../../../tests/check_pdf_gradients.py) include 56 new grids and disks, "
              "including rotated matrices, different sample widths and nonuniform backdrops.",
              "", "Use [the browser setup](../README.md#browser-replay) to run both five-trial commands with "
              "the same selected IDs. Get the selection with "
              "<code>python -B tools/hell_corpus/grid_report.py --selection</code>. "
              "Rebuild these tables with <code>python -B tools/hell_corpus/grid_report.py</code>.", ""]
    for stage in STAGES:
        links = [f"[{p}](grid-{stage}-{p}.json)" for p in PLATFORMS]
        lines.append("- "+stage.title()+" · "+" · ".join(links))
    return "\n".join(lines)+"\n"


def desktop_comparison(lines, desktop, groups):
    # These two selections overlap the current one in exactly 38 documents.
    current_rows = {r["id"]: r for r in desktop["documents"]}
    before = {}
    for path in (ROOT.parent/"gradient-after.json", ROOT/"icc-before.json"):
        data = json.loads(path.read_bytes())
        br.validate(data)
        for key in ("manifest_sha256", "node_sha256", "pdfjs_zip_sha256", "build", "canvas",
                    "pdfjs", "rounds", "idle_percent", "cpu", "host", "node", "node_flags"):
            br.check(data["run"][key] == desktop["run"][key], "Before run changed / "+key)
        for row in data["documents"]:
            name = row["id"]
            if name not in current_rows:
                continue
            br.check(name not in before and row["sha256"] == current_rows[name]["sha256"], "Input: "+name)
            before[name] = row
            for engine in DESKTOP:
                old, now = row[engine], current_rows[name][engine]
                br.check(old["text_sha256"] == now["text_sha256"], "Text: "+name)
                changed = old["rgba_sha256"] != now["rgba_sha256"]
                br.check(changed == (name == MESH and engine != "pdfjs"), "Pixels: "+name)
    br.check(set(before) == set().union(*(set(ids) for _, ids in groups)), "Wrong before cases")
    lines += ["## Desktop changes since the holdout repairs", "",
              "The [post-holdout controls](../gradient-after.json) and [earlier colour run](icc-before.json) share "
              "38 files with this run. They used the same host, compiler, Node runtime, canvas backend, "
              "PDF.js package and five-trial method. The reader and its Web bindings have changed. "
              "The first four rows compare against the [holdout study](../../../../docs/validation/"
              "PDFJS_FULL_AND_HOLDOUT.md#gradient-sampling-after-the-holdout-repairs). The fifth compares "
              "against the separate colour run. Each cell shows the earlier and current medians in milliseconds. "
              "The two PDF.js timings show how much the same reference varied between runs."]
    br.head(lines, ["Group", "Files", "Native", "Node WASM", "Node PDF.js"])
    for label, ids in groups:
        def cell(engine):
            return " → ".join(f"{median(br.speed(data[k][engine]) for k in ids):.2f}"
                              for data in (before, current_rows))
        br.add(lines, label, len(ids), *(cell(n) for n in DESKTOP))
    lines += ["", "All 38 text hashes and all PDF.js images matched the earlier runs. "
              "The CMYK tensor mesh was the only EXReader image that changed. "
              "The [patch comparison](README.md#rendering-checks) quantifies that change.", ""]


def current(runs):
    lines = ["# Paint timings after reader integration", "",
             "The release build from the [full replay](../full/replay.json) ran 56 controls from the "
             "standard suite. Each file had a warm-up and five timed trials in each runtime. "
             "The table reports median paired open and render time in milliseconds. Each file has equal "
             "weight. The 12 gradient cases are included in the 28 vector cases. Rows with one case "
             "measure only that example. Text extraction and output hashing run outside the timer.", "",
             "[Desktop trials](reader-node.json) · [Chrome trials](reader-chrome.json) · "
             "[Firefox trials](reader-firefox.json) · [Earlier before and after timings](README.md)", ""]
    colours = set(controls()) - set(IDS) - {"vectors-shadings"}
    rows = runs["reader", "node"]["documents"]
    vectors = [r["id"] for r in rows if r["category"] == "vectors-shadings"]
    groups = [("Axial and radial", [key for key in vectors if key.startswith(("vectors-shadings/axial-",
                                                                            "vectors-shadings/radial-"))]),
              ("Vectors and shadings", vectors), ("CMYK tensor mesh", [MESH]), ("Constant function", [CONSTANT]),
              ("Colour controls", colours), ("Calculator", AXES), ("Sampled function", [SAMPLED]),
              ("CMYK disks", INKS)]
    br.check([len(g) for _, g in groups] == [12, 28, 1, 1, 8, 8, 1, 9], "Control groups changed")
    desktop_comparison(lines, runs["reader", "node"], groups[:5])
    for platform in PLATFORMS:
        data = runs["reader", platform]
        desktop = platform == "node"
        title = "Native and Node" if desktop else br.LABEL[platform]+" "+data["run"]["version"]
        lines += ["## "+title, ""]
        br.head(lines, ["Group", "Files"] + (["Native", "Node WASM", "Node PDF.js"] if desktop else
                                             ["Direct WASM", "EXReader Worker", "PDF.js"]))
        timing = br.speed if desktop else br.time_ms
        for label, ids in groups:
            group = [r for r in data["documents"] if r["id"] in ids]
            br.check(len(group) == len(ids), "Missing cases in "+label)
            engines = DESKTOP if desktop else br.READERS
            br.add(lines, label, len(ids), *(f"{median(timing(r[e]) for r in group):.2f}" for e in engines))
        lines.append("")
    lines += ["## Verification and reproduction", "",
              "The accepted runs have identical EXReader raster and normalized text hashes in all six modes "
              "and the [desktop reference](../browser/node-standard.json). Each browser also reproduced "
              "its PDF.js warm-up results across all trials. These controls measure specific paint paths. "
              "See the [1,000-document study](../browser/README.md) for a broader workload.", "",
              "Use the [benchmark setup](../README.md#browser-replay) and supply the same selection from "
              "<code>python -B tools/hell_corpus/grid_report.py --reader --selection</code> to "
              "<code>run_benchmark.py</code> and both standard <code>run_browsers.mjs</code> commands. "
              "Use five rounds and the 25% desktop idle threshold. Save the three JSON outputs as "
              "<code>reader-node.json</code>, <code>reader-chrome.json</code> and <code>reader-firefox.json</code>. "
              "For a fresh build, generate <code>replay.json</code> and <code>irs-forms.json</code> in the "
              "same folder using the [all-page instructions](../README.md#integrated-replay). "
              "Verify both cohort builds and regenerate the table with "
              "<code>python -B tools/hell_corpus/grid_report.py --reader --folder build/wild "
              "--replay-dir build/wild</code>. To verify the published data offline, use "
              "<code>python -B tools/hell_corpus/grid_report.py --reader</code>."]
    return "\n".join(lines)+"\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--selection", action="store_true")
    parser.add_argument("--reader", action="store_true", help="Check the integrated build on 56 controls")
    parser.add_argument("--folder", type=Path, default=ROOT)
    parser.add_argument("--replay-dir", type=Path, help="Fresh build's replay.json and irs-forms.json")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.replay_dir and (not args.reader or args.selection):
        parser.error("--replay-dir requires an integrated timing check with --reader")
    if args.selection:
        print(" ".join("--only "+key for key in (controls() if args.reader else IDS)))
    else:
        text = current(load(args.folder, True, args.replay_dir)) if args.reader else render(load(args.folder))
        if args.out:
            args.out.write_bytes(text.encode())
        else:
            print(text, end="")
