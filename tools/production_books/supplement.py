# SPDX-License-Identifier: MIT
"""Append 124 editions without modifying the original EPUB register."""
import json
from pathlib import Path
import subprocess
import sys
import zipfile

from collect import digest, structure

ROOT = Path(__file__).resolve().parents[2]/'docs/validation/books'
COMMIT = '9db99ddbdd7d2a443eb215fdb8dc218231c2c86d'
ZIP = 'b468c257d65578893fc15652d52466e3e9a2d3f179662cf2cff478e32f2ff7dc'
SAMPLES = ['kusamakura-japanese-vertical-writing', 'jlreq-in-japanese', 'jlreq-in-english',
           'accessible_epub_3', 'linear-algebra', 'epub30-spec', 'WCAG', 'childrens-literature']


def fetch(path, url):
    if not path.exists():
        subprocess.run(['curl','-fsSL','--retry','2',url,'-o',str(path)],check=True)
    return path.read_bytes()


def candidates(work):
    for name in SAMPLES:
        url = 'https://github.com/IDPF/epub3-samples/releases/download/20230704/'+name+'.epub'
        yield 'idpf', url, fetch(work/(name+'.epub'),url), 'IDPF reading system test samples, local use only'
    path = work/'litra.zip'
    if digest(fetch(path, 'https://codeload.github.com/iveezor/litra-books/zip/'+COMMIT)) != ZIP:
        raise ValueError('Unexpected mirror archive')
    with zipfile.ZipFile(path) as archive:
        for member in sorted(archive.namelist()):
            name = member.split('/',1)[-1]
            if name.endswith('.epub') and name[:-5].isdigit():
                yield ('litra','https://github.com/iveezor/litra-books/blob/'+COMMIT+'/'+name,
                       archive.read(member),'US public domain per Litra mirror README, unmodified local reading')


def collect(work):
    original = json.loads((ROOT/'manifest.json').read_bytes())['documents']
    if len(original)!=376:
        raise ValueError('Unexpected base')
    seen = {r.get(k) for r in original for k in ('sha256','text_fingerprint')}
    additions = []
    for group,url,data,basis in candidates(work):
        info = structure(data)
        key = digest(data)
        fp = info['text_fingerprint']
        if not fp or fp in seen or key in seen:
            continue
        seen.update([key,fp])
        name = f'{group}-{377+len(additions):04}.epub'
        target = work/'epub'/name
        if target.exists() and digest(target.read_bytes())!=key:
            raise ValueError(name)
        if not target.exists():
            target.write_bytes(data)
        additions.append(dict(file=name,group=group,source=url,basis=basis,sha256=key,bytes=len(data),**info))
        if len(additions)==124:
            break
    if len(additions)!=124:
        raise ValueError('Short collection')
    return dict(acquisition_date='2026-12-15', selection='Listed IDPF samples then sorted numeric Litra filenames',
                documents=additions)


if __name__=='__main__':
    result = collect(Path(sys.argv[1]))
    path = ROOT/'supplement.json'
    if path.exists():
        if json.loads(path.read_bytes())!=result:
            sys.exit('Frozen supplement mismatch')
    else:
        path.write_text(json.dumps(result,ensure_ascii=False,indent=2)+'\n',encoding='utf8',newline='\n')
    print(len(result['documents']), 'additional editions')
