# SPDX-License-Identifier: MIT
"""Audit the new all-page census. Do not select individual holdout failures."""
import json
from collections import Counter
from hashlib import sha256
from pathlib import Path
from statistics import median
from math import ceil
from argparse import ArgumentParser


def summarize(pairs):
    totals = Counter()
    times = []
    for doc, row in pairs:
        n = doc['pages']
        totals['documents'] += 1
        totals['expected_pages'] += n
        totals['opened'] += bool(row.get('opened'))
        totals['complete_render'] += bool(row.get('rendered') and row.get('draws') == n)
        totals['complete_text'] += bool(row.get('count_match') and row.get('texts') == n)
        totals['complete_both'] += bool(row.get('rendered') and row.get('texts') == n
                                        and row.get('draws') == n and not row.get('failed'))
        totals['pages_drawn'] += row.get('draws', 0)
        totals['pages_extracted'] += row.get('texts', 0)
        totals['white_pages'] += len(row.get('white_pages', []))
        totals['timeouts'] += row.get('error') == 'TimeoutError'
        totals['replacements_observed'] += row.get('replacement', 0)
        totals['documents_with_replacements'] += bool(row.get('replacement'))
        times.append(row['elapsed_ms'])
    return dict(totals, attempt_median_ms=round(median(times), 2),
                attempt_p95_ms=sorted(times)[ceil(.95*len(times))-1])


def review(folder):
    manifest = (folder/'manifest.json').read_bytes()
    raw = (folder/'native-all.jsonl').read_bytes()
    meta, *rows, end = map(json.loads, raw.splitlines())
    if (not end.get('end') or meta.get('scope') != 'blind-2' or not meta.get('all_pages')
            or (meta['lanes'], meta['width'], meta['timeout_s']) != (3, 640, 30)
            or meta['files']['manifest.json'] != sha256(manifest).hexdigest()):
        raise ValueError('Run does not match the frozen protocol')
    source = json.loads(manifest)
    expected = {d['id']: d for d in source['documents']}
    if (len(rows) != 2000 or len(expected) != 2000 or expected.keys() != {r['id'] for r in rows}
            or Counter(d['category'] for d in expected.values()) != source['goals']):
        raise ValueError('Incomplete cohort')
    pairs = [(expected[r['id']], r) for r in rows]
    for d, r in pairs:
        if d['split'] != r['split'] or r.get('error') == 'input mismatch':
            raise ValueError('Split or input mismatch')
    splits = {key: summarize([(d,r) for d,r in pairs if d['split'] == key])
              for key in ('diagnostic', 'holdout')}
    if [s['documents'] for s in splits.values()] != [1600, 400]:
        raise ValueError('Wrong split')
    return dict(engine=meta['engine_source'], run_sha256=sha256(raw).hexdigest(),
                manifest_sha256=sha256(manifest).hexdigest(), all=summarize(pairs), **splits,
                categories={key: summarize([(d,r) for d,r in pairs if d['category'] == key])
                            for key in sorted(source['goals'])})


if __name__ == '__main__':
    parser = ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    print(json.dumps(review(parser.parse_args().folder), indent=2))
