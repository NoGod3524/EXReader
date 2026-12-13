#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check both PDF engines against pre-optimization raster hashes on gradients and tiling patterns."""
import argparse
from base64 import b64encode
from hashlib import sha256
import json
import os
from pathlib import Path
import random
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/hell_corpus"))

from graphics import function  # noqa: E402
from pdf_writer import PDF  # noqa: E402
from run_native import Reader  # noqa: E402

# SHA-256 of the concatenated lowercase RGBA digests at affac94be on Win64.
REFERENCE = "144268892d5b1d444f47835e47f90cb0698959a74829b051fa4d3e78ea31d789"
# Additional rasters from 9749f189a before the span, tile and constant optimizations.
PAINT_REFERENCE = "ea881ac1c798779625fd7327f6d19bbb1e45dfa309fec060f2a1f6354b88d12b"
WASM = """
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {pathToFileURL} from "node:url";
const {createPDFEngine} = await import(pathToFileURL(process.argv[1]).href);
const engine = await createPDFEngine();
const hashes = [];
try {
  for (const [data, width] of JSON.parse(readFileSync(0, "utf8"))) {
    engine.open(Buffer.from(data, "base64"));
    const image = engine.render(0, width);
    hashes.push(createHash("sha256").update(image.rgba).digest("hex"));
    engine.close();
  }
} finally {
  engine.destroy();
}
console.log(JSON.stringify(hashes));
"""


def cases():
    rng = random.Random(719883)
    matrices = ("1 0 0 1 0 0", "1.1 -0.2 0.3 1.2 -10 15", "0.8 0.2 0.1 -0.95 8 144")
    clips = ("", "1.6 2.4 146.1 145.8 re W n ", "23 10 m 140 58 l 14 116 l h W n ")
    for i in range(68):
        doc = PDF()
        kind = 2 + i % 2
        extend = ("false false", "true false", "false true", "true true")[i // 2 % 4]
        mode = ("linear", "stitch", "sampled", "power")[i // 8 % 4]
        coords = [rng.randint(2, 80), rng.randint(2, 80), rng.randint(88, 144), rng.randint(90, 144)]
        if kind == 3:
            coords.insert(2, rng.randint(1, 12))
            coords.append(210 if i % 8 < 6 else 20)
        if i >= 64:
            coords = ((100, 20, 100.000001, 20.00001), (50, 75, 0, 50, 75, 140),
                      (0, 0, 160, 0), (75, 75, 11, 75, 75, 35))[i - 64]
        shading = doc.obj(f"<< /ShadingType {kind} /ColorSpace /DeviceRGB /Coords [{' '.join(map(str, coords))}] "
                          f"/Extend [{extend}] /Function {function(doc, mode)} >>")
        doc.page(clips[i % 3] + matrices[i % 6 // 2] + " cm /S sh",
                 f"/Shading << /S {shading} >>", box="0 0 160 160")
        yield doc.finish(), (160, 215, 287)[i % 3]


def paint_cases():
    """Tiling boundaries, non-constant calculator inputs and sensitive ramps."""
    for i, matrix in enumerate(("1 0 0 1 0 0", "-1 .25 .35 1 25 7", ".6 .75 -.75 .6 3 -16",
                                ".8 .2 -.25 -.85 -42 26", "1 0 0 1 -1000.25 1003.75")):
        for paint in (1, 2):
            for step in ("32 -25", "28.75 25.125", "-20 16"):
                pdf = PDF()
                dx, dy = step.split()
                cell = ("0 .2 1 rg " if paint == 1 else "") + "0 0 m 26 2 l 14 22 l h f "
                cell += (".9 .7 0 rg " if paint == 1 else "") + "2 1 13.5 8.25 re f"
                obj = pdf.stream(cell, f"/Type /Pattern /PatternType 1 /PaintType {paint} /TilingType 1 "
                                 f"/BBox [-1 -1 26 22] /XStep {dx} /YStep {dy} /Matrix [{matrix}] /Resources << >>")
                color = "/Pattern cs /P scn" if paint == 1 else "/PC cs .5 .3 .9 /P scn"
                pdf.page(f"{color} 1.3 2.65 113.1 94 re f", f"/Pattern << /P {obj} >> "
                         "/ColorSpace << /PC [/Pattern /DeviceRGB] >>", box="0 0 128 100")
                yield pdf.finish(), 142 + i * 19
    for code in ("pop pop .1 .2 .3", "pop .1 .2", "exch pop .1 .3", "pop dup mul .2 .3"):
        pdf = PDF()
        func = pdf.stream("{ " + code + " }", "/FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1]")
        obj = pdf.obj(f"<< /ShadingType 1 /ColorSpace /DeviceRGB /Matrix [92 13 -11 78 14.25 6] /Function {func} >>")
        pdf.page("/S sh", f"/Shading << /S {obj} >>", box="0 0 120 100")
        yield pdf.finish(), 190
    for coords in ("-200 50 600 93", "92 41 0 92 41 178", "20 90 22 172 43 210", "53 48 20 13 141 197"):
        for mode in ("stitch", "sampled", "power"):
            pdf = PDF()
            kind = 2 if len(coords.split()) == 4 else 3
            obj = pdf.obj(f"<< /ShadingType {kind} /ColorSpace /DeviceRGB /Coords [{coords}] "
                          f"/Extend [false true] /Function {function(pdf, mode)} >>")
            pdf.page("1 0.3 0.15 1 8 -7 cm /S sh", f"/Shading << /S {obj} >>", box="0 0 225 140")
            yield pdf.finish(), 500


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--node", default="node")
    args = parser.parse_args()
    pages = list(cases()) + list(paint_cases())
    inputs = [[b64encode(doc).decode("ascii"), w] for doc, w in pages]
    wasm = json.loads(subprocess.check_output(
        [args.node, "--input-type=module", "-e", WASM, str(ROOT / "wasm/pdf.mjs")],
        input=json.dumps(inputs).encode(), timeout=90))
    native = []
    library = args.library.resolve(strict=True)
    # Reader uses the benchmark font directory. No page here uses any text.
    os.chdir(args.work / "node")
    reader = Reader(library)
    try:
        for data, width in pages:
            reader.open(data)
            try:
                native.append(sha256(reader.render(0, width, None)[2]).hexdigest())
            finally:
                reader.close()
    finally:
        reader.destroy()
    mismatch = [i for i, (a, b) in enumerate(zip(native, wasm, strict=True)) if a != b]
    if mismatch:
        raise ValueError(f"Native and WASM differ on cases {mismatch}")
    if sha256("".join(native[:68]).encode()).hexdigest() != REFERENCE:
        raise ValueError("Raster changed since affac94be")
    if sha256("".join(native[68:]).encode()).hexdigest() != PAINT_REFERENCE:
        raise ValueError("Pattern or shading raster changed since 9749f189a")
    print(f"68 gradients and {len(native)-68} paint cases match the original rasters in both engines")


if __name__ == "__main__":
    main()
