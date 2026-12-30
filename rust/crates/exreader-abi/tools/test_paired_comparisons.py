# SPDX-License-Identifier: MIT
"""Paired SDK comparisons must distinguish speed from output equivalence."""

from contextlib import ExitStack
from pathlib import Path
import struct
import sys
import unittest
from unittest.mock import patch
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import benchmark_pdf as pdf
import benchmark_reflow as reflow
import benchmark_text_render as text
import compare_glyphs as glyphs
import compare_shaping as shaping


LIBS = (Path('reference'), Path('candidate'))


class TextComparison(unittest.TestCase):
    def test_only_positions_allow_rounding(self):
        reference = (0, [(0, 3, 27, 0., 0., 0., 0., 1)])
        for i, field in enumerate(shaping.FIELDS):
            row = list(reference[1][0])
            if 3 <= i < 7:
                row[i] = shaping.TOLERANCE
                self.assertIsNone(shaping.difference(reference, (0, [row])))
                row[i] *= 2
            else:
                row[i] += 1
            with self.subTest(field=field):
                self.assertEqual(shaping.difference(reference, (0, [row]))[0], field)
        self.assertEqual(shaping.difference(reference, (0, []))[0], 'count')
        self.assertEqual(shaping.difference((6, []), (1, []))[0], 'status')

    def test_axes_are_shared_by_shaping_and_glyph_rendering(self):
        axes = set(shaping.instances('variable.ttf'))
        self.assertIn((('wght', 900), ('wdth', 50)), axes)
        self.assertIn((('wdth', 62.5),), axes)
        self.assertEqual(set(shaping.instances('colrv1-var.ttf')),
                         {ax for ax in axes if len(ax) == 1 and ax[0][0] == 'wght'})
        self.assertEqual(list(shaping.instances('bitmap.ttf')), [])
        for name, _, _ in shaping.LOCAL_VARIABLE:
            self.assertIn((('wght', 560),), set(shaping.instances(name)))
        with patch.object(shaping, 'Engine') as engine:
            engine.return_value.call.return_value = 0
            with ExitStack() as stack:
                glyphs.client(stack, LIBS[0], b'font', (('wght', 700), ('wdth', 75)))
            engine.assert_called_once_with(LIBS[0], [(b'font', 0)],
                                           [(0, 0x77676874, 700), (0, 0x77647468, 75)])

    def test_pixel_counts_and_errors_are_disjoint(self):
        a, b = bytes(8), bytes([1, 3, 0, 8, 0, 0, 0, 0])
        frames = [(0, a), (0, b), (6, None), (6, None),
                  (0, a), (0, a), (0, a), (1, None)]
        with patch.object(glyphs, 'client', return_value=()), \
                patch.object(glyphs, 'frame', side_effect=frames):
            report = glyphs.compare(LIBS, b'font', range(4), glyphs.VIEWS[:1])
        self.assertEqual(report['totals'], dict(pixel_diff=1, agreed_errors=1,
                                                identical=1, different_errors=1))
        diff, error = report['differences']
        self.assertEqual((diff['pixels'], diff['max_error']), (1, 8))
        self.assertEqual((error['reference'], error['candidate']), (0, 1))

    def test_variable_text_trials_include_short_and_repeated_use(self):
        trials = dict(text.trials(Path('fonts'), True))
        self.assertEqual(len(trials), len(shaping.LOCAL_VARIABLE))
        for path, cases in trials.items():
            self.assertEqual({len(set(value)) for _, value, _, _ in cases}, {1, 16, 64})
            axes = {coords for _, _, _, coords in cases}
            self.assertIn((), axes)
            self.assertIn((('wght', 560),), axes)
            self.assertEqual(len(cases), len({name for name, *_ in cases}), path)
        self.assertEqual(sum(len(cases) for _, cases in text.trials(None, False)), 6)

    def test_blank_pages_or_changing_results_cannot_win(self):
        with patch.object(text, 'render_once', return_value=(4, 2, b'\xff' * 4)):
            with self.assertRaisesRegex(RuntimeError, 'Blank'):
                text.compare(LIBS, b'font', b'epub', 3, 1)
        rows = [(4, 2, bytes(4))] * 2 + [(1, 1, bytes([0, 0, 0, 1]))]
        with patch.object(text, 'render_once', side_effect=rows):
            with self.assertRaisesRegex(RuntimeError, 'changed'):
                text.compare(LIBS, b'font', b'epub', 3, 1)

    def test_different_frames_have_no_speed_ratio(self):
        def run(path, *_):
            if path == LIBS[0]:
                return 8, 5, bytes(4)
            return 2, 1, bytes([0, 2, 3, 4])

        with patch.object(text, 'render_once', side_effect=run):
            row = text.compare(LIBS, b'font', b'epub', 3, 2)
        self.assertFalse(row['same_pixels'])
        self.assertEqual((row['different_pixels'], row['max_channel_delta']), (1, 4))
        self.assertIsNone(row['first_ratio'])
        self.assertIsNone(row['repeat_ratio'])


