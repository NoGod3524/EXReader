#!/usr/bin/env python3
"""Paired cold render of one page per fresh process, two or more DLLs (stdlib only).

Each sample: new process -> open -> render --page once (cold, timed) and --warm more times.
Libraries alternate ABAB/BABA within each idle-gated run. Pixels must match across libraries.

  python -X utf8 tools/bench_cold_page.py --library old.dll --library new.dll \
      --case scan-20=scan-20.pdf@20 --case multi-image-8=multi-image-8.pdf@8 --width 1019 --runs 7 --out out.json
"""
# SPDX-License-Identifier: MIT
import argparse
import json
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bench_firstscreen import gate, run_child, sha256, write  # noqa: E402


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--library', type=Path, action='append', required=True)
    ap.add_argument('--case', action='append', required=True, help='label=<pdf>@<page>')
    ap.add_argument('--width', type=int, required=True)
    ap.add_argument('--runs', type=int, default=7)
    ap.add_argument('--warm', type=int, default=1)
    ap.add_argument('--idle-threshold', type=float, default=15.0)
    ap.add_argument('--idle-timeout', type=float, default=900.0)
    ap.add_argument('--out', type=Path, required=True)
    args = ap.parse_args()
    libraries = [p.resolve() for p in args.library]
    report = {'libraries': [{'path': str(p), 'sha256': sha256(p)} for p in libraries], 'cases': {}}
    for spec in args.case:
        label, rest = spec.split('=', 1)
        path, page = rest.rsplit('@', 1)
        pdf, page = Path(path).resolve(), int(page)
        runs = [[] for _ in libraries]
        gates = []
        for run in range(args.runs):
            gates.append(gate(args.idle_threshold, args.idle_timeout))
            order = list(range(len(libraries)))
            for index in (order if run % 2 == 0 else order[::-1]):
                runs[index].append(run_child(libraries[index], pdf, args.width, page=page, warm=args.warm))
        digests = {r['rgba_sha256'] for rows in runs for r in rows}
        cold = [statistics.median(r['first_render_ms'] for r in rows) for rows in runs]
        report['cases'][label] = {
            'pdf_sha256': sha256(pdf), 'idle_cpu': gates, 'page': page, 'width': args.width,
            'pixels_identical': len(digests) == 1,
            'cold_median_ms': [round(v, 3) for v in cold],
            'warm_median_ms': [round(statistics.median(w for r in rows for w in r['warm_render_ms']), 3) if args.warm else None
                               for rows in runs],
            # Same run, same idle gate: later library minus the first.
            'paired_cold_delta_ms': [round(statistics.median(b['first_render_ms'] - a['first_render_ms']
                                                             for a, b in zip(runs[0], rows)), 3) for rows in runs[1:]],
            'runs': runs,
        }
        print(f'{label:>16} cold ' + '  '.join(f'{v:8.3f}' for v in cold) +
              f'  pixels {"same" if len(digests) == 1 else "DIFFER"}', flush=True)
    write(args.out, report)


if __name__ == '__main__':
    main()
