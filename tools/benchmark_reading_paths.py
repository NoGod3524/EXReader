#!/usr/bin/env python3
"""Measure one SDK operation per process. Run each case with the same Release DLL."""
# SPDX-License-Identifier: MIT
import argparse
import ctypes as c
import hashlib
import io
import json
import math
import os
from pathlib import Path
import statistics
import struct
import time
import zipfile

from benchmark_pdf_blend import Error, peak_rss
from run_benchmarks import make_epub


class Region(c.Structure):
    _fields_ = [('start', c.c_size_t), ('end', c.c_size_t),
                ('quad', c.c_double * 8), ('flags', c.c_uint)]


def media_book():
    original, result = io.BytesIO(), io.BytesIO()
    make_epub(original, 1, 64)
    body = b'<audio/><p>Caption</p>' + b'<p>Reading text.</p>' * 3
    with zipfile.ZipFile(original) as source, zipfile.ZipFile(result, 'w') as target:
        for entry in source.infolist():
            data = source.read(entry)
            if entry.filename == 'OPS/c0.xhtml':
                data = (b'<html xmlns="http://www.w3.org/1999/xhtml"><body>'
                        + body * 4096 + b'</body></html>')
            target.writestr(entry, data)
    return result.getvalue()


def run(args):
    library = c.CDLL(str(args.library.resolve()))
    pointer, size = c.c_void_p, c.c_size_t
    out, count, error = pointer(), size(), Error()

    def bind(name, result, *types):
        fn = getattr(library, 'exr_' + name)
        fn.argtypes, fn.restype = types, result
        return fn

    def check(status):
        if status:
            raise RuntimeError(f'{status}: {error.message.decode()}')

    def digest(address, length):
        return hashlib.sha256(c.string_at(address, length)).hexdigest()

    free = bind('free', None, pointer)
    err = c.POINTER(Error)
    result = c.POINTER(pointer)
    release = lambda: None
    if args.case == 'media':
        book = media_book()
        publication = pointer()
        open_book = bind('publication_open_memory', c.c_int, c.c_int, pointer, size, result, err)
        load = bind('publication_load', c.c_int, pointer, size, result, err)
        text = bind('document_text', pointer, pointer, c.POINTER(size))
        media = bind('document_media', pointer, pointer, c.POINTER(size))
        close = bind('publication_free', None, pointer)
        free = bind('document_free', None, pointer)
        check(open_book(4, book, len(book), c.byref(publication), c.byref(error)))
        def sample():
            return load(publication, 0, c.byref(out), c.byref(error))
        def signature():
            if not media(out, c.byref(count)) or count.value != 4096:
                raise ValueError('Incomplete media directory')
            address = text(out, c.byref(count))
            return digest(address, count.value)
        def release():
            close(publication)
    elif args.case == 'selection':
        n = 32768
        regions = (Region * n)()
        for i, region in enumerate(regions):
            region.start, region.end = i, i + 1
        snapshot = pointer()
        create = bind('fixed_text_create', c.c_int, pointer, size, c.POINTER(Region), size,
                      pointer, result, err)
        select = bind('fixed_text_select', c.c_int, pointer, size, size, pointer, result,
                      c.POINTER(size), err)
        close = bind('fixed_text_free', None, pointer)
        check(create(b'x' * n, n, regions, n, None, c.byref(snapshot), c.byref(error)))
        def sample():
            # A batch keeps the clock and FFI overhead small on the original scan.
            for j in range(128):
                at = (j * 7919) % (n - 8)
                check(select(snapshot, at, at + 8, None, c.byref(out), c.byref(count), c.byref(error)))
                if count.value != 8 or Region.from_address(out.value).start != at:
                    raise ValueError('Incorrect selected range')
                if j != 127:
                    free(out)
            return 0
        def signature():
            fields = (Region * count.value).from_address(out.value)
            data = b''.join(struct.pack('<QQ8dI', r.start, r.end, *r.quad, r.flags) for r in fields)
            return hashlib.sha256(data).hexdigest()
        def release():
            close(snapshot)
    else:
        chunk = (b'Chapter 7: (one, two) - end.\r\n' if args.case == 'ascii' else
                 '第七章。देवनागरी العربية e\u0301 👩\u200d🔬\r\n'.encode())
        data = chunk * (1024 * 1024 // len(chunk))
        analyze = bind('text_analyze', c.c_int, pointer, size, result, err)
        def sample():
            return analyze(data, len(data), c.byref(out), c.byref(error))
        def signature():
            return digest(out, len(data) + 1)

    samples, expected = [], None
    try:
        for i in range(args.runs + 1):
            start = time.perf_counter_ns()
            check(sample())
            elapsed = (time.perf_counter_ns() - start) / 1e6
            try:
                actual = signature()
                if i and actual != expected:
                    raise ValueError('Output changed between samples')
                expected = actual
            finally:
                free(out)
            if i:
                samples.append(elapsed)
    finally:
        release()
    return dict(case=args.case, samples_ms=samples, p50_ms=statistics.median(samples),
                p95_ms=sorted(samples)[math.ceil(.95 * len(samples)) - 1],
                peak_rss_bytes=peak_rss(), output_sha256=expected)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('library', type=Path)
    parser.add_argument('case', choices=['ascii', 'mixed', 'media', 'selection'])
    parser.add_argument('--runs', type=int, default=21)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error('--runs must be positive')
    directory = os.add_dll_directory(str(args.library.resolve().parent)) if os.name == 'nt' else None
    try:
        print(json.dumps(run(args)))
    finally:
        if directory:
            directory.close()
