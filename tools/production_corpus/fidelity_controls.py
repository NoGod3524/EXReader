# SPDX-License-Identifier: MIT
"""Known Unicode strings with independent PDF glyph placement and selection checks."""
import ctypes as c
import os
from pathlib import Path
import sys

from diagnostic_fidelity import probe, Region, SIZE, PTR
from run_native import Reader
from pdf_writer import PDF


def fixture(tokens):
    pdf = PDF()
    targets = [f'<{i:02x}> <{s.encode("utf-16-be").hex()}>' for i,s in enumerate(tokens, 65)]
    cmap = pdf.stream('begincmap 1 begincodespacerange <00> <FF> endcodespacerange '
                      + str(len(tokens)) + ' beginbfchar\n'+'\n'.join(targets)+'\nendbfchar endcmap')
    face = pdf.obj('<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding '
                   f'/FirstChar 65 /LastChar {64+len(tokens)} /Widths [{"600 "*len(tokens)}] /ToUnicode {cmap} >>')
    raw = bytes(range(65,65+len(tokens))).hex()
    pdf.page(f'BT 3 Tr /F 10 Tf 1 0 0 1 12 36 Tm <{raw}> Tj ET',f'/Font << /F {face} >>')
    return pdf.finish()


def check(reader, tokens):
    expected = ''.join(tokens)
    reader.open(fixture(tokens))
    layer = PTR()
    try:
        actual, ok = probe(reader, 0)
        if actual != expected or not ok:
            raise ValueError((expected,actual,ok))
        lib = reader.lib
        reader.check(lib.exr_fixed_load_text(reader.doc,0,None,c.byref(layer),reader.err))
        lib.exr_fixed_text_hit.argtypes = [PTR, c.c_double,c.c_double,c.c_double,c.c_uint,PTR,PTR,PTR]
        offset = 0
        for i, symbol in enumerate(tokens):
            encoded = symbol.encode()
            start, end, count, hit = SIZE(), SIZE(), SIZE(), SIZE()
            reader.check(lib.exr_fixed_text_find(layer,encoded,len(encoded),offset,None,
                                                 c.byref(start),c.byref(end),reader.err))
            if (start.value,end.value) != (offset,offset+len(encoded)):
                raise ValueError('Incorrect UTF-8 boundaries')
            regions = c.POINTER(Region)()
            try:
                reader.check(lib.exr_fixed_text_select(layer,offset,end.value,None,c.byref(regions),
                                                       c.byref(count),reader.err))
                if count.value != 1:
                    raise ValueError('Selection did not preserve a whole glyph')
                box = regions[0]
                if (box.start,box.end)!=(offset,end.value) or abs(box.quad[0]-12-6*i)>1e-6:
                    raise ValueError('Wrong placement or range')
                reader.check(lib.exr_fixed_text_hit(layer,15+6*i,36,0,0,None,c.byref(hit),reader.err))
                if hit.value!=i:
                    raise ValueError('Hit test missed the expected glyph')
            finally:
                lib.exr_free(regions)
            offset = end.value
    finally:
        if layer.value:
            reader.lib.exr_fixed_text_free(layer)
        reader.close()


if __name__ == '__main__':
    work,lib = [Path(s).resolve() for s in sys.argv[1:]]
    os.chdir(work/'node')
    cases = [
        list('∫₀¹𝑥²𝑑𝑥=⅓'), list('α≤β⇒β≥α'), ['a','\u0301','+','b','\u0305'],
        ['of','fi','ce',' ','ﬂ'], list('漢字かな한글中文'), list('𝔸→𝔹×ℝ'),
        ['a','≠','a','+','a','≠','a'], ['x̂','⊗','ỹ','∈','ℂ'],
    ]
    reader = Reader(lib)
    try:
        for case in cases:
            check(reader,case)
    finally:
        reader.destroy()
    print(len(cases),'known strings passed;',sum(map(len,cases)),'glyph range, selection and hit checks')
