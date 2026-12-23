# SPDX-License-Identifier: MIT
"""Summarize the fixed diagnostic grid, retaining absent and incompatible pairs."""
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
from statistics import mean, median
import sys


def paired(rows, key):
    pairs = [r['pairs'][key] for r in rows]
    metrics = {}
    for metric in ('ordered','symbols'):
        sample = [pair[metric] for pair in pairs if metric in pair]
        edits = sum(x for x,n in sample)
        length = sum(n for x,n in sample)
        metrics[metric] = dict(nonempty_pairs=len(sample), exact=sum(x==0 for x,n in sample),
                               edits=edits, total=length,
                               similarity=round(1-edits/length,6) if length else None)
    images = [p for p in pairs if 'ssim' in p]
    metrics['visual'] = dict(same_grid=len(images),
                             different_grid=sum(p.get('different_grid',False) for p in pairs),
                             mean_ssim=round(mean(p['ssim'] for p in images),6) if images else None,
                             median_ssim=round(median(p['ssim'] for p in images),6) if images else None,
                             mean_mae=round(mean(p['mae'] for p in images),6) if images else None)
    metrics['over_text_budget'] = sum(p.get('over_text_budget',False) for p in pairs)
    return metrics


def summarize(folder):
    source = (folder/'manifest.json').read_bytes()
    manifest = json.loads(source)
    raw = (folder/'fidelity.jsonl').read_bytes()
    head,*rows,end = map(json.loads,raw.splitlines())
    with (folder/'native-all.jsonl').open(encoding='utf8') as stream:
        census = json.loads(next(stream))
    if (head['library'] != census['files']['libexreader.dll'] or head['scope'] != 'diagnostic'
            or head['width'] != census['width'] or head['engine_deadline_seconds'] != 60):
        raise ValueError('Unexpected engine or settings')
    docs = [d for d in manifest['documents'] if d['split']=='diagnostic']
    expected = [(d['id'],i+1,d['category']) for d in docs
                for i in sorted({0,d['pages']//2,d['pages']-1})]
    if (end!={'end':True,'documents':1600} or head['manifest']!=sha256(source).hexdigest()
            or expected!=[(r['id'],r['page'],r['category']) for r in rows]):
        raise ValueError('Incomplete or unexpected page sample')
    result = dict(documents=len(docs),pages=len(rows),sha256=sha256(raw).hexdigest())
    result['engines'] = {}
    for name in ('native','pdfium','mupdf'):
        data = [r['engines'][name] for r in rows]
        result['engines'][name] = dict(
            text=sum('chars' in r for r in data),draw=sum('size' in r for r in data),
            errors=Counter(k for r in data for k in r if k.endswith('_error')),
            replacements=sum(r.get('replacements',0) for r in data),
            nul=sum(r.get('nul',0) for r in data))
    probes = Counter(r['engines']['native'].get('probe') for r in rows)
    result['selection'] = dict(passed=probes[True],failed=probes[False],unavailable=probes[None])
    result['comparisons'] = {k:paired(rows,k) for k in ('native-pdfium','native-mupdf','pdfium-mupdf')}
    result['reference_consensus'] = {}
    for name in ('ordered','symbols'):
        pairs = [r['pairs'] for r in rows if r['pairs']['pdfium-mupdf'].get(name,[1])[0]==0
                 and name in r['pairs']['native-mupdf'] and name in r['pairs']['native-pdfium']]
        result['reference_consensus'][name] = dict(
            reference_exact=len(pairs), native_agrees=sum(p['native-mupdf'][name][0]==0 for p in pairs))
    return result


if __name__=='__main__':
    print(json.dumps(summarize(Path(sys.argv[1])),indent=2))
