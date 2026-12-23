# SPDX-License-Identifier: MIT
"""Optional native references in separate processes. Never link into the SDK."""
import json
from pathlib import Path
import sys
from time import perf_counter_ns
from run_native import measure


class Reference:
    track_bitmap = False

    def __init__(self, _):
        self.doc = None
        if self.pdfium:
            import pypdfium2 as api
        else:
            import pymupdf as api
        self.api = api

    def open(self, data):
        self.doc = (self.api.PdfDocument(data) if self.pdfium else
                    self.api.open(stream=data, filetype="pdf"))
        return len(self.doc)

    def render(self, index, width, tile):
        if tile:
            raise ValueError("tile comparison not supported")
        page = self.doc[index]
        try:
            scale = width / (page.get_width() if self.pdfium else page.rect.width)
            if self.pdfium:
                bitmap = page.render(scale=scale, rev_byteorder=True, prefer_bgrx=True)
                try:
                    if self.track_bitmap:
                        self.bitmap_ns = perf_counter_ns()
                    return bitmap.width, bitmap.height, bitmap.to_pil().convert("RGBA").tobytes()
                finally:
                    bitmap.close()
            pix = page.get_pixmap(matrix=self.api.Matrix(scale, scale), alpha=False)
            if self.track_bitmap:
                self.bitmap_ns = perf_counter_ns()
            from PIL import Image
            rgb = Image.frombytes("RGB", (pix.width, pix.height), pix.samples)
            return pix.width, pix.height, rgb.convert("RGBA").tobytes()
        finally:
            if self.pdfium:
                page.close()

    def text(self, index):
        page = self.doc[index]
        if not self.pdfium:
            return page.get_text()
        try:
            text = page.get_textpage()
            try:
                return text.get_text_bounded()
            finally:
                text.close()
        finally:
            page.close()

    def close(self):
        if self.doc is not None:
            self.doc.close()
            self.doc = None

    def destroy(self):
        self.close()


if __name__ == "__main__":
    job = json.loads(Path(sys.argv[1]).read_text(encoding="utf8"))
    Reference.pdfium = job["engine"] == "pdfium"
    measure(job, Reference)
