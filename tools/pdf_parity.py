"""Reproducible first-page comparisons. Run from repository root, see docs/reports/PDFJS_PARITY_REPORT.md."""
import argparse
import ctypes as c
from hashlib import sha256
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
from time import perf_counter
import unicodedata
from zipfile import ZipFile

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / d) for d in ("tests", "showcase")]
from pdf_parity_corpus import build
from native import Bitmap, Error, FontInput, OpenOptions, Page, FONT

OUT = ROOT / "build/parity"


class Native:
    def __init__(self, path):
        if os.name == "nt":
            self.directory = os.add_dll_directory(str(path.parent))
        self.lib = lib = c.CDLL(str(path))
        ptr, size, err = c.c_void_p, c.c_size_t, c.POINTER(Error)
        lib.exr_font_create.argtypes = [c.POINTER(FontInput), size, c.POINTER(ptr), err]
        lib.exr_fixed_open_memory.argtypes = [c.c_int, c.c_char_p, size, c.POINTER(OpenOptions), c.POINTER(ptr), err]
        lib.exr_fixed_pages.argtypes = [ptr, c.POINTER(size)]
        lib.exr_fixed_pages.restype = c.POINTER(Page)
        lib.exr_fixed_render.argtypes = [ptr, size, c.c_double, ptr, c.POINTER(Bitmap), err]
        lib.exr_fixed_load_text.argtypes = [ptr, size, ptr, c.POINTER(ptr), err]
        lib.exr_fixed_text_string.argtypes = [ptr, c.POINTER(size)]
        lib.exr_fixed_text_string.restype = ptr
        lib.exr_bitmap_free.argtypes = [c.POINTER(Bitmap)]
        for fn in (lib.exr_fixed_free, lib.exr_fixed_text_free, lib.exr_font_free):
            fn.argtypes = [ptr]
            fn.restype = None
        self.font, self.error = ptr(), Error()
        with ZipFile(ROOT / "showcase/pdfjs.zip") as z:
            buf = z.read(FONT)
        self.check(lib.exr_font_create(c.byref(FontInput(buf, len(buf), 0)), 1, c.byref(self.font), c.byref(self.error)))

    def check(self, status):
        if status:
            raise ValueError(self.error.message.decode("utf8", "replace") or str(status))

    def read(self, data, width, name):
        lib, err = self.lib, c.byref(self.error)
        doc, text, size, bitmap = c.c_void_p(), c.c_void_p(), c.c_size_t(), Bitmap()
        opts = OpenOptions(size=c.sizeof(OpenOptions), font=self.font)
        try:
            self.check(lib.exr_fixed_open_memory(8, data, len(data), c.byref(opts), c.byref(doc), err))
            g = lib.exr_fixed_pages(doc, c.byref(size))[0].geometry
            axis = 1 if g.rotation % 180 else 0
            scale = width / ((g.bounds[axis+2] - g.bounds[axis]) * g.unit_scale)
            start = perf_counter()
            self.check(lib.exr_fixed_render(doc, 0, scale, None, c.byref(bitmap), err))
            ms = (perf_counter()-start)*1000
            pixels = c.string_at(bitmap.pixels, bitmap.height * bitmap.stride)
            (OUT / (name+".native")).write_bytes(b"".join(pixels[i:i+4*bitmap.width]
                for i in range(0, len(pixels), bitmap.stride)))
            self.check(lib.exr_fixed_load_text(doc, 0, None, c.byref(text), err))
            ptr = lib.exr_fixed_text_string(text, c.byref(size))
            value = c.string_at(ptr, size.value).decode("utf8")
            clean = " ".join(unicodedata.normalize("NFC", value).split())
            return dict(width=bitmap.width, height=bitmap.height, ms=ms,
                        text=sha256(clean.encode()).hexdigest(), chars=len(clean))
        finally:
            lib.exr_fixed_text_free(text)
            lib.exr_bitmap_free(c.byref(bitmap))
            lib.exr_fixed_free(doc)


