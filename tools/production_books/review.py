# SPDX-License-Identifier: MIT
"""Offline verification of import coverage, reader timing and position probes."""
import json
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parents[2]/'docs/validation/books'
RUN = ROOT/'run-500'


def require(ok, message):
    if not ok:
        raise ValueError(message)


def records(name):
    return list(map(json.loads,(RUN/(name+'.jsonl')).read_bytes().splitlines()))


def review():
    docs = [r for name in ['manifest','supplement']
            for r in json.loads((ROOT/(name+'.json')).read_bytes())['documents']]
    require(len(docs)==len({r['sha256'] for r in docs})==500, 'Input coverage')
    result = records('dart')
    require([r['file'] for r in result[6:8]]==['float-ruby.epub','float-vertical-rl.epub'],'Controls')
    rows = result[8:]
    for doc,row in zip(docs,rows,strict=True):
        require(row['file']==doc['file'] and ('failure' in row or row['bytes']==doc['bytes']),doc['file'])
    imported = [r for r in rows if r.get('characters',0)>0]
    positions = {}
    for name in ['defaults','restore']:
        *checks,summary = records(name)
        require(len({r['part'] for r in checks})==len(checks)==summary['verified']>0,name)
        require(sum(r['before']!=r['after'] for r in checks)==summary['moved'],name)
        positions[name] = [(r['part'],r['offset']) for r in checks]
    require(positions['defaults']==positions['restore'],'Offset changed')
    browser = json.loads((RUN/'reader.json').read_bytes())['times_ms']
    require(len(browser)==5 and all(r['inputs']==browser[0]['inputs'] for r in browser),'Browser sample')
    return dict(imported=len(imported), failures=[r for r in rows if not r.get('characters')],
                replacements=sum(r['replacement'] for r in imported),peak_bytes=max(r['peak'] for r in imported),
                median_import_us=median(r['us'] for r in imported),
                restored=len(positions['restore']),vertical=json.loads((RUN/'vertical.json').read_bytes()),
                browser_ms={k:round(median(r[k] for r in browser),2) for k in ('first','next')})


if __name__=='__main__':
    print(json.dumps(review(),indent=2))
