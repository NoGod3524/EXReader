#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise presentation eligibility, slide order and searchable text through the public ABI."""
import argparse
from contextlib import contextmanager
import ctypes as C
from io import BytesIO
from pathlib import Path
import re
from zipfile import ZipFile

from test_pptx_skeleton import Engine, Error
from test_pptx_shapes import Raster
from test_pptx_text import GEN, package, paragraph, shape

run_text = GEN['run']


class OpenOptions(C.Structure):
    _fields_ = [('struct_size', C.c_size_t), ('fallback_font', C.c_void_p),
                ('control', C.c_void_p * 3), ('pdf_password', C.c_void_p),
                ('pdf_password_size', C.c_size_t), ('pdf_security', C.c_void_p),
                ('presentation_issues', C.POINTER(C.c_uint32))]


class Region(C.Structure):
    _fields_ = [('start', C.c_size_t), ('end', C.c_size_t), ('quad', C.c_double * 8),
                ('flags', C.c_uint)]


def deck():
    placed = shape(paragraph(run_text('Layout title', 'sz="3200"')), placeholder='title', body='')
    unplaced = re.sub(r'<a:xfrm>.+?</a:xfrm>', '', placed)
    layout = shape('', box=(250, 130, 300, 120), placeholder='title')
    master = '<p:titleStyle><a:lvl1pPr><a:defRPr sz="3200"/></a:lvl1pPr></p:titleStyle>'
    with ZipFile(BytesIO(package(unplaced, master=master))) as source:
        parts = {name: source.read(name) for name in source.namelist()}
    ns = f'xmlns:p="{GEN["P"]}" xmlns:a="{GEN["A"]}"'
    parts['ppt/slideLayouts/slideLayout1.xml'] = f'<p:sldLayout {ns}><p:cSld><p:spTree>{layout}</p:spTree></p:cSld></p:sldLayout>'
    # The second XML part comes first in the presentation, independently of zip order.
    slide = GEN['SLIDE']
    parts['ppt/slides/slide2.xml'] = parts[slide].replace(b'Layout title', b'First slide')
    parts['ppt/slides/_rels/slide2.xml.rels'] = parts['ppt/slides/_rels/slide1.xml.rels']
    ids = b'<p:sldId id="257" r:id="rId2"/><p:sldId id="256" r:id="rId1"/>'
    parts['ppt/presentation.xml'] = parts['ppt/presentation.xml'].replace(b'<p:sldId id="256" r:id="rId1"/>', ids)
    rel = f'<Relationship Id="rId2" Type="{GEN["R"]}/slide" Target="slides/slide2.xml"/>'.encode()
    rels = 'ppt/_rels/presentation.xml.rels'
    parts[rels] = parts[rels].replace(b'</Relationships>', rel+b'</Relationships>')
    return parts


@contextmanager
def opened(engine, data, format=11):
    issues, document, error = C.c_uint32(0xffffffff), C.c_void_p(), Error()
    options = OpenOptions()
    options.struct_size = C.sizeof(options)
    options.presentation_issues = C.pointer(issues)
    status = engine.lib.exr_fixed_open_memory(format, data, len(data), C.byref(options), C.byref(document), C.byref(error))
    assert status == error.code == 0, (format, status, error.message)
    try:
        yield document, issues.value
    finally:
        engine.lib.exr_fixed_free(document)


def snapshot(engine, doc, page):
    lib = engine.lib
    text, length, count, error = C.c_void_p(), C.c_size_t(), C.c_size_t(), Error()
    status = lib.exr_fixed_load_text(doc, page, None, C.byref(text), C.byref(error))
    assert status == error.code == 0, (status, error.message)
    try:
        source = C.string_at(lib.exr_fixed_text_string(text, C.byref(length)), length.value)
        regions = lib.exr_fixed_text_regions(text, C.byref(count))
        boxes = [(entry.start, entry.end, tuple(entry.quad)) for entry in regions[:count.value]]
        assert all(0 <= first < last <= len(source) and source[first:last].decode('utf-8') for first, last, _ in boxes)
        return source.decode('utf-8'), boxes
    finally:
        lib.exr_fixed_text_free(text)


