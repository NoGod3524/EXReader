# SPDX-License-Identifier: MIT
"""Compare positioned font fixtures on two trusted 64-bit SDKs.

Use the same glyph ID, fractional origin and viewport without invoking the
shaper. Compare both error codes and every gray or RGBA pixel, including
sideways rotation, alpha and the edges of SVG and COLR surfaces.
"""

import argparse
from collections import Counter
from contextlib import ExitStack
import ctypes as c
import hashlib
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from compare_layouts import ARRAYS, Error, N, P, ROOT, tool_run
from compare_pdf import Bitmap
from compare_shaping import LOCAL_VARIABLE, instances, open_engine, shape

# Standalone faces accepted by the public Unicode font constructor.
# The PDF glyph-only and symbol-only fixtures use the separate glyph-ID API.
FONTS = (
    'bitmap.ttf', 'cbdt.ttf', 'cjk-punctuation.ttf', 'color.ttf', 'colrv1.ttf',
    'colrv1-var.ttf', 'combine.ttf', 'emoji.ttf', 'fallback.ttf', 'latin-hyphen.ttf',
    'latin-punctuation.ttf', 'marks.ttf', 'oversize.ttf', 'pdf-cid.otf',
    'pdf-cubic.otf', 'pdf-cubic-512.otf', 'pdf-names.ttf', 'pdf-unicode.ttf',
    'primary.ttf', 'svgfont.ttf', 'uvs.ttf', 'variable.ttf', 'vertical-hani.ttf',
    'vertical-plain.ttf', 'vertical-punctuation.ttf', 'vertical-vert.ttf', 'vertical-vrt2.ttf',
)
EXR_TXT, PAINT_GLYPH = 1, 1
VERTICAL, SIDEWAYS = 128, 256
WIDTH, HEIGHT = 240, 220
# Size, flags, ink, channels, origin offsets.
VIEWS = (
    (14, 0, 0x000000ff, 4, 0, 0),
    (17.5, 0, 0x000000ff, 4, .25, .4),
    (24, 0, 0x000000ff, 4, 0, 0),
    (23.25, VERTICAL | SIDEWAYS, 0x00aaff9f, 4, .45, .55),
    (64, 0, 0x000000ff, 4, 0, 0),
    (18, 0, 0x000000ff, 1, 0, 0),
    (32, VERTICAL, 0xf07000ff, 1, 0, 0),
)


# Select by text, since platform fonts can change their glyph numbering.
# The two engines receive the same positioned glyph IDs from the reference.
LOCAL_SAMPLES = (
    ('arial.ttf', 'latn', 'AVMOafgjQáÍÛćŹŵ'),
    # Diagonal TrueType vectors and interpolation of nearby serif edges.
    # Select the regression glyphs by their Unicode mappings so that a
    # font update can change the glyph order without changing the test.
    ('BERNHC.TTF', 'latn', 'A'),
    ('HATTEN.TTF', 'cyrl', 'К'),
    ('LFAXI.TTF', 'latn', 'a'),
    ('LFAXDI.TTF', 'latn', 'a'),
    ('LSANSDI.TTF', 'latn', 'a'),
    ('BOD_CI.TTF', 'latn', 'V'),
    ('BOOKOSI.TTF', 'latn', 'R'),
    ('palai.ttf', 'latn', 'V'),
    ('MSUIGHUR.TTF', 'latn', 'A'),
    ('SimsunExtG.ttf', 'latn', 'M'),
    ('msyh.ttc', 'hani', '天地人记了我他月文甲乙漢字阿、。'),
    ('msjh.ttc', 'hani', '繁體中文閱讀，測試垂直標點。'),
    ('malgun.ttf', 'hang', '한국어 한글 읽기 안녕하세요'),
    ('YuGothM.ttc', 'kana', '「あいうえお」…カタカナ、日本語。'),
    ('LeelawUI.ttf', 'khmr', 'កម្ពុជា សួស្តី ទឹក ឆ្នាំ កេ'),
    ('mmrtext.ttf', 'mymr', 'မြန်မာ မြန်မာစာ မင်္ဂလာပါ'),
    ('Nirmala.ttc', 'deva', 'संस्कृतम् क्षि नमस्ते हिन्दी अक्षर राष्ट्र'),
    ('segoeui.ttf', 'hebr', 'שָׁלוֹם עָלֶיךָ נִקּוּד אֶרֶץ'),
    ('times.ttf', 'arab', 'سَلامٌ عَلَيْكُمْ إِنَّنا نتكلم العربية'),
    ('seguiemj.ttf', None, '👩‍👩‍👧‍👦👍🏿❤💡😃🇨🇳👌🏽🥲😍✊🏾😄👦😀👩❤️☀️🐉🐯'),
)
STYLE_VIEWS = tuple((size, flags, 0x000000ff, 4, 0, 0)
                    for size in (14, 17, 17.5, 24, 48) for flags in (0, 1, 2, 3, VERTICAL | SIDEWAYS))


