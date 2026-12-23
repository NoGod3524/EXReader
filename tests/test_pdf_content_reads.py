#!/usr/bin/env python3
"""Exercise independently owned page-content views via the public rendering API."""
# SPDX-License-Identifier: MIT
import ctypes as c
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from struct import pack, unpack_from
import sys
import tempfile
import zlib

from reader_thumbnails.make_fixtures import pdf

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
from benchmark_pdf_blend import Bitmap, Error
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools/hell_corpus'))
from pdf_writer import PDF
from wild_probes import examples

EXR_FORMAT = 5
EXR_LIMIT = 6


def check_expressions(capture):
    def make(expr, *, indirect=False):
        doc = PDF()
        on = doc.obj("<< /Type /OCG /Name (Enabled) >>")
        off = doc.obj("<< /Type /OCG /Name (Disabled) >>")
        doc.catalog = f"/OCProperties << /OCGs [{on} {off}] /D << /OFF [{off}] >> >>"
        if expr == "cycle":
            value = doc.obj()
            doc.set(value, f"[/Not {value}]")
        elif expr == "deep":
            value = on
            for _ in range(66):
                value = doc.obj(f"[/Not {value}]")
        else:
            value = expr.replace("$on", on).replace("$off", off)
            if indirect:
                value = doc.obj(value)
        member = doc.obj(f"<< /Type /OCMD /P /AllOff /OCGs [{on}] /VE {value} >>")
        doc.page("1 0 0 rg 0 0 8 8 re f /OC /Test BDC 0 1 0 rg 0 0 8 8 re f EMC",
                 f"/Properties << /Test {member} >>", box="0 0 8 8")
        return doc.finish()

    for expr, active in (("[/Or $on]", True), ("[/And $off]", False), ("[/Not $off]", True),
                         ("[/And $on [/Not $off] [/Or $on $off]]", True),
                         ("[/Or $off [/And $on [/Not $on]]]", False), ("null", False)):
        for indirect in (False, True):
            rgba, _ = capture(make(expr, indirect=indirect))
            assert rgba == bytes((0, 255, 0, 255) if active else (255, 0, 0, 255))*64
    for expr in ("[]", "[/Or]", "[/Not $on $off]", "[/And $off 1]", "[/Xor $on $off]",
                 "[/Or $on << >>]", "[/And [/Not null]]", "/Not", "cycle"):
        capture(make(expr), EXR_FORMAT)
    capture(make("deep"), EXR_LIMIT)
    capture(make("[/Or " + "$on "*4097 + "]"), EXR_LIMIT)


def check_device_defaults(capture):
    gray = '[/CalGray << /WhitePoint [.95047 1 1.08883] >>]'
    rgb = ('[/CalRGB << /WhitePoint [.95047 1 1.08883] /Matrix [.4124564 .2126729 .0193339 '
           '.3575761 .7151522 .1191920 .1804375 .0721750 .9503041] >>]')

    def draw(commands, spaces='', other=''):
        doc = PDF()
        doc.page(commands, f'/ColorSpace << {spaces} >> {other}', box='0 0 64 32')
        return doc.finish()

    explicit = capture(draw('/S cs .5 sc 0 0 64 32 re f', '/S '+gray))
    for select in ('.5 g', '/DeviceGray cs .5 sc', '/Alias cs .5 scn'):
        assert capture(draw(select+' 0 0 64 32 re f', '/Alias /DeviceGray /DefaultGray '+gray)) == explicit
    assert explicit != capture(draw('.5 g 0 0 64 32 re f', '/DefaultGray /DeviceGray'))
    stroke = ' 6 w 0 12 m 64 12 l S'
    assert capture(draw('.2 .5 .7 RG'+stroke, '/DefaultRGB '+rgb)) == capture(
        draw('/S CS .2 .5 .7 SC'+stroke, '/S '+rgb))
    palette = '/I cs 0 sc 0 0 64 32 re f'
    assert capture(draw(palette, '/I [/Indexed /DeviceRGB 0 <2080f2>] /DefaultRGB '+rgb)) == capture(
        draw(palette, f'/I [/Indexed {rgb} 0 <2080f2>]'))
    shading = '/Shading << /S << /ShadingType 2 /ColorSpace {} /Coords [0 0 64 32] ' \
              '/Function << /FunctionType 2 /Domain [0 1] /C0 [.2 .3 .4] /C1 [.8 .7 .6] /N 1 >> >> >>'
    assert capture(draw('/S sh', '/DefaultRGB '+rgb, shading.format('/DeviceRGB'))) == capture(
        draw('/S sh', '', shading.format(rgb)))
    for space in (gray, '[/Indexed /DeviceRGB 0 <202122>]', '[/Lab << /WhitePoint [1 1 1] >>]', '/Missing'):
        capture(draw('.1 .2 .3 rg 0 0 64 32 re f', '/DefaultRGB '+space), EXR_FORMAT)

    def reuse(default):
        doc = PDF()
        image = doc.stream(b'\x80\x40\xc0', '/Type /XObject /Subtype /Image /Width 1 /Height 1 '
                           '/BitsPerComponent 8 /ColorSpace /DeviceRGB')
        child = doc.form('q 16 0 0 16 16 0 cm /I Do Q .5 g 16 16 16 16 re f',
                         f'/ColorSpace << {default} >> /XObject << /I {image} >>')
        doc.page('q 16 0 0 16 0 0 cm /I Do Q /C Do q 16 0 0 16 32 0 cm /I Do Q .5 g 32 16 16 16 re f',
                 f'/XObject << /I {image} /C {child} >>', box='0 0 48 32')
        return doc.finish()

    pixels, _ = capture(reuse(f'/DefaultRGB {rgb} /DefaultGray {gray}'))
    def sample(x, y):
        at = 4*(48*y+x)
        return tuple(pixels[at:at+3])
    assert sample(8, 24) == sample(40, 24) == (128, 64, 192)
    assert sample(24, 24) == (188, 137, 225)
    assert sample(24, 8) == (188,)*3 and sample(40, 8) == (128,)*3

    def masked(defaults, matte):
        doc = PDF()
        shape = '/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 '
        mask = doc.stream(b'\x80', shape+'/ColorSpace /DeviceGray /Intent /Ignored '+matte)
        src = doc.stream(b'\x00\x00\x00', shape+f'/ColorSpace /DeviceRGB /SMask {mask}')
        doc.page('q 16 0 0 16 0 0 cm /I Do Q', f'/ColorSpace << {defaults} >> /XObject << /I {src} >>',
                 box='0 0 16 16')
        return capture(doc.finish())

    plain = masked('', '')
    assert tuple(plain[0][:3]) == (127, 127, 127)
    for matte in ('', '/Matte [0 0 0]'):
        assert masked(f'/DefaultGray {gray} /DefaultRGB {rgb}', matte) == plain


