# SPDX-License-Identifier: MIT
"""Diagnostic-only paired extraction, search/selection and raster checks."""
import ctypes as c
from hashlib import sha256
import importlib.metadata as md
import json
import math
import multiprocessing as mp
import os
from pathlib import Path
import sys
from time import monotonic
import unicodedata

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT/'tools/hell_corpus'))
from metrics import normalize, distance, visual

ENGINES = ('native', 'pdfium', 'mupdf')
PAIRS = (('native', 'pdfium'), ('native', 'mupdf'), ('pdfium', 'mupdf'))
SIZE, PTR = c.c_size_t, c.c_void_p


class Region(c.Structure):
    _fields_ = [('start', SIZE), ('end', SIZE), ('quad', c.c_double*8), ('flags', c.c_uint)]


def probe(reader, i):
    lib = reader.lib
    layer, n = PTR(), SIZE()
    regions = c.POINTER(Region)
    lib.exr_fixed_text_regions.argtypes = [PTR, c.POINTER(SIZE)]
    lib.exr_fixed_text_regions.restype = regions
    lib.exr_fixed_text_find.argtypes = [PTR, c.c_char_p, SIZE, SIZE, PTR, PTR, PTR, PTR]
    lib.exr_fixed_text_select.argtypes = [PTR, SIZE, SIZE, PTR, PTR, PTR, PTR]
    lib.exr_free.argtypes, lib.exr_free.restype = [PTR], None
    reader.check(lib.exr_fixed_load_text(reader.doc, i, None, c.byref(layer), reader.err))
    try:
        address = lib.exr_fixed_text_string(layer, c.byref(n))
        text = c.string_at(address, n.value) if n.value else b''
        decoded = text.decode('utf8')
        p = lib.exr_fixed_text_regions(layer, c.byref(n))
        for j in range(n.value):
            r = p[j]
            if not (r.start < r.end <= len(text) and r.end-r.start <= 1048576):
                continue
            token = text[r.start:r.end]
            if token.decode('utf8').isspace() or b'\xef\xbf\xbd' in token:
                continue
            start, end, selected, count = SIZE(), SIZE(), regions(), SIZE()
            reader.check(lib.exr_fixed_text_find(layer, token, len(token), r.start, None,
                                                 c.byref(start), c.byref(end), reader.err))
            try:
                reader.check(lib.exr_fixed_text_select(layer, r.start, r.end, None,
                                                       c.byref(selected), c.byref(count), reader.err))
                exact = start.value == r.start and end.value == r.end
                same = any(x.start == r.start and x.end == r.end and list(x.quad) == list(r.quad)
                           for x in selected[:count.value]) if count.value else False
                return decoded, bool(exact and same and all(map(math.isfinite, r.quad)))
            finally:
                lib.exr_free(selected)
        return decoded, None
    finally:
        lib.exr_fixed_text_free(layer)


def worker(kind, channel, work, lib):
    os.chdir(work/'node')
    if kind == 'native':
        from run_native import Reader
        engine = Reader(lib)
    else:
        from reference_worker import Reference
        Reference.pdfium = kind == 'pdfium'
        engine = Reference(None)
    try:
        while (job := channel.recv()) is not None:
            doc, pages = job
            opened = False
            try:
                data = (work/'corpus'/doc['file']).read_bytes()
                if sha256(data).hexdigest() != doc['sha256']:
                    raise ValueError('digest mismatch')
                total = engine.open(data)
                opened = True
                if total != doc['pages']:
                    raise ValueError('page count')
                result = []
                for i in pages:
                    page = {}
                    try:
                        if kind == 'native':
                            page['text'], page['probe'] = probe(engine, i)
                        else:
                            page['text'] = engine.text(i)
                    except Exception as exc:
                        page['text_error'] = type(exc).__name__
                    try:
                        w, h, rgba = engine.render(i, 640, None)
                        if len(rgba) != 4*w*h or not (0 < w <= 4097 and 0 < h <= 16384):
                            raise ValueError('surface')
                        page['raster'] = (w,h,rgba)
                    except Exception as exc:
                        page['draw_error'] = type(exc).__name__
                    result.append(page)
            except Exception as exc:
                result = [{'open_error': type(exc).__name__} for i in pages]
            finally:
                if opened:
                    engine.close()
            channel.send(result)
    finally:
        engine.destroy()