def check(engine):
    lib = engine.lib
    lib.exr_fixed_load_text.argtypes = [C.c_void_p, C.c_size_t, C.c_void_p, C.POINTER(C.c_void_p), C.POINTER(Error)]
    lib.exr_fixed_text_string.argtypes = lib.exr_fixed_text_regions.argtypes = [C.c_void_p, C.POINTER(C.c_size_t)]
    lib.exr_fixed_text_string.restype = C.c_void_p
    lib.exr_fixed_text_regions.restype = C.POINTER(Region)
    lib.exr_fixed_text_free.argtypes, lib.exr_fixed_text_free.restype = [C.c_void_p], None
    parts = deck()
    with opened(engine, GEN['archive'](parts)) as (doc, issues):
        count = C.c_size_t()
        pages = lib.exr_fixed_pages(doc, C.byref(count))
        assert issues == 0 and count.value == 2, issues
        assert [pages[i].label for i in range(2)] == [b'ppt/slides/slide2.xml', b'ppt/slides/slide1.xml']
        assert tuple(pages[0].geometry.bounds) == (0, 0, 720, 540) and pages[0].geometry.y_down
        for i, expected in enumerate(('First slide', 'Layout title')):
            text, boxes = snapshot(engine, doc, i)
            assert text == expected and boxes, (text, len(boxes))
            assert all(245 < min(quad[::2]) < 550 and 125 < min(quad[1::2]) < 250 for _, _, quad in boxes), boxes[:3]
        raster = Raster(engine, doc)
        assert raster.pixel(40, 40)[:3] == (255, 255, 255)
        assert any(channel < 100 for channel in raster.data)
    deck_without_layout = dict(parts)
    layout = 'ppt/slideLayouts/slideLayout1.xml'
    deck_without_layout.pop(layout)
    with opened(engine, GEN['archive'](deck_without_layout)) as (_, issues):
        assert issues & 4, issues
    from_master = dict(parts)
    from_master[layout] = re.sub(r'<a:xfrm>.+?</a:xfrm>', '', from_master[layout])
    master = 'ppt/slideMasters/slideMaster1.xml'
    inherited = shape('', box=(300, 160, 240, 90), placeholder='title')
    from_master[master] = from_master[master].replace(b'<p:spTree/>', f'<p:spTree>{inherited}</p:spTree>'.encode())
    with opened(engine, GEN['archive'](from_master)) as (doc, issues):
        assert issues == 0, issues
        text, boxes = snapshot(engine, doc, 0)
        assert text == 'First slide' and boxes
        assert all(300 < min(quad[::2]) < 540 and 155 < min(quad[1::2]) < 250 for _, _, quad in boxes)
    missing_slide = dict(parts)
    missing_slide.pop('ppt/slides/slide2.xml')
    with opened(engine, GEN['archive'](missing_slide)) as (_, issues):
        assert issues & 1, issues
    rich_layout = dict(parts)
    rich_layout[layout] = rich_layout[layout].replace('</p:spTree>', shape('') + '</p:spTree>')
    with opened(engine, GEN['archive'](rich_layout)) as (_, issues):
        assert issues & 2 and issues & 4, issues
    chart = b'<p:graphicFrame><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"/></a:graphic></p:graphicFrame>'
    parts[GEN['SLIDE']] = parts[GEN['SLIDE']].replace(b'</p:spTree>', chart+b'</p:spTree>')
    with opened(engine, GEN['archive'](parts)) as (_, issues):
        assert issues & 2, issues
    missing_font = shape(paragraph(run_text('Native', properties='<a:latin typeface="EXReader missing test font"/>')))
    with opened(engine, package(missing_font)) as (_, issues):
        assert issues & 16, issues

    binary = Path(__file__).parent / 'fixtures/ppt-real/title/title.ppt'
    with opened(engine, binary.read_bytes(), 10) as (doc, issues):
        assert issues & 128, issues
        count = C.c_size_t()
        pages = lib.exr_fixed_pages(doc, C.byref(count))
        assert count.value == 1 and tuple(pages[0].geometry.bounds) == (0, 0, 720, 405)
        text, boxes = snapshot(engine, doc, 0)
        assert text == 'A practical roadmap' and boxes, (text, len(boxes))
        assert max(quad[1] for _, _, quad in boxes) > 160

    print('PPTX layout/order/text/quads/quality and legacy PPT text/geometry passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--library', type=Path, required=True)
    check(Engine(parser.parse_args().library.resolve()))