def check_bilevel_previews(capture):
    # Odd dimensions, nonzero row padding and fractional source coverage.
    # The reference integrates every source/destination rectangle overlap.
    width, height = 13, 11
    def bit(x, y):
        return (x*x + 3*y + x*y) % 5 < 2

    rows = b''.join((7 + sum(bit(x, y) << (15-x) for x in range(width))).to_bytes(2, 'big')
                    for y in range(height))

    def overlap(a, b, sa, sb):
        return max(0, min((a+1)*sb, (b+1)*sa) - max(a*sb, b*sa))

    def gray(x, y, w, h, inverted):
        area = width*height
        white = sum(overlap(x, i, w, width)*overlap(y, j, h, height)
                    for i in range(width) for j in range(height) if bit(i, j) != inverted)
        return (255*white + area//2)//area

    for inverted in (False, True):
        doc = PDF()
        decode = '1 0' if inverted else '0 1'
        im = doc.stream(rows, f'/Type /XObject /Subtype /Image /Width {width} /Height {height} '
                        f'/BitsPerComponent 1 /ColorSpace /DeviceGray /Decode [{decode}]')
        ops = ['13 0 0 11 0 0', '5 0 0 4 13 7', '-5 0 0 4 23 7', '3 0 0 2 13 5',
               '0 -5 4 0 13 5', '5 0 0 4 18 3']
        doc.page(' '.join(f'q {m} cm /I Do Q' for m in ops), f'/XObject << /I {im} >>', box='0 0 23 11')
        pixels, _ = capture(doc.finish())

        def at(x, y):
            n = 4*(23*y+x)
            r, g, b, a = pixels[n:n+4]
            assert r == g == b and a == 255
            return r

        for x in range(width):
            for y in range(height):
                assert at(x, y) == 255*(bit(x, y) != inverted)
        for x in range(5):
            for y in range(4):
                expected = gray(x, y, 5, 4, inverted)
                assert at(13+x, y) == at(22-x, y) == at(18+x, y+4) == at(16-y, 6+x) == expected
        for x in range(3):
            for y in range(2):
                assert at(13+x, y+4) == gray(x, y, 3, 2, inverted)


def check_render_compatibility(capture):
    check_expressions(capture)
    check_device_defaults(capture)
    def form(space, parent='DeviceRGB'):
        doc = PDF()
        child = doc.form('0 .6 .2 rg 8 8 32 20 re f',
                         attrs=f'/Group << /S /Transparency {space} >>')
        doc.page('1 0 0 rg 0 0 60 40 re f /Child Do', f'/XObject << /Child {child} >>',
                 attrs=f'/Group << /S /Transparency /CS /{parent} >>')
        return doc.finish()

    for parent in ('DeviceRGB', 'DeviceGray', 'DeviceCMYK'):
        assert capture(form('/CS /' + parent, parent)) == capture(form('', parent))
    capture(form('/CS /DeviceCMYK'), EXR_FORMAT)
    capture(form('/CS /DeviceRGB', 'DeviceGray'), EXR_FORMAT)
    capture(form('/CS /DeviceGray'), EXR_FORMAT)
    capture(form('/CS /DeviceGray', 'DeviceCMYK'), EXR_FORMAT)
    capture(form('/CS /DeviceCMYK', 'DeviceGray'), EXR_FORMAT)

    for knockout, expected in [('true', (127, 127, 255)), ('false', (127, 0, 128))]:
        doc = PDF()
        doc.page('1 0 0 rg 0 0 8 8 re f /H gs 0 0 1 rg 0 0 8 8 re f',
                 '/ExtGState << /H << /ca .5 >> >>', box='0 0 8 8',
                 attrs=f'/Group << /S /Transparency /CS /DeviceRGB /K {knockout} >>')
        assert tuple(capture(doc.finish())[0][:3]) == expected

    # Compare each isolated cross-space transition with an explicit
    # transparent RGB intermediary at the same group boundary.
    def mixed(parent, child, via_rgb, knockout):
        doc = PDF()
        gs = '/ExtGState << /H << /ca .5 >> /Mix << /ca .65 /BM /Multiply >> >>'
        ops = ('/H gs 0 .7 .2 .1 k 0 0 12 12 re f .9 .1 0 0 k 6 0 6 10 re f' if child == 'DeviceCMYK'
               else '/H gs 1 0 0 rg 0 0 12 12 re f 0 0 .9 rg 6 0 6 10 re f')
        def group(space):
            return f'/Group << /S /Transparency /CS /{space} /I true >>'
        obj = doc.form(ops, gs, box='0 0 12 12', attrs=group(child))
        if via_rgb:
            obj = doc.form('/Inner Do', f'/XObject << /Inner {obj} >>', box='0 0 12 12',
                           attrs=group('DeviceRGB'))
        outer = doc.form('.8 g 0 0 16 16 re f q /Mix gs /Child Do Q 1 0 0 rg 13 0 3 16 re f',
                         f'{gs} /XObject << /Child {obj} >>', box='0 0 16 16',
                         attrs=f'/Group << /S /Transparency /CS /{parent} /I true /K {knockout} >>')
        doc.page('/Outer Do', f'/XObject << /Outer {outer} >>', box='0 0 16 16')
        return capture(doc.finish())[0]

    for parent, child in [('DeviceCMYK', 'DeviceGray'), ('DeviceGray', 'DeviceCMYK')]:
        for knockout in ('true', 'false'):
            pixels = mixed(parent, child, False, knockout)
            control = mixed(parent, child, True, knockout)
            assert max(abs(x-y) for x, y in zip(pixels, control)) <= 2
            if parent == 'DeviceGray':
                assert pixels[0::4] == pixels[1::4] == pixels[2::4]

    def drawing(ops):
        doc = PDF()
        doc.page(ops)
        return doc.finish()

    # The same dashed rule at two unit scales. The EMU-like case has
    # both a large inverse translation and a source coordinate above 1e7.
    regular = '1 0 0 1 360 240 cm 2 w [4 2] 1 d -320 0 m 60 0 l S'
    tiny = '.000030517578125 0 0 .000030517578125 360 240 cm 65536 w [131072 65536] 32768 d '
    assert capture(drawing(tiny + '-10485760 0 m 1966080 0 l S')) == capture(drawing(regular))
    # Rotation and nonuniform scaling retain the same metric along the rule.
    rotated = '0 1 -2 0 60 400 cm 2 w [4 2] 1 d -320 0 m 60 0 l S'
    small = '0 .000030517578125 -.00006103515625 0 60 400 cm 65536 w [131072 65536] 32768 d '
    assert capture(drawing(small + '-10485760 0 m 1966080 0 l S')) == capture(drawing(rotated))
    capture(drawing('0 0 0 1 1 1 cm 0 0 m 0 2 l S'), 1)
    capture(drawing('0 0 m 12159978 0 l S'), EXR_FORMAT)
    assert capture(drawing('0.0000000-37252903 50 m 12 80 l S')) == capture(
        drawing('-0.000000037252903 50 m 12 80 l S'))
    capture(drawing('1.2-34 50 m 12 80 l S'), EXR_FORMAT)

    def mapped(header):
        doc = PDF()
        cmap = doc.stream('begincmap ' + header + ' 1 begincodespacerange <00> <FF> endcodespacerange '
                          '1 beginbfrange <00> <FF> <6D00> endbfrange endcmap')
        doc.page('0 0 12 12 re f BT 3 Tr /F 12 Tf (A) Tj ET',
                 f'/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode {cmap} >> >>')
        return doc.finish()

    assert capture(mapped('')) == capture(mapped('/CMapType 2 def'))
    assert capture(mapped(''))[1] == '\u6d41'.encode()
    capture(mapped('/CMapType 1 def'), EXR_FORMAT)

    def pattern(cs):
        doc = PDF()
        tile = doc.stream('1 0 0 rg 0 0 3 4 re f', '/Type /Pattern /PatternType 1 /PaintType 1 '
                          '/TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4 /Resources << >>')
        doc.page('/P cs /T scn 0 0 32 32 re f',
                 f'/ColorSpace << /P {cs} >> /Pattern << /T {tile} >>', box='0 0 32 32')
        return doc.finish()

    assert capture(pattern('[/Pattern]')) == capture(pattern('/Pattern'))
    capture(pattern('[/Pattern /DeviceRGB /DeviceGray]'), EXR_FORMAT)

    def clipped_text(data, compressed=True):
        doc = PDF()
        page = doc.stream(data, '/Filter /FlateDecode' if compressed else '')
        doc.page('', '/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>', stream=page)
        return doc.finish()

    # Only incomplete input to the read-only Flate decoder can end the
    # final text object. Malformed literal strings and bad checksums fail.
    head = b'0 0 8 8 re f BT /F 12 Tf 3 Tr (kept) Tj ET\nBT /F 12 Tf 3 Tr (lost'
    payload = zlib.compress(head + b') Tj ET\n')
    capture(clipped_text(head, False), EXR_FORMAT)
    capture(clipped_text(zlib.compress(head)), EXR_FORMAT)
    capture(clipped_text(payload[:-1] + bytes([payload[-1] ^ 1])), EXR_FORMAT)
    # SYNC_FLUSH leaves a valid prefix with no zlib end marker.
    encoder = zlib.compressobj()
    assert capture(clipped_text(encoder.compress(head) + encoder.flush(zlib.Z_SYNC_FLUSH)))[1] == b'kept'

    def located(matrix, offset):
        doc = PDF()
        doc.page(f'0 0 2 2 re f BT /F 1 Tf 3 Tr {matrix} Tm {offset} TD (A) Tj ET',
                 '/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>')
        return doc.finish()

    assert capture(located('.000001 0 0 .000001 0 0', '80000000 90000000'))[1] == b'A'
    capture(located('1 0 0 1 0 0', '80000000 90000000'), EXR_FORMAT)

    def reflected_type3(bounds, matrix='.001 0 0 -.001 0 0', program=None):
        doc = PDF()
        glyph = doc.stream(program or '500 0 0 -500 500 0 d1 0 -500 500 500 re f')
        face = f'''<< /Type /Font /Subtype /Type3 /FontBBox [{bounds}] /FontMatrix [{matrix}]
          /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >>
          /CharProcs << /A {glyph} >> >>'''
        doc.page('0 0 1 1 re f BT /F 40 Tf 2 2 Td (A) Tj ET', f'/Font << /F {face} >>', box='0 0 32 32')
        return doc.finish()

    assert capture(reflected_type3('0 0 500 -500')) == capture(reflected_type3('0 -500 500 0'))
    capture(reflected_type3('0 0 500 -500', '.001 0 0 .001 0 0'), EXR_FORMAT)
    capture(reflected_type3('500 -500 0 0'), EXR_FORMAT)
    assert capture(reflected_type3('0 -500 500 0', program='500 0 0 0 500 -500 d1')) == capture(
        reflected_type3('0 -500 500 0', program='500 0 d0'))
    capture(reflected_type3('0 -500 500 0', program='500 0 0 0 500 -500 d1 0 0 8 8 re f'), EXR_FORMAT)


def check_math_alternates(sdk, capture):
    # Build a two-face collection from the local synthetic shaping fixture.
    # Only face 1 has this name, supplementary cmap and script alternates.
    source = (Path(__file__).parent / 'fixtures/shaping/shaping.ttf').read_bytes()
    size = 12 + 16 * unpack_from('>H', source, 4)[0]

    def words(*values):
        return pack('>' + 'H' * len(values), *values)

    def collection(substitution, scalar=0x1d44b, math=None):
        result = bytearray(pack('>4sIIII', b'ttcf', 0x10000, 2, 20, 20 + size) + source[:size] * 2)
        name = 'EXRMathOracle'.encode('utf-16-be')
        cmap = words(0, 1, 3, 10, 0, 12, 12, 0) + pack('>6I', 28, 0, 1, scalar, scalar, 2)
        overrides = {b'cmap': cmap, b'GSUB': substitution,
                     b'name': words(0, 1, 18, 3, 1, 1033, 6, len(name), 0) + name}
        for face in range(2):
            for pos in range(12, size, 16):
                tag, _, off, length = unpack_from('>4sIII', source, pos)
                data = source[off:off + length]
                if face:
                    data = overrides.get(tag, data)
                loc = 20 + size * face + pos + 8
                if face and math is not None and tag == b'GPOS':
                    result[loc-8:loc-4] = b'MATH'
                    data = math
                result[loc:loc + 8] = pack('>II', len(result), len(data))
                result.extend(data + bytes(-len(data) % 4))
        return bytes(result)

    def sample(gsub, base='ABCDEF+EXRMathOracle', target='D835'):
        doc = PDF()
        file = doc.stream(collection(gsub))
        cmap = doc.stream('begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange '
                          f'1 beginbfchar <0003> <{target}> endbfchar endcmap')
        cid = doc.obj(f'<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{base} /CIDToGIDMap /Identity '
                      f'/FontDescriptor << /Type /FontDescriptor /FontFile2 {file} >> >>')
        font = doc.obj(f'<< /Type /Font /Subtype /Type0 /BaseFont /{base} /Encoding /Identity-H '
                       f'/DescendantFonts [{cid}] /ToUnicode {cmap} >>')
        doc.page('BT /F 30 Tf 4 6 Td <0003> Tj ET', f'/Font << /F {font} >>', box='0 0 48 48')
        return doc.finish()

    # Extension lookup -> AlternateSubst, one feature, one base glyph.
    header = words(1, 0, 10, 12, 26, 0, 1) + b'ssty' + words(8, 0, 1, 0)
    lookup = words(1, 4, 7, 0, 1, 8, 1, 3, 0, 8)
    sub = words(1, 12, 1, 8, 1, 3)
    valid = header + lookup + sub + words(2, 1, 2, 2, 0)
    expected = capture(sample(valid, target='D835DC4B'))
    assert expected[1] == chr(0x1d44b).encode()
    assert capture(sample(valid)) == expected
    assert capture(sample(header + lookup + sub + words(1, 1, 2))) == expected
    capture(sample(valid, base='Unknown'), EXR_FORMAT)
    capture(sample(valid[:-1]), EXR_FORMAT)
    capture(sample(valid.replace(b'ssty', b'liga')), EXR_FORMAT)
    capture(sample(header + lookup + words(1, 14, 1, 8, 2, 3, 3, 1, 1, 2)), EXR_FORMAT)

    # Use glyph 4 (a unique shape) as a host-only script alternate of
    # glyph 2. Glyph 3 shares its outline with the encoded base.
    from run_native import FontInput, OpenOptions
    alternate = header + lookup + words(1, 12, 1, 8, 1, 4, 1, 1, 2)
    embedded = collection(b'')
    base = 'ABCDEF+EXRMathOracle'
    doc = PDF()
    program = doc.stream(embedded)
    descendant = doc.obj(f'<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{base} /CIDToGIDMap /Identity '
                         f'/FontDescriptor << /Type /FontDescriptor /FontFile2 {program} >> >>')
    face = (f'<< /Type /Font /Subtype /Type0 /BaseFont /{base} /Encoding /Identity-H '
            f'/DescendantFonts [{descendant}] >>')
    doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf <00040003> Tj ET', f'/Font << /F {face} >>', box='0 0 48 48')
    missing = doc.finish()
    pixels, original = capture(missing)
    assert original == b'\xef\xbf\xbd' * 2

    def extract(table, **options):
        raw = collection(table, **options)
        font, error = c.c_void_p(), Error()
        data = FontInput(raw, len(raw), 1)
        assert not sdk.exr_font_create(c.byref(data), 1, c.byref(font), c.byref(error))
        options = OpenOptions(size=c.sizeof(OpenOptions), font=font)
        try:
            image, text = capture(missing, options=c.byref(options))
            assert image == pixels
            return text
        finally:
            sdk.exr_font_free(font)

    scripted = chr(0x1d44b).encode()
    baseline = b'\xef\xbf\xbd' + scripted
    assert extract(alternate) == scripted * 2
    assert extract(valid) == baseline
    assert extract(alternate[:-1]) == baseline
    assert extract(alternate.replace(b'ssty', b'liga')) == baseline
    assert extract(header + lookup + words(1, 14, 1, 8, 2, 4, 4, 1, 1, 2)) == baseline

    # Independent host metadata for a repeated Latin pair and for a
    # stretched math mark. Invalid coverage must discard the whole table.
    liga = (header.replace(b'ssty', b'liga') + words(1, 4, 7, 0, 1, 8, 1, 4, 0, 8)
            + words(1, 18, 1, 8, 1, 4, 4, 2, 2, 1, 1, 2))
    assert extract(liga, scalar=65) == b'AAA'
    assert extract(liga, scalar=48) == '\ufffd0'.encode()
    assert extract(liga[:-1], scalar=65) == '\ufffdA'.encode()
    assert extract(liga.replace(b'liga', b'salt'), scalar=65) == '\ufffdA'.encode()
    math = words(1, 0, 0, 0, 10, 0, 0, 12, 0, 1, 18, 1, 1, 2, 0, 2, 2, 100, 4, 200)
    assert extract(b'', math=math) == scripted * 2
    assert extract(b'', math=math[:-1]) == baseline
    assert extract(b'', math=math[:24] + words(2) + math[26:]) == baseline
    assert extract(b'', math=math[:26] + words(65535) + math[28:]) == baseline


def check_progressive_preview(capture):
    # Flat 4:4:4 progressive JPEG with one DC and three AC scans. Coefficients
    # plus source planes use 108 MiB. Keeping them for RGBA would add 48 MiB.
    def marker(code, data):
        return pack('>BBH', 255, code, len(data) + 2) + data

    def render(w, h):
        blocks = w * h // 64
        data = b'\xff\xd8' + marker(219, b'\0' + b'\1' * 64)
        data += marker(194, pack('>BHHB', 8, h, w, 3) + b'\1\x11\0\2\x11\0\3\x11\0')
        data += marker(196, (b'\0\1' + bytes(16)) + (b'\x10\1' + bytes(16)))
        data += marker(218, b'\3\1\0\2\0\3\0\0\0\0') + bytes(3 * blocks // 8)
        for component in range(1, 4):
            data += marker(218, bytes([1, component, 0, 1, 63, 0])) + bytes(blocks // 8)
        doc = PDF()
        image = doc.stream(data + b'\xff\xd9', f'/Type /XObject /Subtype /Image /Width {w} /Height {h} '
                           '/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode')
        doc.page('q 64 0 0 48 0 0 cm /I Do Q', f'/XObject << /I {image} >>', box='0 0 64 48')
        return capture(doc.finish())

    assert render(4096, 3072) == render(64, 64)


def check_reduced_flate(capture):
    def image(width, height, rgb, gray=None, damage=False, params=''):
        doc = PDF()
        dims = f'/Type /XObject /Subtype /Image /Width {width} /Height {height} /BitsPerComponent 8 /Filter /FlateDecode'
        mask = ''
        if gray is not None:
            alpha = doc.stream(zlib.compress(gray), dims + ' /ColorSpace /DeviceGray')
            mask = f'/SMask {alpha}'
        data = zlib.compress(rgb)
        if damage:
            data = data[:-1] + bytes([data[-1] ^ 1])
        pixels = doc.stream(data, f'{dims} /ColorSpace /DeviceRGB {mask} {params}')
        doc.page('q 1025 0 0 2 0 0 cm /Im Do Q', f'/XObject << /Im {pixels} >>', box='0 0 1025 2')
        return doc.finish()

    # Odd final column and row, >3 ring wraps, and independently reduced alpha.
    rgb = (bytes([100, 0, 0, 0, 20, 200])*4096 + bytes([10, 30, 90]))*8 + bytes([60, 40, 20])*8193
    alpha = (bytes([0, 254])*4096 + bytes([255]))*8 + bytes([200])*8193
    reference = bytes([50, 10, 100])*1024 + bytes([10, 30, 90]) + bytes([60, 40, 20])*1025
    ref_alpha = bytes([127])*1024 + bytes([255]) + bytes([200])*1025
    assert capture(image(8193, 9, rgb, alpha)) == capture(image(1025, 2, reference, ref_alpha))
    # Cycle through PNG filters, including an Up row that reads across bands.
    stride = 8193 * 3
    encoded, above = bytearray(), bytes(stride)
    for y, mode in enumerate([0, 1, 2, 3, 4, 1, 3, 4, 2]):
        row = rgb[y * stride:(y + 1) * stride]
        encoded.append(mode)
        for x, value in enumerate(row):
            left, up, corner = row[x - 3] if x >= 3 else 0, above[x], above[x - 3] if x >= 3 else 0
            p = left + up - corner
            paeth = min((left, up, corner), key=lambda v: abs(p - v))
            encoded.append((value - (0, left, up, (left + up) // 2, paeth)[mode]) % 256)
        above = row
    params = '/DecodeParms << /Predictor 15 /Colors 3 /Columns 8193 >>'
    assert capture(image(8193, 9, encoded, alpha, params=params)) == capture(image(1025, 2, reference, ref_alpha))
    capture(image(8193, 9, encoded, params=params.replace('8193', '8192')), EXR_FORMAT)
    capture(image(8193, 9, encoded[:-1], params=params), EXR_FORMAT)
    encoded[0] = 5
    capture(image(8193, 9, encoded, params=params), EXR_FORMAT)
    # A partial final block is padded to exactly 16 RGB pixels.
    pixels = bytes([6, 30, 12])*11
    assert capture(image(11, 1, pixels)) == capture(image(11, 1, pixels+bytes(15)))
    capture(image(11, 1, pixels+bytes(14)), EXR_FORMAT)
    capture(image(11, 1, pixels+bytes(14)+b'\1'), EXR_FORMAT)
    capture(image(8193, 9, rgb[:-1]), EXR_FORMAT)
    capture(image(8193, 9, rgb+b'\0'), EXR_FORMAT)
    capture(image(8193, 9, rgb, damage=True), EXR_FORMAT)
    capture(image(16385, 1, b''), EXR_LIMIT)
    capture(image(8192, 4097, b''), EXR_LIMIT)

    # Six independent PNG-predictor images fit in the decoded cache. Growing
    # each by every power of two would exhaust the shared page work budget.
    def panel(count):
        doc = PDF()
        raw = zlib.compress((b'\x02' + bytes(2880 * 3)) * 1440, 1)
        attrs = ('/Type /XObject /Subtype /Image /Width 2880 /Height 1440 /BitsPerComponent 8 '
                 '/ColorSpace /DeviceRGB /Filter /FlateDecode '
                 '/DecodeParms << /Predictor 10 /Colors 3 /Columns 2880 >>')
        objects = ' '.join(f'/I{i} {doc.stream(raw, attrs)}' for i in range(count))
        ops = ' '.join(f'/I{i} Do' for i in range(count))
        doc.page('64 0 0 32 0 0 cm ' + ops, f'/XObject << {objects} >>', box='0 0 64 32')
        return capture(doc.finish())

    assert panel(6) == panel(1)

    # A small preview can read a larger source even on a complete page.
    # Build the gray plane in bands to bound the test's own memory use.
    def gray_preview(width, height, valid=True):
        doc = PDF()
        payload = b''
        if valid:
            encoder = zlib.compressobj(1)
            band = b'\x40' * (width * 64)
            payload = b''.join(encoder.compress(band) for _ in range(height // 64))
            payload += encoder.compress(band[:width * (height % 64)]) + encoder.flush()
        bitmap = doc.stream(payload, f'/Type /XObject /Subtype /Image /Width {width} /Height {height} '
                            '/BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /FlateDecode')
        doc.page('q 64 0 0 32 0 0 cm /Im Do Q', f'/XObject << /Im {bitmap} >>', box='0 0 64 32')
        return doc.finish()

    assert capture(gray_preview(8192, 4097)) == capture(gray_preview(64, 32))
    # Large RGB preview with both distance-one runs and multibyte copies.
    # Each 8-row box contains four white and four colored rows. The last
    # column is a different color and crosses DEFLATE history boundaries.
    encoder = zlib.compressobj(6)
    stripe = (b'\xff' * (8192 * 3) + b'\x10\x20\x30') * 4
    stripe += (b'\x01\x03\x05' * 8192 + b'\x10\x20\x30') * 4
    packed = b''.join(encoder.compress(stripe) for _ in range(512)) + encoder.flush()
    def rgb_preview(w, h, payload):
        doc = PDF()
        obj = doc.stream(payload, f'/Type /XObject /Subtype /Image /Width {w} /Height {h} '
                         '/BitsPerComponent 8 /ColorSpace /DeviceRGB /Filter /FlateDecode')
        doc.page('q 640 0 0 320 0 0 cm /Im Do Q', f'/XObject << /Im {obj} >>', box='0 0 640 320')
        return capture(doc.finish())

    reduced = (bytes([128, 129, 130]) * 1024 + bytes([16, 32, 48])) * 512
    assert rgb_preview(8193, 4096, packed) == rgb_preview(1025, 512, zlib.compress(reduced))
    capture(gray_preview(8192, 8193, False), EXR_LIMIT)


def check_large_tiles(sdk, path):
    # At 1:4 each group of four columns remains distinct. A preview's
    # 1:8 filter averages both stripes together. Never exchange the caches.
    width, height = 10240, 4096
    encoder = zlib.compressobj(1)
    band = (bytes([16])*4 + bytes([240])*4) * (width*64//8)
    data = b''.join(encoder.compress(band) for _ in range(height//64)) + encoder.flush()
    handle = c.c_void_p
    sdk.exr_fixed_render_tile.argtypes = [handle, c.c_size_t, c.c_double, c.c_uint32, c.c_uint32,
                                          c.c_uint32, c.c_uint32, handle, c.POINTER(Bitmap), c.POINTER(Error)]

    def inspect(w, h, samples, expected=0):
        doc = PDF()
        obj = doc.stream(samples, f'/Type /XObject /Subtype /Image /Width {w} /Height {h} '
                         '/BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /FlateDecode')
        doc.page('q 2560 0 0 1024 0 0 cm /Im Do Q', f'/XObject << /Im {obj} >>', box='0 0 2560 1024')
        path.write_bytes(doc.finish())
        pdf, error = handle(), Error()
        assert sdk.exr_fixed_open(str(path).encode(), None, c.byref(pdf), c.byref(error)) == 0, error.message

        def draw(scale, rect, want=0):
            bmp = Bitmap()
            try:
                rc = sdk.exr_fixed_render_tile(pdf, 0, scale, *rect, None, c.byref(bmp), c.byref(error))
                assert rc == want, (rect, rc, error.message)
                if rc:
                    assert not bmp.pixels
                    return
                assert (bmp.width, bmp.height, bmp.channels) == (*rect[2:], 4)
                return b''.join(c.string_at(bmp.pixels+y*bmp.stride, 4*bmp.width) for y in range(bmp.height))
            finally:
                sdk.exr_bitmap_free(c.byref(bmp))

        try:
            if expected:
                draw(1, (2, 3, 4, 5), expected)
                return
            full = (0, 0, 2560, 1024)
            preview = (0, 0, 640, 256)
            draw(1, full, EXR_LIMIT)
            small = draw(.25, preview)
            assert small == bytes([128, 128, 128, 255])*(640*256)
            for x, y, dx, dy in ((0, 0, 5, 3), (5, 1, 11, 4), (2529, 1019, 31, 5)):
                stripe = b''.join(bytes([240 if i % 2 else 16])*3 + b'\xff' for i in range(x, x+dx))
                assert draw(1, (x, y, dx, dy)) == stripe*dy
            draw(1, full, EXR_LIMIT)
            assert draw(.25, preview) == small
        finally:
            sdk.exr_fixed_free(pdf)

    inspect(width, height, data)
    inspect(width, height, data[:-1] + bytes([data[-1] ^ 1]), EXR_FORMAT)
    inspect(8192, 8193, b'', EXR_LIMIT)
    inspect(16385, 1, b'', EXR_LIMIT)


def check_legacy_text(sdk, capture):
    def mapping(code, target, width=2):
        css = f'<{"0" * width}> <{"F" * width}>'
        return (f'begincmap 1 begincodespacerange {css} endcodespacerange '
                f'1 beginbfchar <{code:0{width}X}> <{target}> endbfchar endcmap')

    def symbolic(base, glyph, code, mapped=None):
        doc = PDF()
        cmap = f'/ToUnicode {doc.stream(mapped)}' if mapped else ''
        encoding = f'/Encoding << /Differences [{code} /{glyph}] >>' if glyph else ''
        face = (f'<< /Type /Font /Subtype /Type1 /BaseFont /{base} /FirstChar {code} /LastChar {code} '
                f'/Widths [500] {encoding} {cmap} >>')
        doc.page(f'0 0 2 2 re f BT 3 Tr /F 10 Tf <{code:02X}> Tj ET', f'/Font << /F {face} >>')
        return capture(doc.finish())[1].decode()

    # Gaps inside a codespace may use a known glyph. Actual assignments win,
    # including intentional replacement characters and empty text.
    assert symbolic('ABCDEF+CMEX10', 'summationdisplay', 88, mapping(65, '0041')) == '\u2211'
    assert symbolic('CMEX10', 'summationtext', 80, mapping(80, '0058')) == 'X'
    assert symbolic('CMEX10', 'summationtext', 80, mapping(80, 'FFFD')) == '\ufffd'
    assert symbolic('CMSY7', 'minus', 33, mapping(33, '0000')) == '\u2212'
    assert symbolic('CMEX10', 'summationtext', 80, mapping(80, '')) == ''
    assert symbolic('CMEX10', 'summationtextual', 80) == '\ufffd'
    assert symbolic('MSAM7', 'square', 3) == '\u25a1'
    assert symbolic('ABCDEF+Dingbats', 'a19', 51) == '\u2713'
    assert symbolic('Unrelated', 'a19', 51) == '\ufffd'
    assert symbolic('Unrelated', 'square', 3) == '\ufffd'
    assert symbolic('NotCMEX10', 'summationtext', 80) == '\ufffd'
    assert symbolic('ABCDEF+LINE10', 'a8', 8) == '\u2571'
    assert symbolic('LINE10', 'a88', 88) == '\u2572'
    assert symbolic('LINE10', 'a8', 24) == '\ufffd'
    assert symbolic('LINE10', 'a9', 9) == '\u2199'
    assert symbolic('LINE10', 'a18', 18) == '\u2197'
    assert symbolic('LINE10', 'a82', 82) == '\u2198'
    assert symbolic('LINE10', 'a91', 91) == '\ufffd'
    assert symbolic('LINE10', 'a8', 8, mapping(8, '2605')) == '\u2605'
    assert symbolic('MathDesign-CH-Regular-Extension-10', 'parenleftbig5', 20) == '('
    assert symbolic('MathDesign-CH-Regular-Extension-10', 'parenleftbig9', 20) == '\ufffd'
    assert symbolic('MathDesign-CH-Bold-Symbol-10', 'radicallow', 13) == '\u221a'
    assert symbolic('MathDesign-CH-Regular-Symbol-10', 'diamondmath', 42, mapping(42, '2605')) == '\u2605'
    assert symbolic('Unrelated', 'parenleftbig5', 20) == '\ufffd'
    assert symbolic('tcxtt', None, 96, mapping(96, 'FFFD')) == '\ufffd'
    assert symbolic('xnsh14', 'char09', 9) == '\ufffd'  # unattached dot
    assert symbolic('xnsh14', 'char41', 64) == '\ufffd'
    assert symbolic('xnsh14', 'char40', 64, mapping(64, 'FFFD')) == '\ufffd'

    assert symbolic('ABCDEF+wasy10', 'varint', 114) == '\u222b'
    assert symbolic('wasy9', 'varoint', 117) == '\u222e'
    assert symbolic('ABCDEF+wasy10', 'dispvarint', 119) == '\u222b'
    assert symbolic('Unrelated', 'varint', 114) == '\ufffd'
    assert symbolic('CMSY10', 'angbracketleft', 104) == '\u27e8'
    assert symbolic('CMSY10', 'circleminus', 9) == '\u2296'
    assert symbolic('CMSY10', 'floorright', 99) == '\u230b'
    assert symbolic('CMSY10', 'ceilingleft', 100) == '\u2308'
    assert symbolic('LMMathExtension10-Regular', 'parenleftbig', 0) == '('
    assert symbolic('Unrelated', 'floorright', 99) == '\ufffd'
    assert symbolic('ABCDEF+MT2EXA', 'NUL', 0) == '('
    assert symbolic('ABCDEF+MT2EXA', 'SOH', 1) == ')'
    assert symbolic('Unrelated', 'NUL', 0) == '\ufffd'

    def symbolic_latin(mismatch=False, out_of_range=False, no_mac=False, family='ArialMT'):
        data = bytearray((Path(__file__).parent / 'fixtures/fonts/pdf-unicode.ttf').read_bytes())
        tables = unpack_from('>H', data, 4)[0]
        cmap = next((off, length) for tag, _, off, length in (
            unpack_from('>4sIII', data, 12 + 16*i) for i in range(tables)) if tag == b'cmap')
        off, length = cmap
        assert length >= 56
        data[off:off+length] = bytes(length)

        def put16(where, value):
            data[where:where+2] = pack('>H', value)

        def put32(where, value):
            data[where:where+4] = pack('>I', value)

        sym = 0xf141 if out_of_range else 0xf041
        put16(off, 0)
        put16(off+2, 1 if no_mac else 2)
        put16(off+4, 3); put16(off+6, 0); put32(off+8, 20)
        put16(off+20, 6); put16(off+22, 18); put16(off+24, 0)
        put16(off+26, sym); put16(off+28, 4)
        for i, glyph in enumerate((1, 2, 3, 4)):
            put16(off+30+2*i, glyph)
        if not no_mac:
            put16(off+12, 1); put16(off+14, 0); put32(off+16, 38)
            put16(off+38, 6); put16(off+40, 18); put16(off+42, 0)
            put16(off+44, 0x41); put16(off+46, 4)
            for i, glyph in enumerate((1, 2, 3, 1 if mismatch else 4)):
                put16(off+48+2*i, glyph)
        doc = PDF()
        program = doc.stream(bytes(data))
        face = doc.obj(f'<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+{family} '
                       '/FirstChar 65 /LastChar 68 /Widths [500 500 500 500] '
                       f'/FontDescriptor << /Flags 4 /FontFile2 {program} >> >>')
        doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf <41424344> Tj ET',
                 f'/Font << /F {face} >>')
        return capture(doc.finish())[1].decode()

    assert symbolic_latin() == 'ABCD'
    assert symbolic_latin(mismatch=True) == '\ufffd' * 4
    assert symbolic_latin(out_of_range=True) == '\ufffd' * 4
    assert symbolic_latin(no_mac=True) == '\ufffd' * 4
    assert symbolic_latin(family='Unrelated') == '\ufffd' * 4

    def fragments(marks, base='xnsh14'):
        doc = PDF()
        codes = sorted(set(c for c, _, _ in marks))
        names = ' '.join(f'{code} /char{code:02x}' for code in codes)
        face = (f'<< /Type /Font /Subtype /Type1 /BaseFont /{base} /FirstChar 1 /LastChar 255 '
                f'/Widths [{"500 " * 255}] /Encoding << /Differences [{names}] >> >>')
        ops = ' '.join(f'1 0 0 1 {x} {y} Tm <{code:02X}> Tj' for code, x, y in marks)
        doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf '+ops+' ET', f'/Font << /F {face} >>')
        return capture(doc.finish())[1].decode()

    pair = [(16, 5, 23), (0x49, 5, 20), (9, 10, 23), (0x4b, 10, 20), (13, 15, 24), (64, 15, 20)]
    assert fragments(pair) == '\u0623\u0646\u062a'
    assert fragments(pair, 'Other').count('\ufffd') == 6
    assert fragments([(9, 5, 17), (0x4b, 5, 20)]).count('\ufffd') == 2
    assert fragments([(9, 5, 23)] * 2 + [(0x4b, 5, 20)]).count('\ufffd') == 3
    assert fragments([(64, 5+i*5, 20) for i in range(129)]).count('\ufffd') == 129

    def indexed(last):
        doc = PDF()
        proc = doc.stream('500 0 d0')
        names = f'/uni00000024 /uni00000025 /{last}'
        face = f'''<< /Type /Font /Subtype /Type3 /FontBBox [0 0 500 500] /FontMatrix [.001 0 0 .001 0 0]
          /FirstChar 65 /LastChar 67 /Widths [500 500 500] /Encoding << /Differences [65 {names}] >>
          /CharProcs << /uni00000024 {proc} /uni00000025 {proc} /{last} {proc} >> >>'''
        doc.page('0 0 2 2 re f BT /F 10 Tf (ABC) Tj ET', f'/Font << /F {face} >>')
        return capture(doc.finish())[1]

    assert indexed('uni00000026') == b'ABC'
    assert indexed('uni00000028') != b'ABC'

    def stencil_digits(last='x32', bits=1, width=50):
        doc = PDF()
        rows = bytes([0x81, 0x3c, 0x3c, 0x3c, 0x3c, 0x81])
        char = (f'50 0 0 0 8 6 d1\nq\n8 0 0 6 0 0 cm\nBI\n/W 8\n/H 6\n'
                f'/IM true\n/BPC {bits}\nID ').encode() + rows + b'\nEI\nQ\n'
        proc = doc.stream(char)
        face = (f'<< /Type /Font /Subtype /Type3 /FontBBox [0 0 8 6] /FontMatrix [.01 0 0 .01 0 0] '
                f'/FirstChar 48 /LastChar 50 /Widths [50 50 {width}] '
                f'/Encoding << /Differences [48 /x30 /x31 /{last}] >> '
                f'/CharProcs << /x30 {proc} /x31 {proc} /{last} {proc} >> >>')
        doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf (0) Tj ET', f'/Font << /F {face} >>')
        return capture(doc.finish())[1].decode()

    assert stencil_digits() == '0'
    assert stencil_digits(last='x33') == '\ufffd'
    assert stencil_digits(bits=2) == '\ufffd'
    assert stencil_digits(width=65) == '\ufffd'

    def vector_letter(program, label='FFFD', slot='0', width='.278', bounds='.094 -.760 .184 0'):
        doc = PDF()
        stream = doc.stream(f'{width} 0 {bounds} d1 q {program} Q')
        cmap = doc.stream(mapping(0, label))
        face = (f'<< /Type /Font /Subtype /Type3 /FontBBox [0 -1 1 1] /FontMatrix [1 0 0 -1 0 0] '
                f'/FirstChar 0 /LastChar 0 /Widths [{width}] /ToUnicode {cmap} '
                f'/Encoding << /Differences [0 /{slot}] >> /CharProcs << /{slot} {stream} >> >>')
        doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf <00> Tj ET', f'/Font << /F {face} >>')
        return capture(doc.finish())[1].decode()

    stem = '.094 -.760 .090 .760 re f'
    assert vector_letter(stem) == 'l'
    assert vector_letter(stem, '0041') == 'A'
    assert vector_letter(stem, slot='unknown') == '\ufffd'
    assert vector_letter(stem, width='.400') == '\ufffd'
    assert vector_letter('.094 -.760 .090 .730 re f') == '\ufffd'
    assert vector_letter('') == '\ufffd'
    assert vector_letter('', width='.318') == '\ufffd'
    assert vector_letter(stem, bounds='1 0 0 1') == '\ufffd'

    def plot_label(instructions, mode=3, target='FFFD', tag='Figure'):
        doc = PDF()
        cm = doc.stream(mapping(65535, target, 4))
        descendant = doc.obj('<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Arial '
                             '/CIDToGIDMap /Identity >>')
        face = (f'<< /Type /Font /Subtype /Type0 /BaseFont /Arial /Encoding /Identity-H '
                f'/ToUnicode {cm} /DescendantFonts [{descendant}] >>')
        doc.page(f'BT {mode} Tr /F 10 Tf <FFFF> Tj ET /{tag} << /MCID 0 >> BDC '
                 f'{instructions} f* EMC', f'/Font << /F {face} >>')
        return capture(doc.finish())[1].decode()

    patch = '0 0 m 5 0 l 5 5 l 0 5 l 0 0 l 1 1 m 1 4 l 4 4 l 1 1 l'
    assert plot_label(patch) == '\u25ea'
    assert plot_label(patch, target='0041') == 'A'
    assert plot_label(patch.replace('4 4 l', '4 2 l')) == '\ufffd'
    assert plot_label(patch, tag='Other') == '\ufffd'

    def hidden_bytes(codes, base='Times-Roman'):
        doc = PDF()
        face = f'<< /Type /Font /Subtype /Type1 /BaseFont /{base} >>'
        doc.page(f'0 0 2 2 re f BT 3 Tr /F 10 Tf <{codes}> Tj ET', f'/Font << /F {face} >>')
        return capture(doc.finish())[1].decode()

    assert hidden_bytes('D7B0') == '\u00d7\u00b0'
    assert hidden_bytes('EFBBBF41E28885') == '\ufeffA\u2205'
    assert hidden_bytes('00BBBF').startswith('\ufffd')
    assert hidden_bytes('D7B0', 'Helvetica') != '\u00d7\u00b0'

    def bitmap_math(strokes, width='54.80', name='F100', bpc=1):
        doc = PDF()
        image = (f'{width} 0 0 0 16 61 d1\nq\n16 0 0 61 0 0 cm\nBI\n/W 16\n/H 61\n'
                 f'/IM true\n/BPC {bpc}\n/D [1 0]\nID ').encode() + strokes * 61 + b'\nEI\nQ\n'
        proc = doc.stream(image)
        face = (f'<< /Type /Font /Subtype /Type3 /Name /{name} /FontBBox [0 0 16 61] '
                f'/FontMatrix [.011 0 0 .011 0 0] /FirstChar 49 /LastChar 49 /Widths [{width}] '
                f'/Encoding << /Differences [49 /a49] >> /CharProcs << /a49 {proc} >> >>')
        doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf (1) Tj ET', f'/Font << /F {face} >>')
        return capture(doc.finish())[1].decode()

    assert bitmap_math(b'\xc0\x03') == '\U0001d7d9'
    assert bitmap_math(b'\xc0\0') == '\ufffd'
    assert bitmap_math(b'\xc0\x03', width='54.5') == '\ufffd'
    assert bitmap_math(b'\xc0\x03', name='Regular') == '\ufffd'
    assert bitmap_math(b'\xc0\x03', bpc=2) == '\ufffd'

    # The local shaping oracle has a unique f and i, and deliberately
    # identical A and V outlines. Test both success and ambiguity.
    from run_native import FontInput, OpenOptions
    raw = (Path(__file__).parent / 'fixtures/shaping/shaping.ttf').read_bytes()
    def paired_columns(peer='123n', shift=0, override='FFFD'):
        doc = PDF()
        bad = doc.obj(f'<< /Type /Font /Subtype /TrueType /BaseFont /Subset '
                      f'/Encoding /WinAnsiEncoding /FirstChar 31 /LastChar 31 /Widths [750] '
                      f'/FontDescriptor << /FontFile2 {doc.stream(raw)} >> '
                      f'/ToUnicode {doc.stream(mapping(31, override))} >>')
        ops = ['0 0 2 2 re f BT']
        for x, labels in [(8, peer), (60, '?23n')]:
            for row, digit in enumerate(labels):
                y = 88 - row*18 + (shift if x == 60 else 0)
                ops.append(f'/F 10 Tf 1 0 0 1 {x} {y} Tm (A) Tj')
                index = '/G 6 Tf <1F> Tj /F 6 Tf ( ) Tj' if digit == '?' else f'/F 6 Tf ({digit} ) Tj'
                ops.append(f'1 0 0 1 {x+6.67} {y-1} Tm {index}')
        normal = doc.obj(f'<< /Type /Font /Subtype /TrueType /BaseFont /Test /Encoding /WinAnsiEncoding '
                         f'/FirstChar 32 /LastChar 110 /Widths [{"500 "*33}667 {"500 "*45}] '
                         f'/FontDescriptor << /FontFile2 {doc.stream(raw)} /Ascent 800 /Descent -200 >> >>')
        doc.page(' '.join(ops) + ' ET', f'/Font << /G {bad} /F {normal} >>')
        return ''.join(capture(doc.finish())[1].decode().split())

    actual = paired_columns()
    assert actual == 'A1A2A3An'*2, actual
    assert '\ufffd' in paired_columns('423n')
    assert '\ufffd' in paired_columns(shift=5)
    assert paired_columns(override='0037').endswith('A7A2A3An')
    # GID 4 is A in the supported Cambria ordering. Renaming another
    # embedded program must not let its unrelated outline acquire that A.
    doc = PDF()
    program = doc.stream(raw)
    descendant = doc.obj(f'<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Cambria '
                         f'/CIDToGIDMap /Identity /FontDescriptor << /FontFile2 {program} >> >>')
    impostor = (f'<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Cambria '
                f'/Encoding /Identity-H /DescendantFonts [{descendant}] >>')
    doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf <0004> Tj ET', f'/Font << /F {impostor} >>')
    assert capture(doc.finish())[1].decode() == '\ufffd'
    font, error = c.c_void_p(), Error()
    sdk.exr_font_create.argtypes = [c.c_void_p, c.c_size_t, c.c_void_p, c.POINTER(Error)]
    sdk.exr_font_free.argtypes = [c.c_void_p]
    sdk.exr_font_free.restype = None
    # Recover from a sparse, CID-keyed CFF subset. The host face has
    # ordinary glyph indices and may use a different design grid.
    folder = Path(__file__).parent / 'fixtures/fonts'
    otf = (folder / 'pdf-cid.otf').read_bytes()
    record = next(i for i in range(12, 12+16*unpack_from('>H', otf, 4)[0], 16) if otf[i:i+4] == b'CFF ')
    at, size = unpack_from('>II', otf, record+8)

    def cubic(name, system=''):
        doc = PDF()
        program = doc.stream(otf[at:at+size], '/Subtype /CIDFontType0C')
        cid = doc.obj(f'<< /Type /Font /Subtype /CIDFontType0 /BaseFont /{name} '
                      f'{system} /FontDescriptor << /Type /FontDescriptor /FontFile3 {program} >> >>')
        face = (f'<< /Type /Font /Subtype /Type0 /BaseFont /{name}-Identity-H /Encoding /Identity-H '
                f'/DescendantFonts [{cid}] >>')
        doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf <0001002A004D> Tj ET', f'/Font << /F {face} >>')
        return doc.finish()

    original = cubic('ABCDEF+EXRPDFTest')
    pixels, missing = capture(original)
    assert missing.decode() == '\ufffd'*3
    # A familiar family and Adobe Identity do not prove the glyph order.
    registry = '/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >>'
    assert capture(cubic('ABCDEF+MS-Mincho', registry))[1] == missing
    for filename in ['pdf-cubic.otf', 'pdf-cubic-512.otf']:
        data = (folder / filename).read_bytes()
        assert not sdk.exr_font_create(c.byref(FontInput(data, len(data), 0)), 1, c.byref(font), c.byref(error))
        try:
            host = c.byref(OpenOptions(size=c.sizeof(OpenOptions), font=font))
            assert capture(original, options=host) == (pixels, 'A\ufb01Q'.encode())
            assert capture(cubic('Other'), options=host)[1] == missing
        finally:
            sdk.exr_font_free(font)
    assert not sdk.exr_font_create(c.byref(FontInput(raw, len(raw), 0)), 1, c.byref(font), c.byref(error))
    options = OpenOptions(size=c.sizeof(OpenOptions), font=font)

    def subset(name, target=None, program=raw):
        doc = PDF()
        file = doc.stream(program)
        cmap = f'/ToUnicode {doc.stream(mapping(4, target, 4))}' if target else ''
        cid = doc.obj(f'<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} /CIDToGIDMap /Identity '
                      f'/FontDescriptor << /Type /FontDescriptor /FontFile2 {file} >> >>')
        face = (f'<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H '
                f'/DescendantFonts [{cid}] {cmap} >>')
        doc.page('0 0 2 2 re f BT 3 Tr /F 10 Tf <000400050002> Tj ET', f'/Font << /F {face} >>')
        return doc.finish()

    try:
        name = 'ABCDEF+EXRShapingOracle'
        before = capture(subset(name))
        after = capture(subset(name), options=c.byref(options))
        assert before[0] == after[0]
        assert before[1].decode() == '\ufffd' * 3
        assert after[1].decode() == 'fi\ufffd'
        assert capture(subset('Other'), options=c.byref(options)) == before
        assert capture(subset(name, 'FFFD'), options=c.byref(options))[1].decode() == '\ufffdi\ufffd'
    finally:
        sdk.exr_font_free(font)

    # The original test font has the same outline for A, V and other
    # letters. Use each simple glyph's last padding byte to fit one
    # axis-select instruction. Geometry, glyph order and size stay fixed.
    def hinted(axes, long_loca=False):
        result = bytearray(raw)
        records = {raw[at:at+4]: at for at in range(12, 12 + 16*unpack_from('>H', raw, 4)[0], 16)}
        tables = {key: unpack_from('>II', raw, at+8) for key, at in records.items()}
        head, _ = tables[b'head']
        loca, size = tables[b'loca']
        glyf, _ = tables[b'glyf']
        maxp, _ = tables[b'maxp']
        assert unpack_from('>H', raw, head+50)[0] == 0
        offsets = [2*n for n in unpack_from('>' + 'H'*(size//2), raw, loca)]
        result[maxp+26:maxp+28] = b'\0\1'
        for glyph, axis in axes.items():
            at, end = glyf+offsets[glyph], glyf+offsets[glyph+1]
            assert raw[at:at+2] == b'\0\1' and raw[at+12:at+14] == b'\0\0' and raw[end-1] == 0
            result[at+12:end] = bytes([0, 1, axis]) + raw[at+14:end-1]
        if long_loca:
            result[head+50:head+52] = b'\0\1'
            at = records[b'loca'] + 8
            result[at:at+8] = pack('>II', len(result), 4*len(offsets))
            result.extend(pack('>'+'I'*len(offsets), *offsets))
        return bytes(result)

    def read_hinted(host, embedded):
        font, error = c.c_void_p(), Error()
        source = FontInput(host, len(host), 0)
        assert not sdk.exr_font_create(c.byref(source), 1, c.byref(font), c.byref(error))
        options = OpenOptions(size=c.sizeof(OpenOptions), font=font)
        try:
            pdf = subset(name, program=embedded)
            image, text = capture(pdf, options=c.byref(options))
            assert image == before[0]
            return text.decode()
        finally:
            sdk.exr_font_free(font)

    for long_loca in False, True:
        host = hinted({2: 0, 3: 1}, long_loca)
        assert read_hinted(host, hinted({2: 0}, not long_loca)) == 'fiA'
        assert read_hinted(host, hinted({2: 1}, not long_loca)) == 'fiV'
        assert read_hinted(host, raw) == 'fi\ufffd'
        assert read_hinted(hinted({2: 1, 3: 1}, long_loca), hinted({2: 1})) == 'fi\ufffd'


def check_ocr(sdk, path):
    handle = c.c_void_p
    sdk.exr_fixed_load_text.argtypes = [handle, c.c_size_t, handle, c.POINTER(handle), c.POINTER(Error)]
    sdk.exr_fixed_text_string.argtypes = [handle, c.POINTER(c.c_size_t)]
    sdk.exr_fixed_text_string.restype = handle
    sdk.exr_fixed_text_free.argtypes = [handle]
    sdk.exr_fixed_text_free.restype = None

    def capture(data, expected=0, options=None):
        path.write_bytes(data)
        doc, layer, bitmap, error = handle(), handle(), Bitmap(), Error()
        assert sdk.exr_fixed_open(str(path).encode(), options, c.byref(doc), c.byref(error)) == 0, error.message
        try:
            status = sdk.exr_fixed_render(doc, 0, 1, None, c.byref(bitmap), c.byref(error))
            assert status == expected, (status, error.message)
            if status:
                assert not bitmap.pixels
                return
            pixels = b''.join(c.string_at(bitmap.pixels + y * bitmap.stride, 4 * bitmap.width)
                              for y in range(bitmap.height))
            assert min(pixels) < 255
            assert sdk.exr_fixed_load_text(doc, 0, None, c.byref(layer), c.byref(error)) == 0, error.message
            length = c.c_size_t()
            address = sdk.exr_fixed_text_string(layer, c.byref(length))
            return pixels, c.string_at(address, length.value) if length.value else b''
        finally:
            if layer.value:
                sdk.exr_fixed_text_free(layer)
            sdk.exr_bitmap_free(c.byref(bitmap))
            sdk.exr_fixed_free(doc)

    check_legacy_text(sdk, capture)
    check_render_compatibility(capture)
    check_math_alternates(sdk, capture)
    check_progressive_preview(capture)
    check_bilevel_previews(capture)
    check_reduced_flate(capture)
    check_large_tiles(sdk, path)
    controls = {}
    for key, variant, data in examples():
        captured = capture(data)
        if variant:
            assert captured == controls[key], key
        else:
            controls[key] = captured
            assert captured[1] == (b'' if key == 'image-padding' else b'A')

    def text_page(name, chunks, extra=''):
        doc = PDF()
        font = f'<< /Type /Font /Subtype /TrueType /BaseFont /{name} /Encoding /WinAnsiEncoding {extra} >>'
        streams = ' '.join(doc.stream(chunk) for chunk in chunks)
        doc.page('', f'/Font << /F {font} >>', stream=f'[{streams}]')
        return doc.finish()

    # Keep the stream join inside a string byte-exact, even for the same letters.
    chunks = ['0 g 1 1 8 8 re f 0 0 0 RG', 'BT 3 Tr /F 12 Tf 5 5 Td (0 0 0 RG', 'BT) Tj ET']
    for family in ('TimesNewRoman', 'Arial', 'CourierNew'):
        for style in ('', ',Bold', ',Italic', ',BoldItalic'):
            assert capture(text_page(family + style, chunks))[1] == b'0 0 0 RGBT'
    capture(text_page('ArialUnknown', chunks), EXR_FORMAT)
    capture(text_page('Arial', chunks, '/FirstChar 65 /LastChar 66 /Widths [600]'), EXR_FORMAT)
    capture(text_page('Arial', ['0 0 RG', 'BT ET']), EXR_FORMAT)
    capture(text_page('Arial', ['0 0 0 RG', 'BTX']), EXR_FORMAT)

    # A short payload, nonzero tail, long pad or unrelated image type stays invalid.
    for bits, data in [(1, bytes(7)), (1, bytes(8) + b'\1'), (1, bytes(25)), (8, bytes(65))]:
        doc = PDF()
        image = doc.stream(zlib.compress(data), '/Type /XObject /Subtype /Image /Width 8 /Height 8 '
                           f'/Filter /FlateDecode /BitsPerComponent {bits} /ColorSpace /DeviceGray')
        doc.page('q 8 0 0 8 0 0 cm /I Do Q', f'/XObject << /I {image} >>')
        capture(doc.finish(), EXR_FORMAT)


def check_optional_content(sdk, path):
    doc = PDF()
    first = doc.obj('<< /Type /OCG /Name (Red) >>')
    second = doc.obj('<< /Type /OCG /Name (Green) >>')
    doc.catalog = (f'/OCProperties << /OCGs [{first} {second}] /D << /OFF [{first}] '
                   f'/Locked [{second}] >> >>')
    member = doc.obj(f'<< /Type /OCMD /P /AllOn /OCGs [{first} {second}] >>')
    # A hidden span still changes the graphics state. The blue rectangle
    # following it must keep that color, independent of the layer switch.
    doc.page('/OC /A BDC /Span BMC 1 0 0 rg 0 0 8 8 re f EMC 0 0 1 rg EMC '
             '8 0 8 8 re f /OC /M BDC 0 1 0 rg 16 0 8 8 re f EMC',
             f'/Properties << /A {first} /M {member} >>', box='0 0 24 8')
    path.write_bytes(doc.finish())
    handle, error = c.c_void_p(), Error()
    assert sdk.exr_fixed_open(str(path).encode(), None, c.byref(handle), c.byref(error)) == 0
    change = sdk.exr_pdf_set_layer_visibility
    change.argtypes = [c.c_void_p, c.c_uint32, c.c_int, c.POINTER(Error)]

    def colors():
        image = Bitmap()
        assert sdk.exr_fixed_render(handle, 0, 1, None, c.byref(image), c.byref(error)) == 0, error.message
        try:
            return tuple(c.string_at(image.pixels + 4*x, 3).hex() for x in (4, 12, 20))
        finally:
            sdk.exr_bitmap_free(c.byref(image))

    try:
        default = colors()
        assert default == ('ffffff', '0000ff', 'ffffff')
        assert change(handle, 4, 0, c.byref(error)) != 0
        assert change(handle, 3, 2, c.byref(error)) != 0
        assert change(handle, 3, 1, c.byref(error)) == 0
        assert colors() == ('ff0000', '0000ff', '00ff00')
        assert change(handle, 3, -1, c.byref(error)) == 0
        assert colors() == default
    finally:
        sdk.exr_fixed_free(handle)


def check_type1_collisions(sdk, path):
    # Four pages share the program and reuse the same ten byte codes.
    # The 160 dictionaries choose different glyphs and advances. This
    # exceeds both the inspection and the cross-page outline capacities.
    book = PDF()
    raw = (Path(__file__).parent / 'fixtures/fonts/pdf-cubic.otf').read_bytes()
    program = book.stream(raw, '/Subtype /OpenType')
    for p in range(4):
        fonts, ops = [], ['BT 0 0 0 1 k']
        for i in range(40):
            names = ' '.join(('/A', '/Q', '/fi', '/space')[(p+i+j) % 4] for j in range(10))
            width = 450 + 20*p + i
            face = (f'<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+EXRPDFTest '
                    f'/FirstChar 65 /LastChar 74 /Widths [{" ".join([str(width)]*10)}] '
                    f'/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 {names}] >> '
                    f'/FontDescriptor << /Flags 32 /FontFile3 {program} >> >>')
            # Include both inline dictionaries and indirect objects.
            fonts.append(f'/F{i} {face if i % 2 else book.obj(face)}')
            ops.append(f'/F{i} 12 Tf 1 0 0 1 {5+100*(i%4)} {10+18*(i//4)} Tm (ABCDEFGHIJ) Tj')
        book.page(' '.join(ops) + ' ET', '/Font << ' + ' '.join(fonts) + ' >>', box='0 0 410 190')
    path.write_bytes(book.finish())

    def render(order):
        doc, error = c.c_void_p(), Error()
        assert sdk.exr_fixed_open(str(path).encode(), None, c.byref(doc), c.byref(error)) == 0, error.message
        results = []
        try:
            for page in order:
                bitmap = Bitmap()
                assert sdk.exr_fixed_render(doc, page, 1, None, c.byref(bitmap), c.byref(error)) == 0, error.message
                try:
                    results.append(b''.join(c.string_at(bitmap.pixels + y*bitmap.stride, 4*bitmap.width)
                                            for y in range(bitmap.height)))
                finally:
                    sdk.exr_bitmap_free(c.byref(bitmap))
        finally:
            sdk.exr_fixed_free(doc)
        return results

    cold = [render([i])[0] for i in range(4)]
    assert len(set(cold)) == 4
    order = [2, 2, 0, 1, 3, 0, 3, 2, 1, 1]
    assert render(order) == [cold[i] for i in order]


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
    with tempfile.TemporaryDirectory() as directory:
        check_optional_content(sdk, Path(directory) / 'layers.pdf')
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
        check_ocr(sdk, path)
        check_type1_collisions(sdk, path)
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