def sample_glyphs(path, data, script, text):
    with ExitStack() as stack:
        engine = open_engine(stack, path, data)
        code, rows = shape(engine, text, 17, script=script,
                           direction=2 if script in ('arab', 'hebr') else 1)
        ids = sorted({row[2] for row in rows if row[2]})
        if code or not ids:
            raise RuntimeError(f'Could not select sample glyphs, status {code}')
        return ids


def glyphs(data):
    """Read maxp.numGlyphs from a small, standalone fixture."""
    count, = struct.unpack_from('>H', data, 4)
    for table in range(count):
        tag, _, start, size = struct.unpack_from('>4sIII', data, 12 + 16 * table)
        if tag == b'maxp' and size >= 6 and start + size <= len(data):
            n, = struct.unpack_from('>H', data, start + 4)
            if 0 < n <= 1024:
                return range(n)
    raise ValueError('Expected a small font with maxp')


class Positioned(c.Structure):
    _fields_ = [('struct_size', N), ('pages', P), ('page_count', N), ('glyphs', P),
                ('glyph_count', N), ('lines', P), ('line_count', N), ('boxes', P),
                ('box_count', N), ('paints', P), ('paint_count', N)]


def positioned(gid, size, flags, ink, dx, dy):
    def record(form, *values):
        return c.cast(c.create_string_buffer(struct.pack('=' + form, *values)), P)

    pages = record('ff6Q2Q', WIDTH, HEIGHT, 0, 1, 0, 1, 0, 0, 0, 1)
    lines = record(ARRAYS['lines'][0], 0, 1, 0, 1, 0, 0, 0, 1, 1)
    paints = record('IIQ', PAINT_GLYPH, 0, 0)
    glyph = record(ARRAYS['glyphs'][0], 0, 1, ord('A'), gid, WIDTH/2 + dx, HEIGHT/2 + dy,
                   size, size, 0, N(-1).value, ink, flags, 0, WIDTH, size, 0, 1, 0, 0, 0, 0, 0)
    return Positioned(c.sizeof(Positioned), pages, 1, glyph, 1, lines, 1, None, 0, paints, 1)


def client(stack, path, font, axes=()):
    engine = open_engine(stack, path, font, axes)
    sdk = engine.sdk
    sdk.exr_render_page_ex.argtypes = [P, P, N, c.c_uint, P, c.POINTER(Bitmap), c.POINTER(Error)]
    sdk.exr_bitmap_free.argtypes = [c.POINTER(Bitmap)]
    sdk.exr_bitmap_free.restype = None
    doc = P()
    if engine.call('document_open_memory', EXR_TXT, b'A', N(1), doc):
        raise RuntimeError(engine.message())
    stack.callback(sdk.exr_document_free, doc)
    return engine, doc


