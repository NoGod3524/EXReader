#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify the reader paint follow-up against the original inputs and print paired medians."""
import argparse
import json
from pathlib import Path
from statistics import median
from zipfile import ZipFile

import browser_report as br
import grid_report as gr


def read(path):
    return json.loads(path.read_bytes())


def verify(folder):
    previous = read(gr.ROOT / "reader-node.json")
    standard = read(br.PUBLISHED / "node-standard.json")
    plans = br.plans(standard)
    desktop = read(folder / "quality-node.json")
    br.validate(desktop)
    keys = gr.controls()
    for key in ("rounds", "idle_percent", "manifest_sha256", "node_sha256", "pdfjs_zip_sha256",
                "build", "canvas", "pdfjs", "node_flags"):
        br.check(desktop["run"][key] == previous["run"][key], "Changed method / "+key)
    br.check(sorted(desktop["run"]["selection"]) == sorted(keys), "Desktop controls")
    plan, manifest = plans["standard"]
    plan = [r for r in plan if r["id"] in keys or r["category"] in keys]
    br.check(len(plan) == 56, "Control count")
    for r, ref in zip(desktop["documents"], plan, strict=True):
        for key in ("id", "sha256", "width", "pages", "tile"):
            br.check(r[key] == ref[key], "Input changed / "+key)
        for name in gr.DESKTOP:
            item = r[name]
            br.check(item["rendered"] and item["text_ok"] and len(item["timings"]) == 5, r["id"])
            for key in ("rgba_sha256", "text_sha256"):
                br.check(item[key] == ref[name][key], f"Desktop changed / {r['id']} / {name} / {key}")
    with ZipFile(br.ZIP) as z:
        assets = dict(zip=br.digest(br.ZIP.read_bytes()),
                      font=br.digest(z.read("standard_fonts/LiberationSans-Regular.ttf")),
                      modules=[br.digest(z.read("build/"+f)) for f in ("pdf.min.mjs", "pdf.worker.min.mjs")])
    runs = dict(node=desktop)
    for name in ("chrome", "firefox", "pilot"):
        data = runs[name] = read(folder / f"quality-{name}.json")
        if name == "pilot":
            browser, suite, selected = "firefox", "public", data["run"]["selection"]
            inputs, hashes = plans[suite]
            inputs = [r for r in inputs if r["id"] in selected]
            br.check(len(inputs) == len(set(selected)) == 8, "Pilot inputs")
            refs = {r["id"]: r["direct"] for r in read(br.PUBLISHED / "firefox-public.json")["documents"]}
        else:
            browser, suite, selected = name, "standard", keys
            inputs, hashes = plan, manifest
            refs = {r["id"]: dict(rgba=r["native"]["rgba_sha256"], text=r["native"]["text_sha256"])
                    for r in desktop["documents"]}
        br.validate_browser(data, browser, suite, (inputs, hashes), desktop, assets, selected)
        for row in data["documents"]:
            for mode in br.READERS:
                br.check(br.stable(row, mode), f"Unstable / {row['id']} / {mode}")
                if mode != "pdfjs":
                    for key in ("text", "rgba"):
                        br.check(row[mode][key] == refs[row["id"]][key], f"Mismatch / {row['id']} / {key}")
    return runs


def report(folder):
    runs = verify(folder)
    rows = runs["node"]["documents"]
    vectors = [r["id"] for r in rows if r["category"] == "vectors-shadings"]
    groups = {"Axial and radial": [k for k in vectors if k.split("/")[1].startswith(("axial-", "radial-"))],
              "Vectors and shadings": vectors, "CMYK mesh": [gr.MESH], "Constant function": [gr.CONSTANT],
              "Patterns": [k for k in vectors if k.startswith("vectors-shadings/pattern-")],
              "Colour controls": set(gr.controls()) - set(gr.IDS) - {"vectors-shadings"}}
    br.check([len(g) for g in groups.values()] == [12, 28, 1, 1, 2, 8], "Control selection")
    lines = []
    for name, data in runs.items():
        desktop = name == "node"
        engines, timing = (gr.DESKTOP, br.speed) if desktop else (br.READERS, br.time_ms)
        if name == "pilot":
            groups = {r["id"]: [r["id"]] for r in data["documents"]}
        for label, ids in groups.items():
            selected = [r for r in data["documents"] if r["id"] in ids]
            br.check(len(selected) == len(ids), "Incomplete group")
            br.add(lines, name, label, len(ids),
                   *(f"{median(timing(r[e]) for r in selected):.2f}" for e in engines))
    return "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--folder", type=Path, default=gr.ROOT)
    print(report(parser.parse_args().folder))
