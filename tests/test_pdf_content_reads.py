#!/usr/bin/env python3
"""Exercise independently owned page-content views via the public rendering API."""
# SPDX-License-Identifier: MIT
import ctypes as c
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import sys
import tempfile

from reader_thumbnails.make_fixtures import pdf

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
from benchmark_pdf_blend import Bitmap, Error

EXR_FORMAT = 5


def main(library):
    sdk = c.CDLL(str(library))
    handle = c.c_void_p
    sdk.exr_fixed_open.argtypes = [c.c_char_p, handle, c.POINTER(handle), c.POINTER(Error)]
    sdk.exr_fixed_render.argtypes = [handle, c.c_size_t, c.c_double, handle,
                                     c.POINTER(Bitmap), c.POINTER(Error)]
    sdk.exr_fixed_free.argtypes = [handle]
    sdk.exr_fixed_free.restype = None
    sdk.exr_bitmap_free.argtypes = [c.POINTER(Bitmap)]
    sdk.exr_bitmap_free.restype = None
    paints = [(8, 8, color + b' rg 0 0 8 8 re f') for color in (b'1 0 0', b'0 1 0')]
    rgba = [bytes([255, 0, 0, 255]), bytes([0, 255, 0, 255])]

    def read(path, order):
        doc, error = handle(), Error()
        assert sdk.exr_fixed_open(str(path).encode(), None, c.byref(doc), c.byref(error)) == 0, error.message
        try:
            for page in order:
                bitmap = Bitmap()
                assert sdk.exr_fixed_render(doc, page, 1, None, c.byref(bitmap), c.byref(error)) == 0, error.message
                try:
                    assert (bitmap.width, bitmap.height, bitmap.channels) == (8, 8, 4)
                    for row in range(8):
                        assert c.string_at(bitmap.pixels + row * bitmap.stride, 32) == rgba[page % 2] * 8
                finally:
                    sdk.exr_bitmap_free(c.byref(bitmap))
        finally:
            sdk.exr_fixed_free(doc)

    with tempfile.TemporaryDirectory() as temporary:
        path = Path(temporary) / 'pages.pdf'
        path.write_bytes(pdf(paints * 5000))
        read(path, [9999, 0, 4999, 5000, 9998])
        path.write_bytes(pdf(paints * 5000 + paints[:1]))
        doc, error = handle(), Error()
        assert sdk.exr_fixed_open(str(path).encode(), None, c.byref(doc), c.byref(error)) == EXR_FORMAT
        assert not doc.value
        small = pdf(paints * 16)
        direct = b'/Contents 4 0 R /Resources << >>'
        assert small.count(direct) == 1
        # Use both legal encodings. Keep the xref offsets valid after the edit.
        path.write_bytes(small.replace(direct, b'/Contents [4 0 R]'.ljust(len(direct))))
        with ThreadPoolExecutor(max_workers=4) as workers:
            jobs = [workers.submit(read, path, [(offset + i * 17) % 32 for i in range(64)])
                    for offset in range(4)]
            for job in jobs:
                job.result()


if __name__ == '__main__':
    main(Path(sys.argv[1]).resolve())
