#!/usr/bin/env python3
"""Replay the reading audit in A, B, B, A order with two prebuilt SDKs."""
# SPDX-License-Identifier: MIT
import argparse
import ctypes
import os
from pathlib import Path
import subprocess
import sys

from generate_render_audit_fixtures import pdf


def pin(cpu):
    if os.name == 'nt':
        kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        if cpu >= ctypes.sizeof(ctypes.c_size_t) * 8:
            raise ValueError('CPU index exceeds the affinity mask')
        if not kernel.SetProcessAffinityMask(ctypes.c_void_p(-1), ctypes.c_size_t(1 << cpu)):
            raise ctypes.WinError(ctypes.get_last_error())
    elif hasattr(os, 'sched_setaffinity'):
        os.sched_setaffinity(0, {cpu})
    else:
        raise ValueError('CPU affinity is unavailable on this platform')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', nargs=2, required=True, type=Path, metavar=('LIBRARY', 'PAGER'))
    parser.add_argument('--candidate', nargs=2, required=True, type=Path, metavar=('LIBRARY', 'PAGER'))
    parser.add_argument('--output', required=True, type=Path, help='a new or empty results directory')
    parser.add_argument('--cpu', type=int, help='pin the driver and its children to this logical CPU')
    args = parser.parse_args()
    if args.cpu is not None:
        if args.cpu < 0:
            parser.error('CPU index must be nonnegative')
        pin(args.cpu)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if any(output.iterdir()):
        parser.error('results directory must be empty')
    tools = Path(__file__).resolve().parent
    fixtures = tools.parent / 'tests/fixtures'
    content = output / 'content.pdf'
    pdf(content, b'%' + b'X' * (16 * 1024 * 1024) + b'\n0 0 64 96 re f', b'null')
    for tag, pair in [('A1', args.baseline), ('B1', args.candidate),
                      ('B2', args.candidate), ('A2', args.baseline)]:
        library, pager = (p.resolve(strict=True) for p in pair)
        folder = output / tag
        folder.mkdir()
        def run(log, script, *params):
            with (folder / log).open('wb') as f:
                subprocess.run([sys.executable, tools / script, *map(str, params)], stdout=f, check=True)
            print(tag, log, flush=True)
        for case in ('ascii', 'mixed', 'media', 'selection'):
            run(case + '.json', 'benchmark_reading_paths.py', library, case)
        run('pdf.log', 'benchmark_pdf_blend.py', library, fixtures / 'pdf-blend', folder / 'blend',
            '--case', 'flat', '--case', 'groups', '--scale', 2, '--runs', 3, '--repaints', 12)
        run('stream.log', 'benchmark_pdf_rect.py', 'capture', '--library', library, '--input', content,
            '--expect-pages', 1, '--widths', 128, '--runs', 21, '--output', folder / 'stream')
        run('reflow.log', 'run_benchmarks.py', pager, fixtures / 'fonts/primary.ttf', folder / 'reflow',
            '--paging', '--runs', 5, '--short-bytes', 16384, '--long-bytes', 262144,
            '--parts', 16, '--part-bytes', 32768, '--max-pages', 8)
        run('deck.log', 'benchmark_pdf_rect.py', 'capture', '--library', library,
            '--input', fixtures / 'pdf-large/real-mixed-120.pdf', '--expect-pages', 120,
            '--widths', 600, '--runs', 5, '--output', folder / 'deck')


if __name__ == '__main__':
    main()
