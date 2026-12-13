"""One isolated SDK call per request. Input PDF on stdin, result or RGBA on stdout."""
import ctypes as c
import json
import math
import os
from pathlib import Path
import struct
import sys
from time import perf_counter
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
from benchmark_pdf_blend import Bitmap, Error, peak_rss
from benchmark_pdf_rect import Page

WIDTH = 640
MAX_PAGES = 10000
FONT = "standard_fonts/LiberationSans-Regular.ttf"
STANDARD_FONTS = (
    FONT,
    *(f"standard_fonts/LiberationSans-{s}.ttf" for s in ("Bold", "Italic", "BoldItalic")),
    *(f"standard_fonts/Foxit{f}{s}.pfb" for f in ("Serif", "Fixed") for s in ("", "Bold", "Italic", "BoldItalic")),
    "standard_fonts/FoxitSymbol.pfb", "standard_fonts/FoxitDingbats.pfb",
)


class FontInput(c.Structure):
    _fields_ = [("data", c.c_char_p), ("size", c.c_size_t), ("index", c.c_uint)]


class OpenOptions(c.Structure):
    _fields_ = [("size", c.c_size_t), ("font", c.c_void_p), ("control", c.c_void_p * 3),
                ("password", c.c_void_p), ("password_size", c.c_size_t), ("security", c.c_void_p)]


def run(library, data, selected):
    directory = os.add_dll_directory(str(library.parent)) if os.name == "nt" else None
    lib = c.CDLL(str(library))
    ptr, size, err = c.c_void_p, c.c_size_t, c.POINTER(Error)
    lib.exr_font_create.argtypes = [c.POINTER(FontInput), size, c.POINTER(ptr), err]
    lib.exr_fixed_open_memory.argtypes = [c.c_int, c.c_char_p, size, c.POINTER(OpenOptions), c.POINTER(ptr), err]
    lib.exr_fixed_pages.argtypes = [ptr, c.POINTER(size)]
    lib.exr_fixed_pages.restype = c.POINTER(Page)
    lib.exr_fixed_render.argtypes = [ptr, size, c.c_double, ptr, c.POINTER(Bitmap), err]
    lib.exr_fixed_free.argtypes = lib.exr_font_free.argtypes = [ptr]
    lib.exr_bitmap_free.argtypes = [c.POINTER(Bitmap)]
    lib.exr_fixed_free.restype = lib.exr_font_free.restype = lib.exr_bitmap_free.restype = None
    lib.exr_version.restype = c.c_char_p
    error, doc, font = Error(), ptr(), ptr()

    def check(status):
        if status:
            raise ValueError(error.message.decode("utf-8", "replace") or f"EXReader status {status}")

    try:
        with ZipFile(HERE / "pdfjs.zip") as runtime:
            blobs = [runtime.read(name) for name in STANDARD_FONTS]
        faces = (FontInput * len(blobs))(*(FontInput(b, len(b), 0) for b in blobs))
        check(lib.exr_font_create(faces, len(faces), c.byref(font), c.byref(error)))
        opts = OpenOptions(size=c.sizeof(OpenOptions), font=font)
        before = perf_counter()
        check(lib.exr_fixed_open_memory(8, data, len(data), c.byref(opts), c.byref(doc), c.byref(error)))  # EXR_PDF
        count = size()
        pages = lib.exr_fixed_pages(doc, c.byref(count))
        open_ms = (perf_counter() - before) * 1000
        if not pages or not 0 < count.value <= MAX_PAGES:
            raise ValueError(f"Workbench accepts 1 to {MAX_PAGES} pages")
        if selected is not None and not 0 <= selected < count.value:
            raise ValueError("Page outside document")
        times, dimensions = [], []
        for index in range(count.value) if selected is None else [selected]:
            before = perf_counter()
            g = pages[index].geometry
            w, h = g.bounds[2] - g.bounds[0], g.bounds[3] - g.bounds[1]
            if g.rotation % 180:
                w, h = h, w
            if w <= 0 or h <= 0 or math.ceil(WIDTH * h / w) > 16384:
                raise ValueError(f"Page {index + 1} exceeds the workbench pixel budget")
            bitmap = Bitmap()
            try:
                check(lib.exr_fixed_render(doc, index, WIDTH / (w * g.unit_scale), None, c.byref(bitmap), c.byref(error)))
                times.append((perf_counter() - before) * 1000)
                if not bitmap.pixels or bitmap.channels != 4 or bitmap.stride < bitmap.width * 4:
                    raise ValueError(f"Invalid RGBA buffer at page {index + 1}")
                dimensions.append([bitmap.width, bitmap.height])
                if selected is not None:
                    row = bitmap.width * 4
                    pixels = (c.string_at(bitmap.pixels, row * bitmap.height) if row == bitmap.stride else
                              b"".join(c.string_at(bitmap.pixels + y * bitmap.stride, row) for y in range(bitmap.height)))
                    return struct.pack("<II", bitmap.width, bitmap.height) + pixels
            finally:
                lib.exr_bitmap_free(c.byref(bitmap))
        return json.dumps(dict(pages=count.value, open_ms=open_ms, first_ms=times[0], deck_ms=sum(times),
                               page_ms=times, dimensions=dimensions, peak_bytes=peak_rss(),
                               memory_scope="Python + native DLL, process high-water RSS",
                               version=lib.exr_version().decode())).encode()
    finally:
        lib.exr_fixed_free(doc)
        lib.exr_font_free(font)
        if directory:
            directory.close()


if __name__ == "__main__":
    try:
        sys.stdout.buffer.write(run(Path(sys.argv[1]).resolve(), sys.stdin.buffer.read(),
                                    int(sys.argv[2]) if len(sys.argv) == 3 else None))
    except (ValueError, OSError) as exc:
        sys.exit(str(exc))
