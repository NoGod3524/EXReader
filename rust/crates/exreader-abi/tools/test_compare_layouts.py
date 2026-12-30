# SPDX-License-Identifier: MIT
"""The layout comparison must track the same seeds against the same reference."""

import copy
import hashlib
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare_extreme as extreme  # noqa: E402
import compare_layouts as layout  # noqa: E402


def report(*failed):
    return dict(schema="EXReader.layout.v1",
                scope=dict(first=100, count=4, samples="example", paged=False,
                           tolerance=.02, features=["vertical"], fonts=[dict(sha256="font", face=1)]),
                outcomes=dict(matched_layouts=3-len(failed), agreed_errors=1,
                              different_layouts=len(failed)),
                differences={str(seed): dict(field="lines y", outcome="different_layouts")
                             for seed in failed})


class ComparisonTests(unittest.TestCase):
    def test_only_an_overlong_matching_word_may_exceed_the_reference_shaper(self):
        word = "A\u2060B"
        expected = extreme.unbroken_text(f"<p>{word}</p>")
        self.assertEqual(expected, word)
        self.assertEqual(extreme.unbroken_text("<p>reading</p>"), "reading")
        self.assertIsNone(extreme.unbroken_text("<p>two words</p>"))
        text = word.encode()
        arrays = {key: [] for key in layout.ARRAYS}
        good = (text, [dict(arrays, glyphs=[(0, 1)])])
        reason = "Shaping segment exceeds 2 scalars without a break"
        limit = (text, (extreme.EXR_LIMIT, reason))

        def passes(left, right):
            return extreme.passes(left, right, expected, layout.difference(left, right, .02))

        self.assertTrue(passes(limit, good))
        self.assertTrue(passes(good, good))
        self.assertFalse(passes(good, (text, [dict(arrays, glyphs=[(1, 2)])])))
        self.assertFalse(passes(limit, limit))
        self.assertFalse(passes(limit, (text, [arrays])))
        self.assertFalse(passes((b"other", limit[1]), good))
        self.assertFalse(passes((text, (5, reason)), good))
        self.assertFalse(passes((text, (extreme.EXR_LIMIT, "Memory budget")), good))
        # The run has five bytes but only three scalars.
        self.assertFalse(passes((text, (extreme.EXR_LIMIT, reason.replace("2", "3"))), good))

    def test_unchanged_count_can_hide_a_regression(self):
        self.assertEqual(layout.changes(report(100, 101), report(101, 102)),
                         dict(fixed=[100], regressions=[102], remaining=[101]))

    def test_losing_a_renderable_document_is_never_a_fix(self):
        previous = report(100, 101)
        previous["outcomes"].update(candidate_only=1, different_layouts=1)
        previous["differences"]["100"]["outcome"] = "candidate_only"
        current = report(101)
        current["outcomes"].update(matched_layouts=1, agreed_errors=2,
                                   reference_only=1, different_layouts=0)
        current["differences"]["101"]["outcome"] = "reference_only"
        self.assertEqual(layout.changes(previous, current),
                         dict(fixed=[], regressions=[100, 101], remaining=[]))

    def test_a_changed_candidate_only_page_is_visible_in_the_baseline(self):
        previous = report(101)
        previous["outcomes"].update(candidate_only=1, different_layouts=0)
        old = previous["differences"]["101"]
        old.update(outcome="candidate_only", layout_sha256="a" * 64)
        current = copy.deepcopy(previous)
        self.assertEqual(layout.changes(previous, current)["remaining"], [101])
        new = current["differences"]["101"]
        new["layout_sha256"] = "b" * 64
        self.assertEqual(layout.changes(previous, current)["regressions"], [101])
        del new["layout_sha256"]
        self.assertEqual(layout.changes(previous, current)["regressions"], [101])
        del old["layout_sha256"]
        self.assertEqual(layout.changes(previous, current)["remaining"], [101])

    def test_mismatch_count_must_agree_with_individual_outcomes(self):
        bad = report(100)
        bad["differences"]["100"]["outcome"] = "candidate_only"
        with self.assertRaises(ValueError):
            layout.changes(bad, report())

    def test_incompatible_or_incomplete_baseline_fails(self):
        current = report(100)
        for key, value in (("first", 99), ("count", 5), ("samples", "new"),
                           ("tolerance", 1.), ("paged", True), ("features", []),
                           ("fonts", [dict(sha256="font", face=2)])):
            other = copy.deepcopy(current)
            other["scope"][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                layout.changes(other, current)
        missing = report(100)
        del missing["differences"]["100"]
        for other in (report(104), missing, dict(current, outcomes={}),
                      dict(current, outcomes={"matched_layouts": 5, "agreed_errors": -1})):
            with self.assertRaises(ValueError):
                layout.changes(other, current)

    def test_when_only_one_engine_opens_the_document(self):
        good, bad = (b"", []), (b"", (5, "invalid"))
        for left, right, expected in [(good, good, "matched_layouts"),
                                      (bad, bad, "agreed_errors"),
                                      (bad, good, "candidate_only"),
                                      (good, bad, "reference_only"),
                                      (bad, (b"", (6, "limit")), "different_errors"),
                                      (good, (b"x", []), "different_layouts")]:
            found = layout.difference(left, right, .02)
            self.assertEqual(layout.outcome(left, right, found), expected)

    def test_input_fingerprint_depends_on_content_and_reference_records(self):
        def signature(chapter="sample", width=320, text=b"text", page_end=2):
            arrays = {key: [] for key in layout.ARRAYS}
            arrays["pages"] = [(0, page_end, 0, 0, 0, 0)]
            h = hashlib.sha256()
            layout.record_inputs(h, chapter, dict(width=width), (text, [arrays]))
            return h.digest()
        self.assertEqual(signature(), signature())
        self.assertEqual(len({signature(), signature(chapter="updated"), signature(width=321),
                              signature(text=b"other"), signature(page_end=3)}), 5)


if __name__ == "__main__":
    unittest.main()