def frame(engine, doc, item, size, channels):
    sdk = engine.sdk
    cfg = sdk.exr_layout_config_defaults()
    cfg.width, cfg.height, cfg.margin = WIDTH, HEIGHT, 0
    cfg.font_size, cfg.line_height, cfg.paragraph_spacing = size, 1, 0
    layout = P()
    status = engine.call('layout_create_positioned', doc, engine.font, c.byref(item), c.byref(cfg), layout)
    if status:
        raise RuntimeError(f'Positioned layout failed ({status}) {engine.message()}')
    try:
        b = Bitmap()
        status = sdk.exr_render_page_ex(layout, None, 0, channels, None, c.byref(b), c.byref(engine.error))
        if status:
            return status, None
        try:
            if (b.width, b.height, b.channels, b.stride) != (WIDTH, HEIGHT, channels, WIDTH * channels):
                raise RuntimeError('Unexpected glyph bitmap dimensions')
            return 0, c.string_at(b.pixels, b.stride * b.height)
        finally:
            sdk.exr_bitmap_free(c.byref(b))
    finally:
        sdk.exr_layout_free(layout)


def compare(paths, data, ids=None, views=VIEWS, axes=()):
    totals = Counter()
    differences = []
    with ExitStack() as stack:
        clients = [client(stack, path, data, axes) for path in paths]
        for gid in (glyphs(data) if ids is None else ids):
            for index, (size, flags, ink, channels, dx, dy) in enumerate(views):
                item = positioned(gid, size, flags, ink, dx, dy)
                (a, left), (b, right) = [frame(*cl, item, size, channels) for cl in clients]
                if a != b:
                    totals['different_errors'] += 1
                    differences.append(dict(glyph=gid, view=index, reference=a, candidate=b))
                elif a:
                    totals['agreed_errors'] += 1
                elif left == right:
                    totals['identical'] += 1
                else:
                    totals['pixel_diff'] += 1
                    count = sum(x != y for x, y in zip(struct.iter_unpack(f'{channels}s', left),
                                                       struct.iter_unpack(f'{channels}s', right)))
                    error = max(abs(x-y) for x, y in zip(left, right))
                    differences.append(dict(glyph=gid, view=index, pixels=count, max_error=error))
    return dict(sha256=hashlib.sha256(data).hexdigest(), totals=totals, differences=differences)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--font-dir', type=Path, help='Include local fonts and synthetic styles')
    args = parser.parse_args()
    tool_run(args.output)
    if c.sizeof(P) != 8 or args.output.exists():
        parser.error('Use 64-bit Python and a new output file')
    if args.font_dir is not None and not args.font_dir.is_dir():
        parser.error('Invalid local font directory')
    paths = [args.reference.resolve(), args.candidate.resolve()]
    totals, cases = Counter(), {}
    for name in FONTS:
        data = (ROOT / 'tests/fixtures/fonts' / name).read_bytes()
        for axes in ((), *instances(name)):
            key = name + ''.join(f'@{axis}={value}' for axis, value in axes)
            case = compare(paths, data, axes=axes)
            case['axes'] = dict(axes)
            cases[key] = case
            totals.update(case['totals'])
            print(key, dict(case['totals']), flush=True)
    skipped = []
    if args.font_dir:
        for name, script, text in (*LOCAL_SAMPLES, *LOCAL_VARIABLE):
            font = args.font_dir / name
            if not font.is_file():
                skipped.append(name)
                continue
            data = font.read_bytes()
            ids = sample_glyphs(paths[0], data, script, text)
            # Synthetic styling applies to monochrome outlines.
            views = VIEWS if name == 'seguiemj.ttf' else tuple(dict.fromkeys(VIEWS + STYLE_VIEWS))
            for axes in ((), *instances(name)):
                key = 'local/' + name + ''.join(f'@{axis}={value}' for axis, value in axes)
                case = compare(paths, data, ids, views, axes)
                case.update(views=views, glyphs=ids, axes=dict(axes))
                cases[key] = case
                totals.update(case['totals'])
                print(key, dict(case['totals']), flush=True)
    report = dict(schema='EXReader.positioned-glyphs.v1', views=VIEWS, totals=totals, cases=cases,
                  skipped=skipped,
                  engines=[hashlib.sha256(p.read_bytes()).hexdigest() for p in paths])
    with args.output.open('x', encoding='utf-8') as stream:
        json.dump(report, stream, indent=2, allow_nan=False)
        stream.write('\n')
    return int(bool(totals['pixel_diff'] or totals['different_errors']))


if __name__ == '__main__':
    sys.exit(main())
