# SPDX-License-Identifier: MIT
"""Compare opening, first paint, new pages and returning to recent PDF pages.

Time the public memory API with a new document for each trial. Count returning
to the previous page separately. Verify every frame outside the timed region.
"""

import argparse
from contextlib import ExitStack
import ctypes as c
import hashlib
import json
from pathlib import Path
import platform
from statistics import median
import struct
import sys
from time import perf_counter_ns
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
from compare_layouts import tool_run
from compare_pdf import Bitmap, DEFAULT_FIXTURES, Error, EXR_PDF, NativeFixedSDK


def cases(zoom=False):
    for name in ('real-mixed-120', 'image-heavy-100', 'vector-heavy-100'):
        if zoom:
            for scale in (.5, 1., 1.5):
                yield f'pdf-large/{name}.pdf', scale, [6, 7, 10, 11, 13, 19, 30, 55, 70, 93], [93, 55, 6]
        else:
            yield f'pdf-large/{name}.pdf', 1., [0, 1, 2, 3, 4, 5, 22, 81], [22, 81]
    if zoom:
        return
    for name in ('flat', 'primitives', 'state', 'groups', 'compound', 'ap-groups',
                 'nonisolated', 'ap-nonisolated'):
        yield f'pdf-blend/{name}.pdf', 3., [0], [0]


def shared_stream_pdf(count):
    """Give each page its own dictionary and the same 1 MiB content object."""
    kids = b' '.join(f'{i + 4} 0 R'.encode() for i in range(count))
    stream = b'q .12 .57 .46 rg 3 5 35 45 re f Q\n'.ljust(1 << 20)
    page = (b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] '
            b'/Resources << >> /Contents 3 0 R >>')
    objects = [b'<< /Type /Catalog /Pages 2 0 R >>',
               b'<< /Type /Pages /Kids [' + kids + f'] /Count {count} >>'.encode(),
               f'<< /Length {len(stream)} >>\nstream\n'.encode() + stream + b'\nendstream']
    objects.extend([page] * count)
    data = bytearray(b'%PDF-1.7\n%\xe2\xe3\xcf\xd3\n')
    xref = bytearray(f'xref\n0 {len(objects) + 1}\n0000000000 65535 f \n'.encode())
    for number, obj in enumerate(objects, 1):
        xref.extend(f'{len(data):010d} 00000 n \n'.encode())
        data.extend(f'{number} 0 obj\n'.encode())
        data.extend(obj)
        data.extend(b'\nendobj\n')
    start = len(data)
    data.extend(xref)
    data.extend(f'trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\n'.encode())
    data.extend(f'startxref\n{start}\n%%EOF\n'.encode())
    return bytes(data)


def object_stream_pdf(count):
    """Store all page dictionaries as independent members of one Flate stream."""
    contents = b'q .12 .57 .46 rg 3 5 35 45 re f Q\n'
    data = bytearray(b'%PDF-1.7\n%\xe2\xe3\xcf\xd3\n')
    offsets = []

    def put(body):
        offsets.append(len(data))
        data.extend(f'{len(offsets)} 0 obj\n'.encode() + body + b'\nendobj\n')

    put(b'<< /Type /Catalog /Pages 2 0 R >>')
    kids = b' '.join(f'{i + 6} 0 R'.encode() for i in range(count))
    put(b'<< /Type /Pages /Kids [' + kids + f'] /Count {count} >>'.encode())
    put(f'<< /Length {len(contents)} >>\nstream\n'.encode() + contents + b'endstream')
    header, members = bytearray(), bytearray()
    for i in range(count):
        header.extend(f'{i + 6} {len(members)} '.encode())
        members.extend(f'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {64 + i % 7} 64] '
                       '/Resources << >> /Contents 3 0 R >>\n'.encode())
    encoded = zlib.compress(header + members)
    put(f'<< /Type /ObjStm /Filter /FlateDecode /N {count} /First {len(header)} '
        f'/Length {len(encoded)} >>\nstream\n'.encode() + encoded + b'\nendstream')
    start = len(data)
    rows = [(0, 0, 65535), *((1, offset, 0) for offset in offsets), (1, start, 0)]
    rows.extend((2, 4, i) for i in range(count))
    xref = b''.join(struct.pack('>BIH', *row) for row in rows)
    put(f'<< /Type /XRef /Size {len(rows)} /Root 1 0 R /W [1 4 2] '
        f'/Length {len(xref)} >>\nstream\n'.encode() + xref + b'\nendstream')
    data.extend(f'startxref\n{start}\n%%EOF\n'.encode())
    return bytes(data)

