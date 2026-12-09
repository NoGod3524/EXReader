import hashlib
import json
import sys
import tempfile
import unittest
import zlib
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import bench_engine
import benchmark_pdf_rect
import summarize_image_profile


class BenchEngineTest(unittest.TestCase):
    def test_idle_gate_precedes_each_capture_and_fails_closed(self):
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / 'bench.json'
            args = ['bench_engine.py', '--library', 'unused.dll', '--input', 'unused.pdf',
                    '--expect-pages', '1', '--widths', '1200', '--repeat', '2',
                    '--out', str(path)]
            samples = iter([(3, 5, 1), (5, 9, 3)])

            def capture(_, library, input_pdf, pages, widths, runs, directory):
                p50, p95, first = next(samples)
                directory.mkdir(parents=True, exist_ok=True)
                (directory / '1200.json').write_text(json.dumps({
                    'p50_ms': p50, 'p95_ms': p95, 'open_ms': 0.1,
                    'pages': [{'p50_ms': p50, 'first_render_ms': first}],
                }), encoding='utf-8')

            sequence = []

            def gate(*_):
                value = [4.0, None][len(sequence)]
                sequence.append(value)
                return value

            with patch.object(sys, 'argv', args), patch.object(bench_engine, 'wait_idle', side_effect=gate), \
                    patch.object(bench_engine, 'cpu_times', side_effect=[(0, 0), (80, 100)], create=True), \
                    patch.object(bench_engine, 'run_capture', side_effect=capture) as run:
                with self.assertRaisesRegex(SystemExit, 'CPU'):
                    bench_engine.main()
                self.assertEqual(run.call_count, 1)
                self.assertEqual(sequence, [4.0, None])
                self.assertFalse(path.exists())

            samples = iter([(3, 5, 1), (5, 9, 3)])
            with patch.object(sys, 'argv', args), patch.object(bench_engine, 'wait_idle', side_effect=[9.0, 4.0]), \
                    patch.object(bench_engine, 'cpu_times', side_effect=[(0, 0), (70, 100), (70, 100), (145, 200)], create=True), \
                    patch.object(bench_engine, 'run_capture', side_effect=capture):
                bench_engine.main()

            row = json.loads(path.read_text(encoding='utf-8'))['widths']['1200']
            self.assertEqual(row['p50_ms_median'], 4)
            self.assertEqual(row['p95_ms_median'], 7)
            self.assertEqual(row['first_page_render_ms_median'], 2)
            self.assertEqual([r['pre_cpu_percent'] for r in row['repeats']], [9, 4])
            self.assertEqual([r['capture_cpu_percent'] for r in row['repeats']], [30, 25])
            baseline = path.parent / row['repeats'][0]['capture_dir'] / '1200.json'
            for name in ('candidate.json', 'bench.json'):
                args[-1] = str(path.with_name(name))
                samples = iter([(7, 9, 2), (8, 10, 3)])
                with patch.object(sys, 'argv', args), patch.object(bench_engine, 'wait_idle', return_value=0), \
                        patch.object(bench_engine, 'cpu_times', side_effect=[(0, 0), (1, 2)] * 2), \
                        patch.object(bench_engine, 'run_capture', side_effect=capture):
                    bench_engine.main()
                self.assertEqual(json.loads(baseline.read_text())['p50_ms'], 3)
                current = json.loads(Path(args[-1]).read_text())['widths']['1200']['repeats'][0]
                self.assertEqual(json.loads((path.parent / current['capture_dir'] / '1200.json').read_text())['p50_ms'], 7)

    def test_profile_summary_includes_fast_and_legacy_draws(self):
        with tempfile.TemporaryDirectory() as scratch:
            csv_path, report = Path(scratch)/'profile.csv', Path(scratch)/'report.json'
            # The original 22-field schema represents a sampled, generic draw.
            legacy = [32, 2, 2, 0, 0, 0, 0, 0, 100, 1, 4, 12, 0, 0, 2, 50, 10**9, 0, 0, 0, 0, 0]
            fast = [32, 4, 4, 0, 1, 0, 0, 0, 300, 0, 0, 0, 0, 0, 0, 10, 10**9, 0, 0, 4, 4, 0, 5]
            for rows in ([legacy, fast], [fast]):
                csv_path.write_text(''.join(','.join(map(str, row)) + '\n' for row in rows))
                with patch.object(sys, 'argv', ['summary', str(csv_path), str(report)]), redirect_stdout(StringIO()):
                    summarize_image_profile.main()
                summary = json.loads(report.read_text())['32']
                self.assertEqual(summary['dispatch_draws']['solid_mask'], 1)
                sampled = len(rows) == 2
                if sampled:
                    self.assertEqual(summary['dispatch_draws']['unrecorded'], 1)
                self.assertEqual(summary['covered_destination_pixels'], 400 if sampled else 300)
                self.assertEqual(summary['stage_profiled_destination_pixels'], 100 if sampled else 0)
                self.assertEqual(summary['stages']['source_sample']['raw_ns_per_pixel'], 12 if sampled else None)

    def test_pixel_compare_requires_every_declared_page(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            before, after = root/'before', root/'after'
            pixel = bytes([15, 30, 45, 255])
            pages = [{'page': n, 'dimensions': [1, 1], 'rgba_sha256': hashlib.sha256(pixel).hexdigest()} for n in (1, 2)]
            def capture(directory, records, count=2, widths=None):
                summary = {'input_sha256': 'fixture', 'widths': [1] if widths is None else widths,
                           'results': {'1': {'page_count': count, 'pages': records}}}
                (directory/'summary.json').write_text(json.dumps(summary), encoding='utf-8')
            for directory in (before, after):
                directory.mkdir()
                for n in (1, 2):
                    (directory/f'1-page-{n:03}.rgba.zlib').write_bytes(zlib.compress(pixel))
                capture(directory, pages)
            args = SimpleNamespace(before=before, after=after, output=root)
            self.assertEqual(benchmark_pdf_rect.compare(args), 0)
            self.assertEqual(json.loads((root/'diff.json').read_text())['compared_pixels'], 2)
            for left, right in ((pages, pages[:1]), (pages[:1], pages[:1]), ([], []),
                                ([pages[0]]*2, [pages[0]]*2), (pages[::-1], pages[::-1])):
                capture(before, left)
                capture(after, right)
                with self.assertRaises(ValueError):
                    benchmark_pdf_rect.compare(args)
            for widths, count in (([1], 0), ([], 2), ([1, 1], 2)):
                for directory in (before, after):
                    capture(directory, [], count, widths)
                with self.assertRaises(ValueError):
                    benchmark_pdf_rect.compare(args)


if __name__ == '__main__':
    unittest.main()