class TimingComparison(unittest.TestCase):
    def test_equal_page_counts_do_not_prove_matching_boundaries(self):
        def read(path, *_):
            return dict(pages=3, page_records=path.name), 1, 2

        with patch.object(reflow, 'read_once', side_effect=read):
            row = reflow.compare(LIBS, b'epub', None, 3)
        self.assertFalse(row['same_pagination'])
        self.assertIsNone(row['total_ratio'])

    def test_shared_pdf_contains_one_stream_at_every_page_count(self):
        samples = list(pdf.inputs(False, True))
        self.assertEqual([s[0] for s in samples], ['shared-16', 'shared-128', 'shared-512'])
        for key, data, scale, pages, revisits in samples:
            count = int(key.split('-')[-1])
            self.assertEqual((scale, pages, revisits), (1., [0, count // 2, count - 1], [0]))
            self.assertEqual(data.count(b'/Contents 3 0 R'), count)
            self.assertEqual(data.count(b'\nstream\n'), 1)
            self.assertEqual(len(data.split(b'\nstream\n')[1].split(b'\nendstream')[0]), 1 << 20)
            offset = int(data.split(b'startxref\n')[1].splitlines()[0])
            self.assertEqual(data[offset:offset + 5], b'xref\n')
            rows = data[offset:].splitlines()[3:count + 6]
            self.assertEqual(len(rows), count + 3)
            for i, row in enumerate(rows, 1):
                self.assertTrue(data.startswith(f'{i} 0 obj\n'.encode(), int(row[:10])))

    def test_object_stream_index_covers_each_page_once(self):
        samples = list(pdf.inputs(False, False, True))
        self.assertEqual([s[0] for s in samples],
                         ['objects-16', 'objects-128', 'objects-512', 'objects-2048'])
        for name, data, _, pages, _ in samples:
            count = int(name.split('-')[1])
            offset = int(data.split(b'startxref\n')[1].splitlines()[0])
            self.assertTrue(data.startswith(b'5 0 obj\n', offset))
            rows = data[offset:].split(b'\nstream\n', 1)[1][:(count + 6) * 7]
            index = list(struct.iter_unpack('>BIH', rows))
            self.assertEqual(index[6:], [(2, 4, i) for i in range(count)])
            stream = data[index[4][1]:offset].split(b'\nstream\n', 1)[1]
            decoded = zlib.decompress(stream)
            first = decoded.index(b'<<')
            header = list(map(int, decoded[:first].split()))
            self.assertEqual(header[::2], list(range(6, count + 6)))
            for i in pages:
                start = first + header[2 * i + 1]
                self.assertTrue(decoded.startswith(b'<< /Type /Page ', start))
                self.assertIn(f'/MediaBox [0 0 {64 + i % 7} 64]'.encode(),
                              decoded[start:].splitlines()[0])

    def test_pdf_warmup_and_revisits_do_not_affect_new_page_time(self):
        calls = []

        def measure(path, *_):
            calls.append(path)
            times = [90, 4, 6, 1] if len(calls) > 2 else [1000] * 4
            return {0: 'page'}, 0.5, times

        with patch.object(pdf, 'measure', side_effect=measure):
            row = pdf.compare(LIBS, b'pdf', 1., [0, 1, 2], [1], 3)
        self.assertTrue(row['same_pixels'])
        self.assertEqual(calls, list(LIBS + LIBS[::-1]) * 2)
        for name in ('reference', 'candidate'):
            side = row[name]
            self.assertEqual((side['first_ms'], side['new_page_ms'], side['return_ms']),
                             (90, 5, 1))


if __name__ == '__main__':
    unittest.main()