def inputs(zoom, shared, objects=False):
    if objects:
        # A broad Kids array exposes a second quadratic cost if each leaf
        # reopens its parent while searching for an inherited crop box.
        for count in (16, 128, 512, 2048):
            yield f'objects-{count}', object_stream_pdf(count), 1., [0, count // 2, count - 1], [0]
        return
    if shared:
        for count in (16, 128, 512):
            yield f'shared-{count}', shared_stream_pdf(count), 1., [0, count // 2, count - 1], [0]
        return
    for name, scale, pages, returns in cases(zoom):
        key = f'{name} @{scale}' if zoom else name
        yield key, (DEFAULT_FIXTURES / name).read_bytes(), scale, pages, returns


def measure(lib, data, scale, pages, returns):
    doc, err = c.c_void_p(), Error()
    start = perf_counter_ns()
    status = lib.exr_fixed_open_memory(EXR_PDF, data, len(data), None, c.byref(doc), c.byref(err))
    opened = perf_counter_ns()
    if status:
        raise RuntimeError(f'Open failed ({status}) {err.message!r}')
    times, hashes = [], {}
    try:
        for page in pages + returns:
            bitmap = Bitmap()
            before = perf_counter_ns()
            status = lib.exr_fixed_render(doc, page, scale, None, c.byref(bitmap), c.byref(err))
            times.append((perf_counter_ns() - before) / 1e6)
            if status:
                raise RuntimeError(f'Page {page + 1} failed ({status}) {err.message!r}')
            try:
                digest = hashlib.sha256(c.string_at(bitmap.pixels, bitmap.stride * bitmap.height))
                frame = [bitmap.width, bitmap.height, bitmap.channels, bitmap.stride, digest.hexdigest()]
                if frame != hashes.setdefault(page, frame):
                    raise RuntimeError(f'Page {page + 1} changed when revisited')
            finally:
                lib.exr_bitmap_free(c.byref(bitmap))
    finally:
        lib.exr_fixed_free(doc)
    return hashes, (opened - start) / 1e6, times


def compare(libs, data, scale, pages, returns, runs):
    results = [[], []]
    for trial in range(runs + 1):
        for side in (trial % 2, 1 - trial % 2):
            row = measure(libs[side], data, scale, pages, returns)
            if trial:
                results[side].append(row)

    def summary(rows):
        if any(r[0] != rows[0][0] for r in rows):
            raise RuntimeError('Unstable output across runs')
        turns = [ms for _, _, times in rows for ms in times[1:len(pages)]]
        return dict(open_ms=median(row[1] for row in rows),
                    first_ms=median(row[2][0] for row in rows),
                    new_page_ms=median(turns) if turns else None,
                    return_ms=median(ms for _, _, times in rows for ms in times[len(pages):]),
                    by_page_ms=[median(samples) for samples in zip(*(row[2] for row in rows))],
                    frames=rows[0][0])

    left, right = map(summary, results)
    return dict(input_sha256=hashlib.sha256(data).hexdigest(), scale=scale,
                pages=[p + 1 for p in pages], returns=[p + 1 for p in returns],
                reference=left, candidate=right, same_pixels=left['frames'] == right['frames'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--runs', type=int, default=5)
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument('--zoom', action='store_true',
                           help='Exercise nonconsecutive pages at three scales')
    selection.add_argument('--shared-stream', action='store_true',
                           help='Vary the number of page references to one content stream')
    selection.add_argument('--object-stream', action='store_true',
                           help='Resolve page dictionaries in a single compressed object stream')
    args = parser.parse_args()
    tool_run(args.output)
    if args.output.exists() or not 3 <= args.runs <= 51:
        parser.error('Use a new output and 3 to 51 measured runs')
    paths = [args.reference.resolve(), args.candidate.resolve()]
    tests = {}
    with ExitStack() as stack:
        libs = []
        for path in paths:
            sdk = NativeFixedSDK(path)
            stack.callback(sdk.close)
            libs.append(sdk.lib)
        for key, data, scale, pages, returns in inputs(args.zoom, args.shared_stream, args.object_stream):
            row = compare(libs, data, scale, pages, returns, args.runs)
            tests[key] = row
            print(key, 'identical' if row['same_pixels'] else 'different', flush=True)
    report = dict(schema='EXReader.pdf-benchmark.v1', runs=args.runs, platform=platform.platform(),
                  engines=[hashlib.sha256(p.read_bytes()).hexdigest() for p in paths], cases=tests)
    with args.output.open('x', encoding='utf-8') as stream:
        json.dump(report, stream, indent=2, allow_nan=False)
        stream.write('\n')
    return int(any(not case['same_pixels'] for case in tests.values()))


if __name__ == '__main__':
    sys.exit(main())