def formula(text):
    return ''.join(ch for ch in text if unicodedata.category(ch) == 'Sm' or
                   0x370 <= ord(ch) <= 0x3ff or 0x1d400 <= ord(ch) <= 0x1d7ff or
                   0x2070 <= ord(ch) <= 0x209f)


def compare(a,b):
    import numpy as np
    metrics = {}
    if 'text' in a and 'text' in b:
        left, right = normalize(a['text']), normalize(b['text'])
        if max(len(left),len(right)) > 32768:
            metrics['over_text_budget'] = True
        else:
            for key, x, y in [('ordered',left,right),('symbols',formula(left),formula(right))]:
                if x or y:
                    metrics[key] = [distance(x,y), max(len(x),len(y))]
        if left != right:
            offset = next((i for i,(x,y) in enumerate(zip(left,right)) if x != y),min(len(left),len(right)))
            metrics['first_utf8_offset'] = len(left[:offset].encode())
    if 'raster' in a and 'raster' in b:
        if a['raster'][:2] != b['raster'][:2]:
            metrics['different_grid'] = True
        else:
            def array(page):
                w,h,rgba = page['raster']
                return np.frombuffer(rgba, dtype=np.uint8).reshape(h,w,4)
            score = visual(array(a),array(b))
            metrics['ssim'] = round(score['ssim'],8)
            metrics['mae'] = round(score['mae'],8)
    return metrics


def audit(work, lib, output):
    data = (ROOT/'docs/validation/blind-2/manifest.json').read_bytes()
    docs = [r for r in json.loads(data)['documents'] if r['split']=='diagnostic']
    if len(docs)!=1600:
        raise ValueError('Unexpected diagnostic split')
    workers = {}

    def stop(k):
        proc, conn = workers.pop(k)
        if proc.is_alive():
            try:
                conn.send(None)
            except OSError:
                pass
            proc.join(3)
        if proc.is_alive():
            proc.terminate()
        proc.join()
        conn.close()

    with output.open('x',encoding='utf8',newline='\n') as log:
        def emit(**row):
            print(json.dumps(row,separators=(',',':'),allow_nan=False),file=log,flush=True)
        emit(manifest=sha256(data).hexdigest(), library=sha256(lib.read_bytes()).hexdigest(),
             packages={k:md.version(k) for k in ['pypdfium2','PyMuPDF','numpy','Pillow']},
             width=640,scope='diagnostic',positions='first, middle floor(n/2), last; unique zero-based',
             engine_deadline_seconds=60)
        try:
            for index,doc in enumerate(docs):
                pages = sorted({0,doc['pages']//2,doc['pages']-1})
                if index % 100 == 0:
                    for k in list(workers):
                        stop(k)
                for k in ENGINES:
                    if k not in workers:
                        parent, child = mp.Pipe()
                        p = mp.Process(target=worker,args=(k,child,work,lib))
                        p.start()
                        child.close()
                        workers[k] = (p,parent)
                limit = monotonic()+60
                batch = {}
                for k in ENGINES:
                    try:
                        workers[k][1].send((doc,pages))
                    except OSError:
                        batch[k] = [{'worker_error':'send'} for i in pages]
                for k in ENGINES:
                    proc, conn = workers[k]
                    try:
                        if k in batch or not conn.poll(max(0,limit-monotonic())):
                            raise TimeoutError()
                        batch[k] = conn.recv()
                    except (OSError,EOFError) as exc:
                        batch[k] = [{'worker_error':type(exc).__name__} for i in pages]
                        stop(k)
                for j,i in enumerate(pages):
                    parts = {k:batch[k][j] for k in ENGINES}
                    pairs = {a+'-'+b:compare(parts[a],parts[b]) for a,b in PAIRS}
                    for item in parts.values():
                        text = item.pop('text',None)
                        surface = item.pop('raster',None)
                        if text is not None:
                            item.update(chars=len(text),replacements=text.count('\ufffd'),nul=text.count('\0'))
                        if surface is not None:
                            item['size'] = surface[:2]
                    emit(id=doc['id'],category=doc['category'],page=i+1,engines=parts,pairs=pairs)
        finally:
            for k in list(workers):
                stop(k)
        emit(end=True, documents=len(docs))


if __name__=='__main__':
    audit(*(Path(s).resolve() for s in sys.argv[1:]))
