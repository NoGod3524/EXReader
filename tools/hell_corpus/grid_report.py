#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Rebuild the browser follow-up from 20 inputs, two builds and three runtimes."""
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


def load(folder):
    standard = json.loads((br.PUBLISHED/"node-standard.json").read_bytes())
    full, manifest = br.plans(standard)["standard"]
    plan = [d for d in full if d["id"] in IDS]
    br.check(len(plan) == len(set(IDS)) == 20, "Unexpected selection")
    with ZipFile(br.ZIP) as package:
        assets = dict(zip=br.digest(br.ZIP.read_bytes()), font=br.digest(package.read("standard_fonts/LiberationSans-Regular.ttf")),
                      modules=[br.digest(package.read("build/"+f)) for f in ("pdf.min.mjs", "pdf.worker.min.mjs")])
    runs = {}
    for stage in STAGES:
        for platform in PLATFORMS:
            data = json.loads((folder/f"grid-{stage}-{platform}.json").read_bytes())
            runs[stage, platform] = data
            run = data["run"]
            if platform == "node":
                br.validate(data)
                br.check(run["rounds"] == 5 and sorted(run["selection"]) == sorted(IDS), "Desktop trials")
                for k in ("manifest_sha256", "node_sha256", "pdfjs_zip_sha256", "build", "runner_sha256"):
                    br.check(run[k] == standard["run"][k], "Reference changed / "+k)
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
            br.validate_browser(data, platform, "standard", (plan, manifest), desktop, assets, IDS)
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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--selection", action="store_true")
    parser.add_argument("--folder", type=Path, default=ROOT)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.selection:
        print(" ".join("--only "+key for key in IDS))
    else:
        text = render(load(args.folder))
        if args.out:
            args.out.write_bytes(text.encode())
        else:
            print(text, end="")
