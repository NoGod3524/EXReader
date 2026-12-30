# SPDX-License-Identifier: MIT
"""Compare first and repeated RGBA text rendering on two trusted 64-bit SDKs.

Each measured run creates a fresh font set and lays out the first page once.
Only the render calls are timed. Report speed ratios only for identical pixels.
"""

import argparse
from contextlib import ExitStack
import ctypes as c
import hashlib
import json
from pathlib import Path
import platform
import random
from statistics import median
import sys
import time
from xml.sax.saxutils import escape

sys.path.insert(0, str(Path(__file__).resolve().parent))
from benchmark_reflow import page_config
from compare_layouts import EPUB, Engine, Error, N, P, ROOT, book, tool_run
from compare_pdf import Bitmap
from compare_shaping import LOCAL_VARIABLE, tag

NOTO = ROOT / 'bindings/assets/NotoSans-Regular.ttf'
SEED = 61302
STYLES = (
    ('normal', ''),
    ('bold-italic', 'font-weight:bold;font-style:italic'),
    ('color', 'color:#2066bb'),
)


def workloads(font_dir):
    """Generate every sample in the same order even if a local font is absent."""
    latin = ('Bigger glyphs — AV office Máximo Île Í O. The quick brown fox jumps '
             'over the lazy dog. 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ. ')
    yield NOTO, [('latin', latin * 16), ('marks', 'áx́ạ́ȏ t́é ạ́ offíce f́fi į́ é̂ ' * 75)]
    if font_dir is None:
        return

    rng = random.Random(SEED)

    def sample(first, stop):
        return ''.join(chr(code) for code in rng.sample(range(first, stop), 820))

    yield font_dir / 'msyh.ttc', [('simplified', sample(0x4E00, 0x9FA0))]
    yield font_dir / 'msjh.ttc', [('traditional', sample(0x4E00, 0x9FA0))]
    kana = ''.join(chr(code) for code in (*range(0x3041, 0x3097), *range(0x30A1, 0x30FF)))
    yield font_dir / 'YuGothM.ttc', [('kanji', sample(0x4E00, 0x8640)), ('kana', kana)]
    yield font_dir / 'malgun.ttf', [('hangul', sample(0xAC00, 0xD7A4))]
    khmer = ' '.join(''.join(rng.choice('កខគឃងចឆជក្តទពមយរ្យសទ') + rng.choice('ាេីែៅុះំា')
                             for _ in range(4)) for _ in range(160))
    yield font_dir / 'LeelawUI.ttf', [('khmer', khmer)]


def trials(font_dir, variable):
    if not variable:
        for path, samples in workloads(font_dir):
            yield path, [(name + '-' + style, text, css, ()) for name, text in samples
                         for style, css in STYLES]
        return
    # Test initialization separately from pages with more distinct glyphs.
    for name, script, text in LOCAL_VARIABLE:
        if script == 'latn':
            weights = (None, 540, 550, 559, 560)
            alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789ÀÁ'
        else:
            weights = (None, 559.98, 560, 560.01)
            alphabet = ''.join(chr(i) for i in range(0x4e00, 0x4e40))
        letters = ''.join(dict.fromkeys(text + alphabet))
        cases = []
        for weight in weights:
            axes = () if weight is None else (('wght', weight),)
            for count in (1, 16, 64):
                key = f'{name}@{weight or "default"}-{count}'
                cases.append((key, letters[:count], '', axes))
        yield font_dir / name, cases


def render_once(path, font, data, repeats, axes=()):
    """Use one new page per trial, comparing every repeat with its first image."""
    with ExitStack() as stack:
        engine = Engine(path, [(font, 0)], [(0, tag(name), value) for name, value in axes])
        sdk = engine.sdk
        stack.callback(sdk.exr_font_free, engine.font)
        render = sdk.exr_render_page_color
        render.argtypes = [P, P, N, c.POINTER(Bitmap), c.POINTER(Error)]
        render.restype = c.c_int
        sdk.exr_bitmap_free.argtypes = [c.POINTER(Bitmap)]
        sdk.exr_bitmap_free.restype = None
        cfg = page_config(sdk)
        doc, pager, layout = P(), P(), P()

        def check(status):
            if status:
                raise RuntimeError(f'SDK error {status} in {path.name} ({engine.message()})')

        check(engine.call('document_open_memory', EPUB, data, N(len(data)), doc))
        stack.callback(sdk.exr_document_free, doc)
        check(engine.call('pager_create', doc, engine.font, c.byref(cfg), pager))
        stack.callback(sdk.exr_pager_free, pager)
        check(engine.call('pager_next', pager, layout))
        if not layout:
            raise RuntimeError('Expected a first page')
        stack.callback(sdk.exr_layout_free, layout)

        def paint():
            image = Bitmap()
            target, error = c.byref(image), c.byref(engine.error)
            start = time.perf_counter_ns()
            status = render(layout, engine.font, 0, target, error)
            elapsed = time.perf_counter_ns() - start
            check(status)
            try:
                if (not image.pixels or image.width != cfg.width or image.height != cfg.height
                        or image.channels != 4 or image.stride != 4 * image.width):
                    raise RuntimeError('Unexpected RGBA bitmap dimensions')
                return elapsed / 1e6, c.string_at(image.pixels, image.height * image.stride)
            finally:
                sdk.exr_bitmap_free(target)

        first, pixels = paint()
        times = []
        for _ in range(repeats):
            elapsed, again = paint()
            if again != pixels:
                raise RuntimeError(f'Repeated rendering changed pixels in {path.name}')
            times.append(elapsed)
        return first, median(times), pixels


