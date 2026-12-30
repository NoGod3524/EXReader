# SPDX-License-Identifier: MIT
"""Alternate two SDKs over identical in-memory books, outside the I/O path.

Report a ratio only for stable, identical page boundaries and record counts.
Use compare_layouts.py for detailed glyph, line and box comparisons.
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
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from compare_layouts import ARRAYS, EPUB, Engine, N, P, ROOT, book, tool_run


def workloads():
    """The same archived bytes go to both engines, outside the timed region."""
    def epub(body):
        return book('<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Read</title>'
                    '<style>p{margin:0}</style></head><body>' + body + '</body></html>')

    for key, text in (
        ('latin', 'Hello World! A quick brown fox jumps over a lazy dog. Font office 2026. ' * 5),
        ('cjk', '夜来风雨声，花落知多少？ 这是排版引擎测试。测试中加入数字1234和英文。' * 8),
        ('bidi', 'Dear <b>Reader</b> שלום עולם أهلاً وسهلاً! Hello, سلام 123. ' * 6),
        ('ruby', '彼女の<ruby>日本語<rt>にほんご</rt></ruby>の発音、<b>とても</b>いいね。' * 5),
        ('marks', 'áx́ạ́ȏ t́é ạ́ offíce f́fi į́ é̂ ' * 6),
    ):
        data = epub(f'<p>{text}</p>' * 36)
        yield key, data, None
        if key in ('latin', 'cjk'):
            yield key + '-first', data, 1
    table = ('<table><tr><td>reader</td><td>Reading in a table</td><td>12</td></tr>'
             '<tr><td colspan="2">Second row</td><td>W</td></tr></table>')
    floating = ('<p>Before <span style="float:left; width:75px;">Left or right</span>'
                ' the end of a paragraph of text spanning the next line.</p>')
    for key, content in (
        ('table', table * 45), ('float', floating * 45),
        ('word', '<p>' + 'abcdefghij' * 640 + '</p>'),
        ('paragraph', '<p>' + 'The river was very clear and the day was warm. ' * 550 + '</p>'),
        ('unique', ''.join(f'<p>Page {i}: Today, we begin to read chapter {i*37}. '
                           f'Section {i+1}.</p>' for i in range(200))),
    ):
        yield key, epub(content), None
    yield 'large-cell', (ROOT / 'tests/fixtures/table-fragments-large-fixed.epub').read_bytes(), 4


def page_config(sdk):
    cfg = sdk.exr_layout_config_defaults()
    cfg.width, cfg.height, cfg.margin = 480, 700, 16
    cfg.font_size, cfg.line_height, cfg.paragraph_spacing = 17, 1.45, 4
    return cfg


class ChapterStats(c.Structure):
    _fields_ = [(field, N) for field in (
        'book', 'index', 'workspace', 'peak', 'nodes', 'projection',
        'cache', 'checkpoints', 'snapshot', 'loaded', 'evicted')]


def chapter_workloads():
    sentence = 'The river was clear and the wind was mild. '
    for size in (64, 128, 256):
        n = 1024 * size
        text = (sentence * (n // len(sentence) + 1))[:n]
        data = book('<html xmlns="http://www.w3.org/1999/xhtml"><head><title>sample</title>'
                    '<style>p{margin:0}</style></head><body><p>' + text + '</p></body></html>')
        yield f'chapter-{size}KiB', data, None


def chapter_once(engine, data):
    """Measure from chapter pager construction through the last page."""
    sdk = engine.sdk
    sdk.exr_publication_free.argtypes = [P]
    sdk.exr_publication_free.restype = None
    sdk.exr_pager_chapter_statistics.argtypes = [P]
    sdk.exr_pager_chapter_statistics.restype = ChapterStats
    signature = hashlib.sha256()
    pages = 0
    pub, pager = P(), P()
    cfg = page_config(sdk)

    def check(code):
        if code:
            raise RuntimeError(f'Chapter error {code}: {engine.message()}')

    check(engine.call('publication_open_memory', EPUB, data, N(len(data)), pub))
    try:
        start = time.perf_counter_ns()
        check(engine.call('publication_pager_create', pub, N(0), engine.font, c.byref(cfg), P(), pager))
        while True:
            layout = P()
            check(engine.call('pager_next', pager, layout))
            if not layout:
                break
            try:
                n = N()
                ptr = sdk.exr_layout_pages(layout, c.byref(n))
                if not ptr or n.value != 1 or pages >= 2000:
                    raise RuntimeError('Invalid chapter pager result')
                signature.update(c.string_at(ptr, struct.calcsize('=' + ARRAYS['pages'][0])))
                pages += 1
            finally:
                sdk.exr_layout_free(layout)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        stats = sdk.exr_pager_chapter_statistics(pager)
        if not pages or not stats.projection or stats.snapshot:
            raise RuntimeError('Empty chapter or unexpected full snapshot')
        records = dict(pages=pages, page_records=signature.hexdigest(), projection_bytes=stats.projection)
        return records, elapsed, stats.peak
    finally:
        if pager:
            sdk.exr_pager_free(pager)
        sdk.exr_publication_free(pub)


def read_once(engine, data, requested):
    sdk = engine.sdk
    cfg = page_config(sdk)
    doc, pager = P(), P()
    signature = hashlib.sha256()
    counts = dict.fromkeys(ARRAYS, 0)

    def check(code):
        if code:
            raise RuntimeError(f"SDK error {code}: {engine.message()}")

    def count(layout):
        try:
            for name, (fmt, _) in ARRAYS.items():
                n = N()
                at = getattr(sdk, 'exr_layout_' + name)(layout, c.byref(n))
                counts[name] += n.value
                if name == 'pages' and n.value:
                    signature.update(c.string_at(at, n.value * struct.calcsize('=' + fmt)))
        finally:
            sdk.exr_layout_free(layout)

    start = time.perf_counter_ns()
    check(engine.call('document_open_memory', EPUB, data, N(len(data)), doc))
    opened = time.perf_counter_ns()
    try:
        if requested is None:
            result = P()
            check(engine.call('layout_create_ex', doc, engine.font, c.byref(cfg), result))
            count(result)
        else:
            check(engine.call('pager_create', doc, engine.font, c.byref(cfg), pager))
            for _ in range(requested):
                result = P()
                check(engine.call('pager_next', pager, result))
                if not result:
                    raise RuntimeError('Unexpected end of document')
                count(result)
    finally:
        if pager:
            sdk.exr_pager_free(pager)
        sdk.exr_document_free(doc)
    done = time.perf_counter_ns()
    if not counts['pages'] or not counts['glyphs']:
        raise RuntimeError('Empty layout')
    return dict(**counts, page_records=signature.hexdigest()), (opened-start)/1e6, (done-opened)/1e6


def compare(engines, data, requested, runs, chapters=False):
    samples = [[], []]
    for turn in range(runs + 1):
        for side in (turn % 2, 1 - turn % 2):
            result = (chapter_once(engines[side], data) if chapters else
                      read_once(engines[side], data, requested))
            if turn:
                samples[side].append(result)

    def summarize(rows):
        if any(row[0] != rows[0][0] for row in rows):
            raise RuntimeError("Page records changed between runs")
        if chapters:
            return dict(records=rows[0][0], total_ms=median(row[1] for row in rows),
                        peak_workspace_bytes=max(row[2] for row in rows))
        return dict(records=rows[0][0], open_ms=median(row[1] for row in rows),
                    layout_ms=median(row[2] for row in rows),
                    total_ms=median(row[1]+row[2] for row in rows))

    left, right = map(summarize, samples)
    match = left['records'] == right['records']
    return dict(reference=left, candidate=right, same_pagination=match,
                total_ratio=right['total_ms']/left['total_ms'] if match else None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--font', action='append', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--runs', type=int, default=7)
    parser.add_argument('--chapter-windows', action='store_true',
                        help='Time bounded chapter paging and report peak parse workspace')
    args = parser.parse_args()
    tool_run(args.output)
    if c.sizeof(P) != 8 or args.output.exists() or not 3 <= args.runs <= 51:
        parser.error("Use 64-bit Python, a new output and 3 to 51 measured runs")
    fonts = [(path.read_bytes(), 0) for path in args.font]
    paths = [args.reference.resolve(), args.candidate.resolve()]
    cases = {}
    with ExitStack() as stack:
        engines = []
        for path in paths:
            engine = Engine(path, fonts)
            stack.callback(engine.sdk.exr_font_free, engine.font)
            engines.append(engine)
        tests = chapter_workloads() if args.chapter_windows else workloads()
        for key, data, requested in tests:
            row = compare(engines, data, requested, args.runs, args.chapter_windows)
            cases[key] = row
            ratio = row['total_ratio']
            summary = f"{ratio:.3f}x" if ratio is not None else 'page records differ'
            print(f"{key}: {summary}", flush=True)
    report = dict(schema='EXReader.reflow-benchmark.v1', runs=args.runs, platform=platform.platform(),
                  chapter_windows=args.chapter_windows, cases=cases,
                  engines=[hashlib.sha256(p.read_bytes()).hexdigest() for p in paths],
                  fonts=[hashlib.sha256(data).hexdigest() for data, _ in fonts])
    with args.output.open('x', encoding='utf-8') as stream:
        json.dump(report, stream, indent=2, allow_nan=False)
        stream.write('\n')
    return int(any(not case['same_pagination'] for case in cases.values()))


if __name__ == '__main__':
    sys.exit(main())