def compare(name, engine, page):
    result, ref = page[engine], page["pdfjs"]
    if "error" in result or "error" in ref:
        return
    result["text_equal"] = result["text"] == ref["text"]
    if any(result[k] != ref[k] for k in ("width", "height")):
        result["geometry_mismatch"] = True
        return
    def pixels(suffix):
        return np.fromfile(OUT/(name+"."+suffix), np.uint8).reshape(ref["height"],ref["width"],4)[:,:,:3]
    a, b = pixels(engine), pixels("pdfjs")
    result["unequal"] = int(np.any(a != b, axis=2).sum())
    result["pixels"] = a.shape[0]*a.shape[1]
    result["mae"] = float(np.abs(a.astype(float)-b).mean())
    # Non-overlapping 8x8 luminance windows. Replicate the last row/column at boundaries.
    def windows(p):
        y = p @ np.array([.299, .587, .114])
        y = np.pad(y, ((0, -y.shape[0] % 8),(0, -y.shape[1] % 8)), mode="edge")
        return y.reshape(y.shape[0]//8,8,-1,8).transpose(0,2,1,3).reshape(-1,64)
    x,y = windows(a),windows(b)
    u,v = x.mean(1),y.mean(1)
    cov = ((x-u[:,None])*(y-v[:,None])).mean(1)
    c1,c2 = 2.55**2,7.65**2
    result["ssim"] = float((((2*u*v+c1)*(2*cov+c2))/((u*u+v*v+c1)*(x.var(1)+y.var(1)+c2))).mean())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("--output", default="results.json")
    parser.add_argument("--reuse-reference", action="store_true")
    parser.add_argument("--strict", action="store_true", help="fail on any pixel, text, geometry or load difference")
    args = parser.parse_args()
    os.chdir(ROOT)
    folder = OUT/"cases"
    inputs = {name: str((folder/(name+".pdf")).relative_to(ROOT)) for name in build(folder)}
    inputs.update({p.stem: str(p.relative_to(ROOT)) for p in sorted((ROOT/"showcase/samples").glob("*.pdf"))})
    for f in ("ccitt-g4", "ccitt-g3", "shading-axial", "group-k-true", "cmyk-fill"):
        inputs[f] = "tests/fixtures/pdf-color/"+f+".pdf"
    (OUT/"inputs.json").write_text(json.dumps(inputs))
    if not args.reuse_reference:
        with ZipFile("showcase/pdfjs.zip") as z:
            z.extractall("build/pdfjs")
        subprocess.run(["node","tools/pdf_parity.mjs"],check=True)
    report = json.loads((OUT/"reference.json").read_text())
    lib = Native(args.library.resolve())
    report["native_sha256"] = sha256(args.library.read_bytes()).hexdigest()
    try:
        for name,path in inputs.items():
            data = Path(path).read_bytes()
            page = report["pages"][name]
            if sha256(data).hexdigest() != page["sha256"]:
                raise ValueError(f"stale reference for {name}")
            try:
                page["native"] = lib.read(data, report["width"],name)
            except ValueError as exc:
                page["native"] = {"error": str(exc)}
            for engine in ("native","wasm"):
                compare(name,engine,page)
    finally:
        lib.lib.exr_font_free(lib.font)
    (OUT/args.output).write_text(json.dumps(report,indent=2,allow_nan=False)+"\n")
    failed = False
    for engine in ("native","wasm"):
        items = [p[engine] for p in report["pages"].values()]
        matched = [r for r in items if "ssim" in r]
        if not matched:
            raise RuntimeError("No comparable images")
        print(engine, len(matched), "/", len(items), "comparable",
              sum(r["unequal"] for r in matched), "/", sum(r["pixels"] for r in matched), "unequal",
              "mean SSIM", statistics.mean(r["ssim"] for r in matched),
              "text matches",sum(r["text_equal"] for r in matched))
        failed |= len(matched)!=len(items) or any(r["unequal"] or not r["text_equal"] for r in matched)
    if args.strict and failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