def compare(paths, font, data, runs, repeats, axes=()):
    # Discard one trial and alternate which engine paints first.
    frames = [None, None]
    samples = [[], []]
    for turn in range(runs + 1):
        for side in (turn % 2, 1 - turn % 2):
            first, repeat, pixels = render_once(paths[side], font, data, repeats, axes)
            if not turn:
                if pixels.count(b'\xff') == len(pixels):
                    raise RuntimeError(f'Blank text page in {paths[side].name}')
                frames[side] = pixels
            else:
                if pixels != frames[side]:
                    raise RuntimeError(f'First render changed between runs in {paths[side].name}')
                samples[side].append((first, repeat))

    def summarize(rows, frame):
        first, repeat = zip(*rows)
        return dict(first_ms=median(first), repeat_ms=median(repeat),
                    rgba_sha256=hashlib.sha256(frame).hexdigest())

    left, right = map(summarize, samples, frames)
    same = frames[0] == frames[1]
    changed = maximum = 0
    if not same:
        a, b = (memoryview(frame).cast('I') for frame in frames)
        changed = sum(x != y for x, y in zip(a, b))
        maximum = max(abs(x - y) for x, y in zip(*frames))
    return dict(reference=left, candidate=right, same_pixels=same,
                different_pixels=changed, max_channel_delta=maximum,
                first_ratio=right['first_ms'] / left['first_ms'] if same else None,
                repeat_ratio=right['repeat_ms'] / left['repeat_ms'] if same else None)


def engine_hash(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(block)
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--font-dir', type=Path, help='Also measure available CJK and Khmer fonts')
    parser.add_argument('--runs', type=int, default=7, help='Measured trials per engine and case')
    parser.add_argument('--repeats', type=int, default=3, help='Additional paints on each layout')
    parser.add_argument('--variable', action='store_true',
                        help='Measure variable faces at default and fractional coordinates')
    args = parser.parse_args()
    tool_run(args.output)
    if c.sizeof(P) != 8 or args.output.exists():
        parser.error('Use 64-bit Python and a new output file')
    if not 3 <= args.runs <= 51 or not 1 <= args.repeats <= 31:
        parser.error('Use 3 to 51 runs and 1 to 31 repeats')
    if args.variable and args.font_dir is None:
        parser.error('--variable needs --font-dir')
    if args.font_dir is not None and not args.font_dir.is_dir():
        parser.error('Invalid local font directory')

    paths = [args.reference.resolve(), args.candidate.resolve()]
    cases, fonts, skipped = {}, {}, []
    for path, samples in trials(args.font_dir, args.variable):
        if path != NOTO and not path.is_file():
            skipped.append(path.name)
            print(f'Skipping missing font {path.name}', flush=True)
            continue
        font = path.read_bytes()
        fonts[path.name] = hashlib.sha256(font).hexdigest()
        for key, text, css, axes in samples:
            data = book('<html xmlns="http://www.w3.org/1999/xhtml"><head><title>sample</title>'
                        '<style>p{margin:0}p{' + css + '}</style></head><body><p>' +
                        escape(text) + '</p></body></html>')
            row = compare(paths, font, data, args.runs, args.repeats, axes)
            row.update(font=path.name, axes=dict(axes), text_sha256=hashlib.sha256(text.encode()).hexdigest())
            cases[key] = row
            if row['same_pixels']:
                print(f"{key} first {row['first_ratio']:.3f}x repeat {row['repeat_ratio']:.3f}x",
                      flush=True)
            else:
                print(f"{key} differs at {row['different_pixels']} pixels", flush=True)

    if not cases:
        parser.error('No matching fonts were found')
    report = dict(schema='EXReader.text-render-benchmark.v1', runs=args.runs, repeats=args.repeats,
                  platform=platform.platform(), seed=SEED, engines=list(map(engine_hash, paths)),
                  fonts=fonts, skipped=skipped, cases=cases)
    with args.output.open('x', encoding='utf-8') as stream:
        json.dump(report, stream, indent=2, allow_nan=False)
        stream.write('\n')
    return int(any(not row['same_pixels'] for row in cases.values()))


if __name__ == '__main__':
    sys.exit(main())
