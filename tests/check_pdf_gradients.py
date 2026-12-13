#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check both PDF engines against pre-optimization raster hashes on 68 small gradients."""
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--node", default="node")
    args = parser.parse_args()
    pages = list(cases())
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
    if sha256("".join(native).encode()).hexdigest() != REFERENCE:
        raise ValueError("Raster changed since affac94be")
    print(f"{len(native)} gradients match the original rasters in both engines")


if __name__ == "__main__":
    main()
