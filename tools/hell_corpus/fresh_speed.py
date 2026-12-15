# SPDX-License-Identifier: MIT
"""Check paired control hashes and summarize SDK medians in milliseconds."""
import json
from pathlib import Path
from statistics import median
import sys

from grid_report import controls, MESH, CONSTANT, IDS, DESKTOP
from browser_report import stable, time_ms, check


def summary(folder):
    baseline = json.loads((folder/'before-node.json').read_bytes())
    refs = {r['id']:r for r in baseline['documents']}
    vectors = [k for k in refs if k.startswith('vectors-shadings/')]
    groups = {
        'gradients':[k for k in vectors if k.startswith(('vectors-shadings/axial-', 'vectors-shadings/radial-'))],
        'vectors':vectors, 'mesh':[MESH], 'constant':[CONSTANT],
        'colour':sorted(set(controls()) - set(IDS) - {'vectors-shadings'}),
    }
    check(len(refs)==56 and list(map(len,groups.values()))==[12,28,1,1,8], 'selection')
    out = {}
    for label in ['before-node','after-node','after-chrome','after-firefox']:
        data = json.loads((folder/(label+'.json')).read_bytes())
        run = data['run']
        rows = {r['id']:r for r in data['documents']}
        check(len(data['documents'])==56 and refs.keys()==rows.keys(),label)
        check(run['rounds']==5 and sorted(run['selection'])==sorted(controls()),label)
        desktop = label.endswith('node')
        if desktop:
            for key in ['node_sha256','manifest_sha256','native_sha256','pdfjs_zip_sha256','idle_percent']:
                check(run[key]==baseline['run'][key],key)
            candidate = run['wasm_sha256']
        else:
            check(run['wasm']==candidate and label=='after-'+run['browser'],label)
        out[label] = {}
        for engine in (DESKTOP if desktop else ['direct','worker','pdfjs']):
            samples = {}
            for k,row in rows.items():
                item = row[engine]
                check(row['sha256']==refs[k]['sha256'] and len(item['timings'])==5,k)
                if desktop:
                    check(item['rendered'] and item['text_ok'] and not item.get('errors'),k)
                    samples[k] = median(o+r for o,r in item['timings'])
                else:
                    check(stable(row,engine),k)
                    samples[k] = time_ms(item)
                if desktop or engine!='pdfjs':
                    for channel in ('text','rgba'):
                        key = channel+'_sha256'
                        check(item[key if desktop else channel]==refs[k][engine if desktop else 'wasm'][key],
                              f'{label} / {engine} / {k} / {channel}')
            out[label][engine] = {name:round(median(samples[k] for k in ids),4) for name,ids in groups.items()}
    return out


if __name__=='__main__':
    print(json.dumps(summary(Path(sys.argv[1])),indent=2))
