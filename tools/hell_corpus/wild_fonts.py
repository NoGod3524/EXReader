#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare one and twelve host-provided Latin fallback faces on the same pages."""
import argparse
import ctypes as c
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import numpy as np
from metrics import visual
from pdf_writer import ROOT
from run_benchmark import node_command, run_worker
from run_native import Reader, FontInput
from wild_fetch import write_json

WASM = """
import {readFileSync,writeFileSync} from "node:fs";
import {pathToFileURL} from "node:url";
const {createPDFEngine}=await import(pathToFileURL(process.argv[1]).href);
const job=JSON.parse(readFileSync(process.argv[2],"utf8"));
const pdf=await createPDFEngine({fallback:job.fonts.map(f=>readFileSync(f))});
for(const page of job.pages) {
  pdf.open(readFileSync(page.file));
  const image=pdf.render(0,page.width);
  writeFileSync(page.capture,image.rgba);
}
pdf.destroy();
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--library", type=Path, required=True)
    parser.add_argument("--work", type=Path, default=ROOT / "build/wild")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.work, args.library, args.out = args.work.resolve(), args.library.resolve(), args.out.resolve()
    args.rounds, args.timeout = 0, 90
    runtime = args.work / "node"
    node = node_command(runtime, None)
    rows = [r for r in json.loads(Path(__file__).with_name("baseline.json").read_bytes())["documents"]
            if "/base14-" in r["id"] and not r["id"].endswith(("-symbol", "-zapfdingbats"))]
    files = [runtime / "build/pdfjs/standard_fonts" / name for name in
             (["LiberationSans-" + s + ".ttf" for s in ("Regular", "Bold", "Italic", "BoldItalic")] +
              ["Foxit" + family + s + ".pfb" for family in ("Serif", "Fixed")
               for s in ("", "Bold", "Italic", "BoldItalic")])]
    os.chdir(runtime)
    engine = Reader(args.library)
    blobs = [path.read_bytes() for path in files]
    inputs = (FontInput*len(blobs))(*(FontInput(b, len(b), 0) for b in blobs))
    family = c.c_void_p()
    engine.check(engine.lib.exr_font_create(inputs, len(blobs), c.byref(family), engine.err))
    evidence = dict(fonts={p.name: sha256(b).hexdigest() for p, b in zip(files, blobs)},
                    native_sha256=sha256(args.library.read_bytes()).hexdigest(),
                    wasm_sha256=sha256((ROOT / "wasm/exreader.wasm").read_bytes()).hexdigest(), documents=[])
    with TemporaryDirectory(dir=args.work) as tmp:
        folder = Path(tmp)
        pages = [dict(file=str(args.work / "corpus" / row["path"]), capture=str(folder / f"{i}.bin"),
                      width=row["width"]) for i, row in enumerate(rows)]
        write_json(folder / "job.json", dict(fonts=list(map(str, files)), pages=pages))
        subprocess.run([*node, "--input-type=module", "-e", WASM, str(ROOT / "wasm/pdf.mjs"),
                        str(folder / "job.json")], check=True, timeout=90)
        for i, (row, page) in enumerate(zip(rows, pages, strict=True)):
            pdf = Path(page["file"]).read_bytes()
            assert sha256(pdf).hexdigest() == row["sha256"]
            output = folder / str(i)
            ref = run_worker(args, node, row, "pdfjs", output)[0]
            assert ref["rendered"] and ref["rgba_sha256"] == row["pdfjs"]["rgba_sha256"]
            entry = dict(id=row["id"], sha256=row["sha256"], pdfjs=ref["rgba_sha256"])
            for key, font in [("single", engine.font), ("family", family)]:
                engine.options.font = font
                engine.open(pdf)
                width, height, pixels = engine.render(0, row["width"], None)
                engine.close()
                if key == "family" and Path(page["capture"]).read_bytes() != pixels:
                    raise ValueError(f"Native / WASM mismatch in {row['id']}")
                shape = (height, width, 4)
                m = visual(np.frombuffer(pixels, np.uint8).reshape(shape),
                           np.fromfile(output / "0.rgba", np.uint8).reshape(shape))
                entry[key] = dict(ssim=m["ssim"], mae=m["mae"], rgba_sha256=sha256(pixels).hexdigest())
            evidence["documents"].append(entry)
            print(row["id"], *(round(entry[k]["ssim"], 5) for k in ("single", "family")), flush=True)
    engine.lib.exr_font_free(family)
    engine.destroy()
    write_json(args.out, evidence)


if __name__ == "__main__":
    main()
