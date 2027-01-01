# SPDX-License-Identifier: MIT
"""Proof that a partial or rescaled raster set cannot appear as an exact match."""
from hashlib import sha256
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from metrics import capture
from wild_fetch import restore
from wild_three import ENGINES, PAIRS, compare_raw, full_rows, pair, select_pages, summary


class ThreeReaders(unittest.TestCase):
    def test_uses_all_pages_in_both_manifests(self):
        rows = full_rows()
        self.assertEqual(len(rows), 1000)
        self.assertEqual(sum(r["pages"] for r in rows), 13550)
        self.assertEqual([sum(r["pages"] for r in rows if r["cohort"] == n) for n in (1, 2)],
                         [6729, 6821])
        self.assertTrue(all("indices" not in r and r["width"] == 640 for r in rows))

    def test_raw_utf8_is_independent_of_normalized_text_and_page_hash_reuse(self):
        row = {f"{x}_vs_{y}": {"text_diffs": []} for x, y in PAIRS}
        for engine in ENGINES:
            text = "á" if engine == "rust" else "a\u0301"
            row[engine] = {"utf8": [sha256(s.encode()).hexdigest() for s in ["", text]]}
        compare_raw(row, [0, 5])
        self.assertEqual(row["rust_vs_native"]["raw_diffs"], [6])
        self.assertEqual(row["rust_vs_pdfjs"]["raw_diffs"], [6])
        self.assertEqual(row["native_vs_pdfjs"]["raw_diffs"], [])
        self.assertEqual(row["rust_vs_native"]["text_diffs"], [])
        self.assertNotIn("utf8", row["native"])
        missing = dict(rust={}, native={}, pdfjs={})
        compare_raw(missing, None)
        self.assertNotIn("rust_vs_native", missing)

    def test_zoom_selection_retains_one_based_page_numbers_and_geometry(self):
        source = dict(id="form", width=640, pages=5)
        row, = select_pages([source], {"form": [5, 3]}, 2048)
        self.assertEqual(row, dict(id="form", width=2048, pages=5, indices=[2, 4]))
        self.assertEqual(source, dict(id="form", width=640, pages=5))
        for bad in [[], {}, {"missing": [1]}, {"form": [True]}, {"form": [2, 2]},
                    {"form": []}, {"form": [0]}, {"form": [6]}, {"form": "3"}]:
            with self.assertRaises(ValueError):
                select_pages([source], bad, 2048)
        left = dict(width=50, height=80, hash="a")
        right = dict(left, width=51, hash="b")
        a = ({}, ["foo", "a"], {0: left, 1: left})
        b = ({}, ["foo", "b"], {0: left, 1: right})
        score = pair(a, b, None, None, row["indices"])
        self.assertEqual(score["worst_page"], 3)
        self.assertEqual(score["text_diffs"], [5])
        self.assertEqual(score["size_diffs"], [[5, [50, 80], [51, 80]]])

    def test_zoom_regions_use_scaled_page_coordinates(self):
        source = dict(id="image", pages=17)
        focus = {"image": [14]}
        row, = select_pages([source], focus, 6000, [2360, 1523, 1279, 1197])
        self.assertEqual(row["indices"], [13])
        self.assertEqual(row["region"], dict(x=2360, y=1523, w=1279, h=1197))
        self.assertEqual(row["width"], 6000)
        for invalid in [None, [0, 0, 0, 20], [-1, 0, 5, 5], [5600, 1200, 501, 501]]:
            with self.assertRaises(ValueError):
                select_pages([source], focus, 6000, invalid)

    def test_archival_url_still_requires_the_frozen_bytes(self):
        form = next(r for r in full_rows() if r["id"] == "irs/f8882")
        with tempfile.TemporaryDirectory() as tmp, patch("wild_fetch.download", return_value=b"v2") as get:
            with self.assertRaisesRegex(ValueError, "source drift"):
                restore(Path(tmp), form)
            get.assert_called_once_with("https://www.irs.gov/pub/irs-prior/f8882--2017.pdf")

    def test_distinguishes_size_coverage_text_and_spacing(self):
        row = dict(pages=4, tile=None)
        with tempfile.TemporaryDirectory() as tmp:
            left, right = Path(tmp) / "a", Path(tmp) / "b"

            def make(path, pages, text):
                path.mkdir()
                surfaces = []
                for slot, (width, shade) in enumerate(pages):
                    rgba = bytes([shade] * 3 + [255]) * width
                    (path / f"{slot}.rgba").write_bytes(rgba)
                    surfaces.append(dict(slot=slot, width=width, height=1, hash=sha256(rgba).hexdigest()))
                raw = dict(pages=4, text=text, timings=[], errors=[], surfaces=surfaces)
                result, text, raster = capture(path, row, raw, 0)
                result.update(trials=[], text_pages=4)
                return result, text, raster

            a = make(left, [(1, 0), (1, 1), (1, 2), (1, 3)], ["a b", "á", "x", ""])
            b = make(right, [(1, 0), (1, 2), (2, 2)], ["ab", "á", "y", ""])
            score = pair(a, b, left, right)
            self.assertEqual(score["paired"], 2)
            self.assertEqual(score["changed"], 1)
            self.assertEqual(score["pixel_diffs"], [2])
            self.assertEqual(score["size_diffs"], [[3, [1, 1], [2, 1]]])
            self.assertEqual(score["text_diffs"], [1, 3])
            self.assertEqual(score["spacing_only"], [1])
            self.assertEqual(score["edits"], 2)
            for name in ENGINES:
                row[name] = a[0] if name == "native" else b[0]
            for x, y in PAIRS:
                row[f"{x}_vs_{y}"] = score
            aggregate = summary([row])["rust_vs_native"]
            self.assertEqual(aggregate["paired_docs"], 0)
            self.assertEqual(aggregate["pixel_exact_docs"], 0)
            self.assertNotIn("ssim", aggregate)
            self.assertEqual(aggregate["exact_pages"], 1)
            self.assertEqual(aggregate["changed_pixels"], 1)
            self.assertEqual(aggregate["pixels"], 2)
            self.assertEqual(aggregate["edits"], 2)

    def test_failure_is_not_reported_as_empty_text_or_a_matching_image(self):
        empty = ({}, None, {})
        result = pair(empty, empty, None, None)
        self.assertNotIn("similarity", result)
        self.assertNotIn("ssim", result)
        self.assertEqual(result["paired"], 0)


if __name__ == "__main__":
    unittest.main()
