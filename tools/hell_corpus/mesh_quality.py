#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare the affine CMYK grid with the previous per-texel profile conversion."""
import argparse
from base64 import b64encode
from hashlib import sha256
import json
import math
from pathlib import Path
import random
import subprocess
from tempfile import TemporaryDirectory

import numpy as np

from pdf_writer import PDF

ROOT = Path(__file__).resolve().parents[2]
BASE = "9749f189a130c89254708e8c65530e81dd9a9c4c"
RENDER = """
import {readFileSync} from "node:fs";
import {pathToFileURL} from "node:url";
const input = JSON.parse(readFileSync(0,"utf8"));
for (const source of process.argv.slice(1)) {
  const entry = pathToFileURL(source);
  const {createPDFEngine} = await import(entry.href);
  const engine = await createPDFEngine({wasmBinary:readFileSync(new URL("exreader.wasm",entry))});
  try {
    for (const [doc,width] of input.cases) {
      engine.open(Buffer.from(doc,"base64"));
      const image=engine.render(0,width);
      process.stdout.write(Buffer.from(image.rgba));
      engine.close();
    }
  } finally { engine.destroy(); }
}
"""


def patches():
    rng = random.Random(123)
    vertices = ((0, 0), (0, 1), (0, 2), (0, 3), (1, 3), (2, 3), (3, 3), (3, 2),
                (3, 1), (3, 0), (2, 0), (1, 0), (1, 1), (1, 2), (2, 2), (2, 1))
    for case in range(40):
        doc = PDF()
        kind = 6 if case & 4 else 7
        body = bytearray([0])
        for x, y in vertices[:12 if kind == 6 else 16]:
            if case & 1:
                x = 3 - x
            if case & 2:
                y = 3 - y
            if case & 8:
                x, y = y, x
            body.extend([x * 85, y * 85])
        if case < 8:
            body.extend(bytes.fromhex("00ffff00 ff000000 ffff0000 00000000"))
        elif case < 24:
            body.extend(rng.choice((0, 255)) for _ in range(16))
        else:
            body.extend(rng.randbytes(16))
        obj = doc.stream(bytes(body), f"/ShadingType {kind} /ColorSpace /DeviceCMYK /BitsPerCoordinate 8 "
                         "/BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 1 0 1 0 1 0 1 0 1 0 1]")
        doc.page("100 0 0 100 0 0 cm /S sh", f"/Shading << /S {obj} >>", box="0 0 100 100")
        yield doc.finish(), (320, 133, 419, 512, 217)[case // 8], kind


def measure():
    before = subprocess.check_output(["git", "show", BASE + ":wasm/exreader.wasm"], cwd=ROOT)
    after = (ROOT / "wasm/exreader.wasm").read_bytes()
    cases = list(patches())
    request = dict(cases=[[b64encode(doc).decode(), width] for doc, width, _ in cases])
    # Emscripten's internal import and export names belong to a specific
    # binary. Run the pinned reference with its matching JavaScript files.
    with TemporaryDirectory() as directory:
        base = Path(directory)
        (base / "exreader.wasm").write_bytes(before)
        for name in ("package.json", "exreader.js", "pdf.mjs", "range.mjs", "layers.mjs",
                     "worker-client.mjs", "worker-pool.mjs"):
            (base / name).write_bytes(subprocess.check_output(["git", "show", BASE + ":wasm/" + name], cwd=ROOT))
        pixels = subprocess.check_output(["node", "--input-type=module", "-e", RENDER,
                                          str(base / "pdf.mjs"), str(ROOT / "wasm/pdf.mjs")],
                                         input=json.dumps(request).encode(), timeout=120)
    sides = [math.ceil(width / 100 * 100) for _, width, _ in cases]
    size = sum(side * side * 4 for side in sides)
    if len(pixels) != 2 * size:
        raise ValueError("Unexpected raster size")
    rgba = np.frombuffer(pixels, dtype=np.uint8).reshape(2, -1, 4)
    rows = []
    offset = 0
    for i, (doc, width, kind) in enumerate(cases):
        side = sides[i]
        a, b = rgba[:, offset:offset+side*side]
        offset += side*side
        delta = np.abs(a.astype(np.int16) - b)
        if delta[:, 3].any() or delta.max() > 2 or delta[:, :3].mean() > .1:
            raise ValueError(f"Patch {i} exceeded the colour or alpha tolerance")
        rows.append(dict(index=i, kind=kind, width=width, rendered=side, document=sha256(doc).hexdigest(),
                         before=sha256(a).hexdigest(), after=sha256(b).hexdigest(),
                         max_rgb=int(delta.max()), changed_pixels=int(np.any(delta, axis=1).sum()),
                         abs_rgb=int(delta.sum()), changed_alpha=0))
    return dict(reference=BASE, old_wasm=sha256(before).hexdigest(), new_wasm=sha256(after).hexdigest(),
                patches=rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    dest = parser.parse_args().out
    report = measure()
    dest.parent.mkdir(exist_ok=True, parents=True)
    dest.write_bytes((json.dumps(report, indent=2) + "\n").encode())
    print(f"{len(report['patches'])} CMYK comparisons passed, max channel difference "
          f"{max(row['max_rgb'] for row in report['patches'])}/255")
