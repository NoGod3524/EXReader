#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""One-document native worker. Keep NumPy and the other engines out of this RSS."""
import ctypes as c
from hashlib import sha256
import json
import os
from pathlib import Path
import sys
from time import perf_counter_ns

from pdf_writer import ROOT

sys.path.insert(0, str(ROOT / "showcase"))
from native import Bitmap, Error, FONT, FontInput, OpenOptions, Page, peak_rss  # noqa: E402


class Reader:
    track_bitmap = False

    def __init__(self, library):
        if os.name == "nt":
            self.directory = os.add_dll_directory(str(library.parent))
        self.lib = lib = c.CDLL(str(library))
        ptr, size, err = c.c_void_p, c.c_size_t, c.POINTER(Error)
        lib.exr_font_create.argtypes = [c.POINTER(FontInput), size, c.POINTER(ptr), err]
        lib.exr_fixed_open_memory.argtypes = [c.c_int, c.c_char_p, size, c.POINTER(OpenOptions), c.POINTER(ptr), err]
        lib.exr_fixed_pages.argtypes = [ptr, c.POINTER(size)]
        lib.exr_fixed_pages.restype = c.POINTER(Page)
        lib.exr_fixed_render.argtypes = [ptr, size, c.c_double, ptr, c.POINTER(Bitmap), err]
        lib.exr_fixed_render_tile.argtypes = [ptr, size, c.c_double, *([c.c_uint32]*4), ptr, c.POINTER(Bitmap), err]
        lib.exr_fixed_load_text.argtypes = [ptr, size, ptr, c.POINTER(ptr), err]
        lib.exr_fixed_text_string.argtypes = [ptr, c.POINTER(size)]
        lib.exr_fixed_text_string.restype = ptr
        lib.exr_bitmap_free.argtypes = [c.POINTER(Bitmap)]
        lib.exr_bitmap_free.restype = None
        for fn in (lib.exr_fixed_free, lib.exr_fixed_text_free, lib.exr_font_free):
            fn.argtypes = [ptr]
            fn.restype = None
        self.error, self.font = Error(), ptr()
        self.err = c.byref(self.error)
        fallback = (Path("build/pdfjs") / FONT).read_bytes()
        face = FontInput(fallback, len(fallback), 0)
        self.check(lib.exr_font_create(c.byref(face), 1, c.byref(self.font), self.err))
        self.options = OpenOptions(size=c.sizeof(OpenOptions), font=self.font)

    def check(self, status):
        if status:
            raise ValueError(self.error.message.decode("utf-8", "replace") or f"EXReader status {status}")

    def open(self, data):
        self.doc, count = c.c_void_p(), c.c_size_t()
        self.check(self.lib.exr_fixed_open_memory(8, data, len(data), c.byref(self.options),
                                                  c.byref(self.doc), self.err))
        self.pages = self.lib.exr_fixed_pages(self.doc, c.byref(count))
        if not self.pages or not count.value:
            raise ValueError("no pages")
        return count.value

    def render(self, index, width, tile):
        return self._render(index, width, tile, False)

    def render_digest(self, index, width):
        """Hash the validated RGBA rows before releasing the native bitmap."""
        return self._render(index, width, None, True)

    def _render(self, index, width, tile, digest_only):
        bitmap = Bitmap()
        try:
            args = (None, c.byref(bitmap), self.err)
            if tile and "scale" in tile:
                scale = tile["scale"]
            else:
                g = self.pages[index].geometry
                axis = 1 if g.rotation % 180 else 0
                scale = width / ((g.bounds[axis+2] - g.bounds[axis]) * g.unit_scale)
            if tile:
                self.check(self.lib.exr_fixed_render_tile(self.doc, index, scale, tile["x"], tile["y"],
                                                          tile["w"], tile["h"], *args))
            else:
                self.check(self.lib.exr_fixed_render(self.doc, index, scale, *args))
            if self.track_bitmap:
                self.bitmap_ns = perf_counter_ns()
            row = bitmap.width * 4
            if (not bitmap.pixels or bitmap.channels != 4 or bitmap.stride < row
                    or not 0 < bitmap.width <= 4097 or not 0 < bitmap.height <= 16384):
                raise ValueError("invalid RGBA")
            if digest_only:
                digest, white = sha256(), True
                # A bytes prefix comparison checks every byte up to the
                # first mismatch without copying a second page-sized image.
                if not hasattr(self, "_white"):
                    self._white = b"\xff" * (1024 * 1024)
                step = max(1, len(self._white) // row) if row == bitmap.stride else 1
                for y in range(0, bitmap.height, step):
                    size = min(step, bitmap.height - y) * row
                    block = (c.c_ubyte * size).from_address(bitmap.pixels + y * bitmap.stride)
                    digest.update(block)
                    white = white and self._white.startswith(block)
                return bitmap.width, bitmap.height, digest.digest(), white
            if row == bitmap.stride:
                rgba = c.string_at(bitmap.pixels, row * bitmap.height)
            else:
                rgba = b"".join(c.string_at(bitmap.pixels + y*bitmap.stride, row) for y in range(bitmap.height))
            return bitmap.width, bitmap.height, rgba
        finally:
            self.lib.exr_bitmap_free(c.byref(bitmap))

    def text(self, index):
        layer, size = c.c_void_p(), c.c_size_t()
        try:
            self.check(self.lib.exr_fixed_load_text(self.doc, index, None, c.byref(layer), self.err))
            address = self.lib.exr_fixed_text_string(layer, c.byref(size))
            if not address and size.value:
                raise ValueError("invalid UTF-8 range")
            return c.string_at(address, size.value).decode("utf-8") if size.value else ""
        finally:
            self.lib.exr_fixed_text_free(layer)

    def close(self):
        self.lib.exr_fixed_free(self.doc)

    def destroy(self):
        self.lib.exr_font_free(self.font)
        if os.name == "nt":
            self.directory.close()


def measure(job, reader=Reader):
    data, output = Path(job["file"]).read_bytes(), Path(job["output"])
    if sha256(data).hexdigest() != job["sha256"]:
        raise RuntimeError("stale PDF input")
    init = perf_counter_ns()
    engine = reader(Path(job["library"]))
    init_ms = (perf_counter_ns() - init) / 1e6
    indices = job["indices"] if "indices" in job else range(job["pages"])
    targets = [(i, job.get("region")) for i in indices]
    if job["tile"]:
        targets.append((0, job["tile"]))
    result = dict(pages=0, surfaces=[], text=[], timings=[], errors=[])
    if job.get("profile"):
        result.update(init_ms=init_ms, trials=[])
    errors = result["errors"]
    try:
        for trial in range(job["rounds"]+1):
            try:
                start = perf_counter_ns()
                try:
                    count = engine.open(data)
                except ValueError as exc:
                    errors.append(f"open / {exc}")
                    break
                opened = perf_counter_ns() - start
                if not trial:
                    result["pages"] = count
                if job["pages"] is not None and count != job["pages"]:
                    errors.append(f"page count / {count} vs {job['pages']}")
                elapsed, first = 0, None
                for slot, (index, tile) in enumerate(targets):
                    if index >= count:
                        continue
                    try:
                        before = perf_counter_ns()
                        width, height, rgba = engine.render(index, job["width"], tile)
                        elapsed += perf_counter_ns() - before
                        if slot == 0:
                            first = (opened + elapsed) / 1e6
                    except ValueError as exc:
                        stage = f"tile p{index+1}" if job.get("region") else "tile" if tile else f"render p{index+1}"
                        errors.append(f"{stage} / {exc}")
                        continue
                    digest = sha256(rgba).hexdigest()
                    if not trial:
                        (output / f"{slot}.rgba").write_bytes(rgba)
                        result["surfaces"].append(dict(slot=slot, width=width, height=height, hash=digest))
                    elif digest != result["surfaces"][slot]["hash"]:
                        errors.append(f"repeat / different pixels at target {slot}")
                    del rgba
                if job.get("profile"):
                    result["trials"].append([opened/1e6, first, elapsed/1e6])
                if not trial:
                    result["peak_mib"] = peak_rss() / (1024*1024)
                    for i in indices:
                        if i >= count:
                            result["text"].append(None)
                            continue
                        try:
                            result["text"].append(engine.text(i))
                        except ValueError as exc:
                            errors.append(f"text p{i+1} / {exc}")
                            result["text"].append(None)
                else:
                    result["timings"].append([opened/1e6, elapsed/1e6])
            finally:
                engine.close()
            if any(not s.startswith("text ") for s in errors):
                break
    finally:
        engine.destroy()
    (output / "result.json").write_text(json.dumps(result), encoding="utf-8")


if __name__ == "__main__":
    measure(json.loads(Path(sys.argv[1]).read_text(encoding="utf-8")))
