# SPDX-License-Identifier: MIT
"""Unit and optional native integration tests for compare_pdf.py (stdlib unittest)."""

import contextlib
import ctypes as c
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import compare_pdf  # noqa: E402

ROOT = compare_pdf.ROOT
ENV_REFERENCE_DLL = "EXREADER_REFERENCE_DLL"
ENV_CANDIDATE_DLL = "EXREADER_CANDIDATE_DLL"


def resolve_integration_dlls(env=None):
    """Resolve optional integration library paths from environment variables.

    Returns None when neither variable is set (integration tests should be skipped).
    Raises ValueError when either variable is set to an incomplete or unusable path.
    """
    source = os.environ if env is None else env
    ref_raw = source.get(ENV_REFERENCE_DLL)
    cand_raw = source.get(ENV_CANDIDATE_DLL)
    if ref_raw is None and cand_raw is None:
        return None

    resolved = []
    for var_name, raw in ((ENV_REFERENCE_DLL, ref_raw), (ENV_CANDIDATE_DLL, cand_raw)):
        if raw is None or not raw.strip():
            raise ValueError(
                f"{var_name} must be set to an existing library file when running native integration tests"
            )
        path = Path(raw.strip())
        if not path.is_file():
            raise ValueError(f"{var_name} does not point to an existing file: {raw}")
        resolved.append(path.resolve())
    return resolved[0], resolved[1]


def _naive_compare_rgba(ref_bytes, cand_bytes, width, height):
    assert len(ref_bytes) == len(cand_bytes) == width * height * 4
    peak = 0
    total_abs = 0
    changed_channels = 0
    changed_pixels = 0
    for px in range(width * height):
        base = px * 4
        px_diff = False
        for ch in range(4):
            d = abs(ref_bytes[base + ch] - cand_bytes[base + ch])
            if d:
                px_diff = True
                changed_channels += 1
                total_abs += d
                if d > peak:
                    peak = d
        if px_diff:
            changed_pixels += 1
    return {
        "exact": changed_channels == 0,
        "width": width,
        "height": height,
        "total_pixels": width * height,
        "total_channels": width * height * 4,
        "peak_channel_diff": peak,
        "total_abs_error": total_abs,
        "mean_abs_error": round(total_abs / (width * height * 4), 6),
        "changed_channels": changed_channels,
        "changed_pixels": changed_pixels,
    }


def _sample_geometry(w=200.0, h=100.0, unit_scale=1.0, rotation=0, y_down=0, pages=1):
    return {
        "page_count": pages,
        "bounds": [0.0, 0.0, w, h],
        "unit_scale": unit_scale,
        "rotation": rotation,
        "y_down": y_down,
    }


class _SyntheticSDK:
    """In-memory ctypes-compatible fake SDK for deterministic render_first_page tests."""

    def __init__(
        self,
        *,
        rgba_rows,
        width,
        height,
        stride=None,
        channels=4,
        open_status=0,
        open_err_code=None,
        render_status=0,
        render_err_code=None,
        leak_pixels_on_error=False,
    ):
        self.width = width
        self.height = height
        self.stride = width * 4 if stride is None else stride
        self.channels = channels
        self.open_status = open_status
        self.open_err_code = open_status if open_err_code is None else open_err_code
        self.render_status = render_status
        self.render_err_code = render_status if render_err_code is None else render_err_code
        self.leak_pixels_on_error = leak_pixels_on_error
        self._buf = c.create_string_buffer(rgba_rows)
        self._pages = (compare_pdf.Page * 1)()
        self._pages[0].geometry.bounds = (c.c_double * 4)(0.0, 0.0, 100.0, 100.0)
        self._pages[0].geometry.unit_scale = 1.0
        self._pages[0].geometry.rotation = 0
        self._pages[0].geometry.y_down = 0
        self.freed_docs = 0
        self.freed_bitmaps = 0
        self.lib = self

    def exr_fixed_open_memory(self, _fmt, _data, _size, _opts, doc_out, err_out):
        err_out._obj.code = self.open_err_code
        doc_out._obj.value = 0x1234 if self.open_status == 0 else 0
        return self.open_status

    def exr_fixed_pages(self, _doc, count_out):
        count_out._obj.value = 1
        return self._pages

    def exr_fixed_render(self, _doc, _page, _scale, _opts, bitmap_out, err_out):
        err_out._obj.code = self.render_err_code
        bmp = bitmap_out._obj
        if self.render_status == 0 or self.leak_pixels_on_error:
            bmp.width = self.width
            bmp.height = self.height
            bmp.stride = self.stride
            bmp.channels = self.channels
            bmp.pixels = c.addressof(self._buf)
        return self.render_status

    def exr_bitmap_free(self, _bitmap):
        self.freed_bitmaps += 1

    def exr_fixed_free(self, _doc):
        self.freed_docs += 1


class RgbaMetricsTests(unittest.TestCase):
    def test_exact_match(self):
        buf = bytes([10, 20, 30, 255] * 12)
        metrics = compare_pdf.compare_rgba(buf, buf, 4, 3)
        self.assertEqual(metrics, _naive_compare_rgba(buf, buf, 4, 3))
        self.assertTrue(metrics["exact"])
        self.assertEqual(metrics["peak_channel_diff"], 0)
        self.assertEqual(metrics["total_abs_error"], 0)
        self.assertEqual(metrics["changed_channels"], 0)
        self.assertEqual(metrics["changed_pixels"], 0)

    def test_single_and_multi_channel_pixel_counts(self):
        ref = bytearray([100, 100, 100, 255] * 6)  # 3x2 pixels
        cand = bytearray(ref)
        cand[0] = 101
        base = (1 * 3 + 2) * 4
        cand[base : base + 4] = bytes([102, 97, 105, 245])

        metrics = compare_pdf.compare_rgba(bytes(ref), bytes(cand), 3, 2)
        self.assertEqual(metrics, _naive_compare_rgba(bytes(ref), bytes(cand), 3, 2))
        self.assertFalse(metrics["exact"])
        self.assertEqual(metrics["peak_channel_diff"], 10)
        self.assertEqual(metrics["total_abs_error"], 1 + 2 + 3 + 5 + 10)
        self.assertEqual(metrics["changed_channels"], 5)
        self.assertEqual(metrics["changed_pixels"], 2)
        self.assertEqual(metrics["total_pixels"], 6)
        self.assertEqual(metrics["total_channels"], 24)

    def test_row_skipping_matches_naive(self):
        width, height = 7, 5
        ref = bytearray((i * 17) % 256 for i in range(width * height * 4))
        cand = bytearray(ref)
        row2 = 2 * width * 4
        cand[row2 + 4] = (cand[row2 + 4] + 25) % 256
        cand[row2 + 6 * 4 + 3] = 0 if cand[row2 + 6 * 4 + 3] else 255

        metrics = compare_pdf.compare_rgba(bytes(ref), bytes(cand), width, height)
        self.assertEqual(metrics, _naive_compare_rgba(bytes(ref), bytes(cand), width, height))
        self.assertEqual(metrics["changed_pixels"], 2)
        self.assertEqual(metrics["changed_channels"], 2)

    def test_pack_rgba_respects_stride_and_ignores_padding(self):
        row0 = bytes([1, 2, 3, 4, 5, 6, 7, 8])
        row1 = bytes([9, 10, 11, 12, 13, 14, 15, 16])
        row2 = bytes([17, 18, 19, 20, 21, 22, 23, 24])
        pad = bytes([0xAA, 0xBB, 0xCC, 0xDD])
        padded = row0 + pad + row1 + pad + row2 + pad
        packed = compare_pdf.pack_rgba_bytes(padded, 2, 3, 12)
        self.assertEqual(packed, row0 + row1 + row2)

        tight = compare_pdf.pack_rgba_bytes(row0 + row1 + row2, 2, 3, 8)
        self.assertEqual(tight, row0 + row1 + row2)

        with self.assertRaises(ValueError):
            compare_pdf.pack_rgba_bytes(padded, 2, 3, 4)
        with self.assertRaises(ValueError):
            compare_pdf.pack_rgba_bytes(row0, 2, 3, 12)

    def test_invalid_rgba_buffer_length_rejected(self):
        with self.assertRaises(ValueError):
            compare_pdf.compare_rgba(b"\x00" * 4, b"\x00" * 8, 1, 1)
        with self.assertRaises(ValueError):
            compare_pdf.compare_rgba(b"", b"", 0, 1)

    def test_render_first_page_synthetic_stride_and_abi_contracts(self):
        row0 = bytes([10, 20, 30, 255, 40, 50, 60, 255])
        row1 = bytes([70, 80, 90, 255, 100, 110, 120, 255])
        pad = bytes([0xEE, 0xFF, 0x11, 0x22])
        sdk = _SyntheticSDK(rgba_rows=row0 + pad + row1 + pad, width=2, height=2, stride=12)
        meta, rgba = compare_pdf.render_first_page(sdk, b"%PDF-1.4\n", 192, None, 1024)
        self.assertEqual(meta["stage"], "rendered")
        self.assertEqual(meta["size"], [2, 2])
        self.assertEqual(rgba, row0 + row1)
        self.assertEqual(sdk.freed_bitmaps, 1)
        self.assertEqual(sdk.freed_docs, 1)

        bad_err = _SyntheticSDK(
            rgba_rows=row0 + row1, width=2, height=2, render_status=5, render_err_code=0
        )
        meta, rgba = compare_pdf.render_first_page(bad_err, b"%PDF-1.4\n", 192, None, 1024)
        self.assertEqual(meta["stage"], "abi_violation")
        self.assertEqual(rgba, b"")
        self.assertEqual(bad_err.freed_bitmaps, 1)
        self.assertEqual(bad_err.freed_docs, 1)

        leaked = _SyntheticSDK(
            rgba_rows=row0 + row1, width=2, height=2, render_status=5, leak_pixels_on_error=True
        )
        meta, _ = compare_pdf.render_first_page(leaked, b"%PDF-1.4\n", 192, None, 1024)
        self.assertEqual(meta["stage"], "abi_violation")
        self.assertEqual(leaked.freed_bitmaps, 1)
        self.assertEqual(leaked.freed_docs, 1)

    def test_render_uses_requested_page_geometry_and_bounds(self):
        sdk = _SyntheticSDK(rgba_rows=bytes(4), width=1, height=1)
        pages = (compare_pdf.Page * 2)()
        for i, width in enumerate([80, 384]):
            pages[i].geometry.bounds = (c.c_double * 4)(0., 0., width, 10.)
            pages[i].geometry.unit_scale = 1.

        def page_array(_doc, count):
            count._obj.value = len(pages)
            return pages

        sdk.exr_fixed_pages = page_array
        sdk.exr_fixed_render = mock.Mock(wraps=sdk.exr_fixed_render)
        result, data = compare_pdf.render_page(sdk, b"%PDF", 192, None, 1024, 1)
        self.assertEqual(result["geometry"]["page_count"], 2)
        self.assertEqual(result["scale"], 0.5)
        self.assertEqual(sdk.exr_fixed_render.call_args.args[1:3], (1, 0.5))
        self.assertEqual(data, bytes(4))
        beyond, data = compare_pdf.render_page(sdk, b"%PDF", 192, None, 1024, 2)
        self.assertEqual((beyond["stage"], data), ("pages", b""))
        with self.assertRaises(ValueError):
            compare_pdf.render_page(sdk, b"%PDF", 192, None, 1024, -1)
        self.assertEqual(sdk.exr_fixed_render.call_count, 1)
        self.assertEqual((sdk.freed_docs, sdk.freed_bitmaps), (2, 1))


class ScaleAndClassificationTests(unittest.TestCase):
    def test_compute_scale_formula_and_clamping(self):
        g_large = _sample_geometry(612.0, 792.0, unit_scale=1.0)
        self.assertAlmostEqual(compare_pdf.compute_scale(g_large, 192), 192.0 / 792.0)

        g_small = _sample_geometry(16.0, 16.0, unit_scale=1.0)
        self.assertEqual(compare_pdf.compute_scale(g_small, 192), 1.0)

        g_scaled = _sample_geometry(200.0, 100.0, unit_scale=2.0)
        self.assertAlmostEqual(compare_pdf.compute_scale(g_scaled, 192), 192.0 / 400.0)

        g_rot = _sample_geometry(100.0, 400.0, rotation=90)
        self.assertAlmostEqual(compare_pdf.compute_scale(g_rot, 200), 0.5)

        self.assertIsNone(compare_pdf.compute_scale(_sample_geometry(0.0, 0.0), 192))
        self.assertIsNone(compare_pdf.compute_scale(_sample_geometry(100.0, 100.0, unit_scale=0.0), 192))
        self.assertIsNone(compare_pdf.compute_scale(_sample_geometry(float("nan"), 100.0), 192))
        self.assertIsNone(compare_pdf.compute_scale(_sample_geometry(float("inf"), 100.0), 192))

    def test_outcome_classifications(self):
        geom = _sample_geometry(100.0, 100.0)
        px_a = bytes([10, 20, 30, 255] * 4)
        px_b = bytes([12, 20, 30, 255] + [10, 20, 30, 255] * 3)
        ok_ref = {
            "stage": "rendered",
            "open_status": 0,
            "render_status": 0,
            "geometry": geom,
            "scale": 1.0,
            "size": [2, 2],
        }
        ok_cand = dict(ok_ref)

        rec = compare_pdf.compare_outcomes("a.pdf", ok_ref, px_a, ok_cand, px_a)
        self.assertEqual(rec["classification"], "exact")

        rec = compare_pdf.compare_outcomes("b.pdf", ok_ref, px_a, ok_cand, px_b)
        self.assertEqual(rec["classification"], "pixel_diff")
        self.assertEqual(rec["metrics"]["peak_channel_diff"], 2)
        self.assertEqual(rec["metrics"]["changed_channels"], 1)
        self.assertEqual(rec["metrics"]["changed_pixels"], 1)

        diff_size = dict(ok_cand, size=[3, 2])
        rec = compare_pdf.compare_outcomes("c.pdf", ok_ref, px_a, diff_size, px_a + bytes(8))
        self.assertEqual(rec["classification"], "size_mismatch")

        diff_geom = dict(ok_cand, geometry=_sample_geometry(100.0, 100.0, rotation=90))
        rec = compare_pdf.compare_outcomes("d.pdf", ok_ref, px_a, diff_geom, px_b)
        self.assertEqual(rec["classification"], "geometry_mismatch")
        self.assertFalse(rec["geometry_match"])
        self.assertEqual(rec["metrics"]["peak_channel_diff"], 2)

        open_err = {"stage": "open", "open_status": 5, "render_status": None, "geometry": None, "scale": None, "size": None}
        render_err = {"stage": "render", "open_status": 0, "render_status": 5, "geometry": geom, "scale": 1.0, "size": None}
        rec = compare_pdf.compare_outcomes("e.pdf", open_err, b"", ok_cand, px_a)
        self.assertEqual(rec["classification"], "status_mismatch")
        rec = compare_pdf.compare_outcomes("f.pdf", open_err, b"", render_err, b"")
        self.assertEqual(rec["classification"], "status_mismatch")

        rec = compare_pdf.compare_outcomes("g.pdf", open_err, b"", dict(open_err), b"")
        self.assertEqual(rec["classification"], "agreed_non_renderable")

        for bad_stage in ("worker_timeout", "worker_crash", "abi_violation"):
            bad = {"stage": bad_stage, "error": "boom"}
            rec = compare_pdf.compare_outcomes("h.pdf", ok_ref, px_a, bad, b"")
            self.assertEqual(rec["classification"], "failure")
            self.assertEqual(rec["candidate"]["stage"], bad_stage)


class DiscoveryValidationAndRegressionTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="compare-pdf-unit-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def test_integration_env_resolution_and_validation(self):
        ref_file = self.root / "ref.dll"
        cand_file = self.root / "cand.dll"
        ref_file.write_bytes(b"r")
        cand_file.write_bytes(b"c")
        subdir = self.root / "dir"
        subdir.mkdir()

        self.assertIsNone(resolve_integration_dlls({}))
        self.assertEqual(
            resolve_integration_dlls({ENV_REFERENCE_DLL: str(ref_file), ENV_CANDIDATE_DLL: str(cand_file)}),
            (ref_file.resolve(), cand_file.resolve()),
        )

        bad_envs = [
            {ENV_REFERENCE_DLL: str(ref_file)},
            {ENV_CANDIDATE_DLL: str(cand_file)},
            {ENV_REFERENCE_DLL: "", ENV_CANDIDATE_DLL: str(cand_file)},
            {ENV_REFERENCE_DLL: "   ", ENV_CANDIDATE_DLL: str(cand_file)},
            {ENV_REFERENCE_DLL: str(self.root / "missing.dll"), ENV_CANDIDATE_DLL: str(cand_file)},
            {ENV_REFERENCE_DLL: str(ref_file), ENV_CANDIDATE_DLL: str(subdir)},
        ]
        for bad_env in bad_envs:
            with self.assertRaises(ValueError, msg=f"expected error for {bad_env}"):
                resolve_integration_dlls(bad_env)

    def test_validate_fixture_missing_and_blocked(self):
        good = self.root / "sub/ok.pdf"
        good.parent.mkdir(parents=True)
        good.write_bytes(b"%PDF-1.4\n")
        state, detail = compare_pdf.validate_fixture(self.root, "sub/ok.pdf")
        self.assertEqual((state, detail), ("ok", good.resolve()))

        state, _ = compare_pdf.validate_fixture(self.root, "missing.pdf")
        self.assertEqual(state, "missing")

        for bad_name in ("../escape.pdf", "/abs.pdf", "a\\b.pdf", "a//b.pdf", "not_pdf.txt", "a\x00.pdf"):
            state, _ = compare_pdf.validate_fixture(self.root, bad_name)
            self.assertEqual(state, "blocked", bad_name)

        big = self.root / "big.pdf"
        big.write_bytes(b"0" * 32)
        state, _ = compare_pdf.validate_fixture(self.root, "big.pdf", max_bytes=16)
        self.assertEqual(state, "blocked")

    def test_discovery_clean_git_index_untracked_files_and_tarball_fallback(self):
        # Simulated clean git index: only tracked PDFs are returned even if unrelated
        # untracked files exist elsewhere or inside tests/fixtures.
        fake_repo = self.root / "repo"
        fixtures = fake_repo / "tests/fixtures"
        (fixtures / "sub").mkdir(parents=True)
        (fixtures / ".hidden").mkdir()
        (fixtures / "a.pdf").write_bytes(b"%PDF-1.4\n")
        (fixtures / "sub/b.pdf").write_bytes(b"%PDF-1.4\n")
        (fixtures / "untracked.pdf").write_bytes(b"%PDF-1.4\n")
        (fixtures / ".hidden/ignored.pdf").write_bytes(b"%PDF-1.4\n")
        (fixtures / "readme.txt").write_text("ignore", encoding="utf-8")

        fake_stdout = (
            b"tests/fixtures/a.pdf\x00tests/fixtures/sub/b.pdf\x00"
            b"tests/fixtures/readme.txt\x00other/c.pdf\x00"
        )
        fake_proc = subprocess.CompletedProcess(["git"], 0, stdout=fake_stdout, stderr=b"")
        with mock.patch.object(compare_pdf.subprocess, "run", return_value=fake_proc):
            names, source = compare_pdf.discover_fixtures(fixtures, repo_root=fake_repo)
        self.assertEqual(source, "git-ls-files")
        self.assertEqual(names, ["a.pdf", "sub/b.pdf"])

        # Simulated source tarball (no .git), empty git index, or missing git executable:
        # falls back cleanly to filesystem-walk, excluding hidden dirs and non-PDFs.
        for side_effect in (
            subprocess.CompletedProcess(["git"], 128, stdout=b"", stderr=b"not a git repo"),
            subprocess.CompletedProcess(["git"], 0, stdout=b"", stderr=b""),
            FileNotFoundError("git not installed"),
        ):
            patch_kw = (
                {"side_effect": side_effect}
                if isinstance(side_effect, Exception)
                else {"return_value": side_effect}
            )
            with mock.patch.object(compare_pdf.subprocess, "run", **patch_kw):
                names, source = compare_pdf.discover_fixtures(fixtures, repo_root=fake_repo)
            self.assertEqual(source, "filesystem-walk")
            self.assertEqual(names, ["a.pdf", "sub/b.pdf", "untracked.pdf"])

    def test_default_repo_fixture_listing_covers_1058(self):
        names, source = compare_pdf.discover_fixtures(compare_pdf.DEFAULT_FIXTURES)
        self.assertIn(source, ("git-ls-files", "filesystem-walk"))
        self.assertEqual(len(names), 1058)
        self.assertEqual(len(set(names)), 1058)

    def test_baseline_regression_detection_and_exit_codes(self):
        def make_report(case_specs, extent=192):
            records = []
            ref_out = {}
            cand_out = {}
            for _name, rec in case_specs:
                records.append(rec)
                ref_out["rendered:0"] = ref_out.get("rendered:0", 0) + 1
                cand_out["rendered:0"] = cand_out.get("rendered:0", 0) + 1
            return compare_pdf.build_report(
                records,
                ref_out,
                cand_out,
                extent=extent,
                prefixes=[],
                listing_source="manifest",
                ref_info={"version": "3.42.0", "abi_version": 1},
                cand_info={"version": "3.42.0", "abi_version": 1},
            )

        exact_rec = {
            "fixture": "a.pdf",
            "classification": "exact",
            "scale": 1.0,
            "size": [4, 4],
            "metrics": compare_pdf.compare_rgba(bytes(64), bytes(64), 4, 4),
        }
        diff_rec_1 = {
            "fixture": "b.pdf",
            "classification": "pixel_diff",
            "scale": 1.0,
            "size": [4, 4],
            "metrics": {
                "exact": False,
                "width": 4,
                "height": 4,
                "total_pixels": 16,
                "total_channels": 64,
                "peak_channel_diff": 2,
                "total_abs_error": 5,
                "mean_abs_error": 0.078125,
                "changed_channels": 3,
                "changed_pixels": 2,
            },
        }
        non_rend = {
            "fixture": "c.pdf",
            "classification": "agreed_non_renderable",
            "stage": "open",
            "open_status": 5,
            "render_status": None,
            "geometry_match": True,
        }

        baseline = make_report([("a.pdf", exact_rec), ("b.pdf", diff_rec_1), ("c.pdf", non_rend)])
        reg = compare_pdf.compare_with_baseline(baseline, baseline)
        self.assertEqual(reg["regression_count"], 0)
        self.assertEqual(reg["unchanged"], 3)
        self.assertEqual(compare_pdf.compute_exit_code(baseline, strict=False), 0)
        self.assertEqual(compare_pdf.compute_exit_code(baseline, strict=True), 1)

        diff_worse = json.loads(json.dumps(diff_rec_1))
        diff_worse["metrics"]["changed_channels"] = 4
        regressed = make_report([("a.pdf", exact_rec), ("b.pdf", diff_worse), ("c.pdf", non_rend)])
        reg = compare_pdf.compare_with_baseline(regressed, baseline)
        self.assertEqual(reg["regression_count"], 1)
        self.assertEqual(reg["regressions"][0]["fixture"], "b.pdf")
        regressed["regression_check"] = reg
        self.assertEqual(compare_pdf.compute_exit_code(regressed, strict=False), 1)

        b_exact = dict(exact_rec, fixture="b.pdf")
        improved = make_report([("a.pdf", exact_rec), ("b.pdf", b_exact), ("c.pdf", non_rend)])
        reg = compare_pdf.compare_with_baseline(improved, baseline)
        self.assertEqual(reg["regression_count"], 0)
        self.assertEqual(reg["improvement_count"], 1)
        improved["regression_check"] = reg
        self.assertEqual(compare_pdf.compute_exit_code(improved, strict=True), 0)

        a_non_rend = dict(non_rend, fixture="a.pdf")
        c_other_err = dict(non_rend, fixture="c.pdf", open_status=11)
        changed = make_report([("a.pdf", a_non_rend), ("c.pdf", c_other_err)])
        reg = compare_pdf.compare_with_baseline(changed, baseline)
        reasons = {r["fixture"]: r["reason"] for r in reg["regressions"]}
        self.assertEqual(reasons["a.pdf"], "renderability_lost")
        self.assertEqual(reasons["b.pdf"], "missing_from_current_run")
        self.assertEqual(reasons["c.pdf"], "non_renderable_status_changed")
        self.assertEqual(reg["regression_count"], 3)

        wrong_extent = make_report([("a.pdf", exact_rec)], extent=1024)
        with self.assertRaises(ValueError):
            compare_pdf.compare_with_baseline(wrong_extent, baseline)


class StrictModeAndBatchFallbackTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="compare-pdf-worker-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for name in ("1.pdf", "2.pdf", "3.pdf"):
            (self.root / name).write_bytes(b"%PDF-1.4\n")
        self.fake_ref = self.root / "ref.dll"
        self.fake_cand = self.root / "cand.dll"
        self.fake_ref.write_bytes(b"stub")
        self.fake_cand.write_bytes(b"stub")

    def test_strict_mode_catches_synthetic_pixel_only_delta(self):
        # Deterministic end-to-end CLI test using fabricated 2x2 RGBA buffers
        # with a 1-LSB single-channel delta (no dependency on real SDK behavior).
        geom = _sample_geometry(10.0, 10.0)
        ok_meta = {
            "stage": "rendered",
            "open_status": 0,
            "render_status": 0,
            "geometry": geom,
            "scale": 1.0,
            "size": [2, 2],
        }
        err_meta = {
            "stage": "open",
            "open_status": 5,
            "render_status": None,
            "geometry": None,
            "scale": None,
            "size": None,
        }
        ref_px = bytes([50, 100, 150, 255] * 4)
        cand_px_delta = bytes([51, 100, 150, 255] + [50, 100, 150, 255] * 3)

        def make_factory(cand_responses):
            class SyntheticWorker:
                def __init__(self, label, *_args):
                    self.label = label
                    self.info = {"version": "3.42.0", "abi_version": 1}

                def request(self, name, _scale, _timeout):
                    if name == "3.pdf":
                        return dict(err_meta), b""
                    if self.label == "reference":
                        return dict(ok_meta), ref_px
                    return dict(ok_meta), cand_responses[name]

                def close(self):
                    pass

            return SyntheticWorker

        out_default = self.root / "default.json"
        out_strict = self.root / "strict.json"
        out_exact = self.root / "exact.json"
        manifest = self.root / "m.txt"
        manifest.write_text("1.pdf\n3.pdf\n", encoding="utf-8")

        base_args = [
            "--reference", str(self.fake_ref),
            "--candidate", str(self.fake_cand),
            "--fixtures", str(self.root),
            "--manifest", str(manifest),
            "--extent", "192",
        ]

        # Pixel-only 1-LSB delta: non-strict exits 0, --strict exits 1, --strict + matching baseline exits 1.
        with mock.patch.object(compare_pdf, "WorkerClient", make_factory({"1.pdf": cand_px_delta})):
            with contextlib.redirect_stdout(io.StringIO()):
                rc_default = compare_pdf.main([*base_args, "--output", str(out_default)])
                rc_strict = compare_pdf.main([*base_args, "--strict", "--output", str(out_strict)])
                rc_strict_base = compare_pdf.main([
                    *base_args,
                    "--strict",
                    "--baseline", str(out_default),
                    "--output", str(self.root / "strict_base.json"),
                ])

        self.assertEqual(rc_default, 0)
        self.assertEqual(rc_strict, 1)
        self.assertEqual(rc_strict_base, 1)
        report = json.loads(out_strict.read_text(encoding="utf-8"))
        self.assertEqual(report["summary"]["exact"], 0)
        self.assertEqual(report["summary"]["pixel_diffs"], 1)
        self.assertEqual(report["summary"]["agreed_non_renderable"], 1)
        self.assertEqual(report["summary"]["max_peak_channel_diff"], 1)
        self.assertEqual(report["summary"]["total_changed_channels"], 1)
        self.assertEqual(report["summary"]["total_changed_pixels"], 1)
        self.assertEqual(report["cases"]["1.pdf"]["classification"], "pixel_diff")

        # When pixels are bit-exact (plus an agreed non-renderable case), --strict exits 0.
        with mock.patch.object(compare_pdf, "WorkerClient", make_factory({"1.pdf": ref_px})):
            with contextlib.redirect_stdout(io.StringIO()):
                rc_exact = compare_pdf.main([*base_args, "--strict", "--output", str(out_exact)])
        self.assertEqual(rc_exact, 0)
        exact_report = json.loads(out_exact.read_text(encoding="utf-8"))
        self.assertEqual(exact_report["summary"]["exact"], 1)
        self.assertEqual(exact_report["summary"]["pixel_diffs"], 0)
        self.assertEqual(exact_report["summary"]["agreed_non_renderable"], 1)

        # In --strict mode with a baseline, a newly added fixture with a pixel_diff is flagged as a regression.
        manifest2 = self.root / "m2.txt"
        manifest2.write_text("1.pdf\n2.pdf\n3.pdf\n", encoding="utf-8")
        out_new = self.root / "new_strict.json"
        with mock.patch.object(
            compare_pdf,
            "WorkerClient",
            make_factory({"1.pdf": ref_px, "2.pdf": cand_px_delta}),
        ):
            with contextlib.redirect_stdout(io.StringIO()):
                rc_new = compare_pdf.main([
                    "--reference", str(self.fake_ref),
                    "--candidate", str(self.fake_cand),
                    "--fixtures", str(self.root),
                    "--manifest", str(manifest2),
                    "--extent", "192",
                    "--baseline", str(out_exact),
                    "--strict",
                    "--output", str(out_new),
                ])
        self.assertEqual(rc_new, 1)
        new_report = json.loads(out_new.read_text(encoding="utf-8"))
        self.assertEqual(new_report["regression_check"]["regression_count"], 1)
        self.assertEqual(new_report["regression_check"]["regressions"][0]["fixture"], "2.pdf")
        self.assertEqual(new_report["regression_check"]["regressions"][0]["reason"], "new_fixture_mismatch")

    def test_all_pages_uses_reference_counts_and_retries_the_failing_page(self):
        attempts = []
        clients = []

        class Worker:
            def __init__(self, label, *_args):
                self.label = label
                self.info = {"version": "test", "abi_version": 1}
                self.calls = 0
                self.closed = False
                clients.append(self)

            def request(self, name, scale, _timeout, page_index=0):
                self.calls += 1
                key = (self.label, name, page_index, scale)
                attempts.append(key)
                if name == "3.pdf":
                    return {"stage": "open", "open_status": 5}, b""
                count = 3 if name == "1.pdf" else 1
                if self.label == "candidate" and page_index == 1 and attempts.count(key) == 1:
                    return {"stage": "worker_crash", "error": "crash"}, b""
                source_scale = 1. / (page_index + 1)
                meta = {
                    "stage": "rendered", "geometry": _sample_geometry(pages=count),
                    "open_status": 0, "render_status": 0, "size": [1, 1], "scale": source_scale,
                }
                return meta, bytes([int(self.label == "candidate" and page_index == 2), 0, 0, 255])

            def close(self):
                self.closed = True

        report = compare_pdf.run_comparison(
            self.fake_ref, self.fake_cand, fixtures_root=self.root, all_pages=True,
            batch_size=2, scratch_root=self.root, worker_factory=Worker,
        )
        self.assertEqual(attempts.count(("candidate", "1.pdf", 1, 0.5)), 2)
        self.assertIn(("candidate", "1.pdf", 2, 1. / 3), attempts)
        self.assertTrue(all(w.closed and w.calls <= 2 for w in clients))
        self.assertEqual(list(report["cases"]), ["1.pdf", "1.pdf#2", "1.pdf#3", "2.pdf", "3.pdf"])
        self.assertEqual(report["summary"]["input_files"], 3)
        self.assertEqual(report["summary"]["exact"], 3)
        self.assertEqual(report["summary"]["agreed_non_renderable"], 1)
        self.assertEqual(report["cases"]["1.pdf#3"]["classification"], "pixel_diff")
        self.assertEqual(compare_pdf.compute_exit_code(report, strict=True), 1)
        self.assertEqual(compare_pdf.compare_with_baseline(report, report)["regression_count"], 0)
        with self.assertRaisesRegex(ValueError, "page scope"):
            compare_pdf.compare_with_baseline(report, dict(report, page_scope="first"))

    def test_batch_crash_triggers_isolated_retry_and_continues(self):
        geom = _sample_geometry(10.0, 10.0)
        rgba = bytes([255, 255, 255, 255] * 4)
        ok_meta = {
            "stage": "rendered",
            "open_status": 0,
            "render_status": 0,
            "geometry": geom,
            "scale": 1.0,
            "size": [2, 2],
        }
        cand_attempts = {}

        class FakeWorker:
            def __init__(self, label, *_args):
                self.label = label
                self.info = {"version": "3.42.0", "abi_version": 1}
                self.closed = False

            def request(self, name, _scale, _timeout):
                if self.label == "candidate" and name == "2.pdf":
                    cand_attempts[name] = cand_attempts.get(name, 0) + 1
                    if cand_attempts[name] == 1:
                        return {"stage": "worker_crash", "exit_code": -11, "error": "crashed"}, b""
                    return {"stage": "worker_timeout", "error": "timed out alone"}, b""
                return dict(ok_meta), rgba

            def close(self):
                self.closed = True

        report = compare_pdf.run_comparison(
            self.fake_ref,
            self.fake_cand,
            fixtures_root=self.root,
            extent=192,
            batch_size=3,
            timeout=5.0,
            scratch_root=self.root,
            worker_factory=FakeWorker,
        )
        self.assertEqual(cand_attempts["2.pdf"], 2)
        self.assertEqual(report["cases"]["1.pdf"]["classification"], "exact")
        self.assertEqual(report["cases"]["2.pdf"]["classification"], "failure")
        self.assertTrue(report["cases"]["2.pdf"]["candidate"]["retried_isolated"])
        self.assertEqual(report["cases"]["2.pdf"]["candidate"]["stage"], "worker_timeout")
        self.assertEqual(report["cases"]["3.pdf"]["classification"], "exact")
        self.assertEqual(report["summary"]["failures"], 1)
        self.assertEqual(report["summary"]["exact"], 2)
        self.assertEqual(compare_pdf.compute_exit_code(report), 1)

    def test_missing_and_blocked_reported_in_run_comparison(self):
        manifest = self.root / "bad_manifest.txt"
        manifest.write_text("absent.pdf\n../escape.pdf\n", encoding="utf-8")

        class StubWorker:
            def __init__(self, *_args):
                self.info = {"version": "3.42.0", "abi_version": 1}

            def close(self):
                pass

        report = compare_pdf.run_comparison(
            self.fake_ref,
            self.fake_cand,
            fixtures_root=self.root,
            manifest=manifest,
            scratch_root=self.root,
            worker_factory=StubWorker,
        )
        self.assertEqual(report["summary"]["missing"], 1)
        self.assertEqual(report["summary"]["blocked"], 1)
        self.assertEqual(report["cases"]["absent.pdf"]["classification"], "missing")
        self.assertEqual(report["cases"]["../escape.pdf"]["classification"], "blocked")
        self.assertEqual(compare_pdf.compute_exit_code(report), 1)

    def test_worker_client_real_subprocess_timeout_and_cleanup(self):
        hanging_script = self.root / "hanging_worker.py"
        hanging_script.write_text(
            "import json, struct, sys, time\n"
            "meta = json.dumps({'ready': True, 'abi_version': 1, 'version': 'test'}).encode()\n"
            "sys.stdout.buffer.write(struct.pack('>II', len(meta), 0) + meta)\n"
            "sys.stdout.buffer.flush()\n"
            "sys.stdin.buffer.read(4)\n"
            "time.sleep(30)\n",
            encoding="utf-8",
        )
        with mock.patch.object(compare_pdf, "SCRIPT", hanging_script):
            client = compare_pdf.WorkerClient(
                "hang",
                self.fake_ref,
                self.root,
                192,
                0,
                self.root,
                timeout=5.0,
            )
            try:
                res, rgba = client.request("1.pdf", None, timeout=0.25)
                self.assertEqual(res["stage"], "worker_timeout")
                self.assertEqual(rgba, b"")
                self.assertFalse(client.alive)
                self.assertIsNotNone(client.proc.poll())
            finally:
                client.close()
        leftover = [p.name for p in self.root.iterdir() if p.name.startswith("pdf-hang-")]
        self.assertEqual(leftover, [])


@unittest.skipIf(
    ENV_REFERENCE_DLL not in os.environ and ENV_CANDIDATE_DLL not in os.environ,
    f"Set {ENV_REFERENCE_DLL} and {ENV_CANDIDATE_DLL} to run native integration tests",
)
class NativeIntegrationTests(unittest.TestCase):
    def setUp(self):
        pair = resolve_integration_dlls()
        if pair is None:
            self.skipTest(
                f"Set {ENV_REFERENCE_DLL} and {ENV_CANDIDATE_DLL} to run native integration tests"
            )
        self.ref_dll, self.cand_dll = pair
        self.tmp = tempfile.TemporaryDirectory(prefix="compare-pdf-native-")
        self.addCleanup(self.tmp.cleanup)
        self.work = Path(self.tmp.name)

    def _write_subset_manifest(self):
        manifest = self.work / "subset.txt"
        manifest.write_text(
            "pdf-bad-header.pdf\npdf-color/cmyk-fill.pdf\npdf-color/shading-geometry-10.pdf\n",
            encoding="utf-8",
        )
        return manifest

    def test_complete_multiframe_pdf_in_separate_worker_batches(self):
        manifest = self.work / "multiple.txt"
        manifest.write_text("pdf-hybrid-real/pptx-20.pdf\n", encoding="utf-8")
        report = compare_pdf.run_comparison(
            self.cand_dll, self.cand_dll, manifest=manifest, scratch_root=self.work,
            extent=96, batch_size=7, all_pages=True,
        )
        self.assertEqual(report["summary"]["input_files"], 1)
        self.assertEqual(report["summary"]["exact"], 20)
        self.assertIn("pdf-hybrid-real/pptx-20.pdf#20", report["cases"])
        self.assertEqual(compare_pdf.compute_exit_code(report, strict=True), 0)

    def test_matching_dll_basenames_match_distinct_basenames(self):
        # Compare reference vs candidate under distinct DLL basenames against the
        # exact same binaries copied into separate directories under one shared
        # DLL basename, asserting identical outcomes and per-case metrics.
        suffix = self.ref_dll.suffix or ".dll"
        cand_suffix = self.cand_dll.suffix or suffix
        distinct_ref_dir = self.work / "distinct_ref"
        distinct_cand_dir = self.work / "distinct_cand"
        same_ref_dir = self.work / "same_ref"
        same_cand_dir = self.work / "same_cand"
        for d in (distinct_ref_dir, distinct_cand_dir, same_ref_dir, same_cand_dir):
            d.mkdir()

        distinct_ref = distinct_ref_dir / f"exreader_ref{suffix}"
        distinct_cand = distinct_cand_dir / f"exreader_cand{cand_suffix}"
        same_ref = same_ref_dir / f"exreader{suffix}"
        same_cand = same_cand_dir / f"exreader{suffix}"
        shutil.copyfile(self.ref_dll, distinct_ref)
        shutil.copyfile(self.cand_dll, distinct_cand)
        shutil.copyfile(self.ref_dll, same_ref)
        shutil.copyfile(self.cand_dll, same_cand)

        manifest = self._write_subset_manifest()
        distinct_report = compare_pdf.run_comparison(
            distinct_ref,
            distinct_cand,
            manifest=manifest,
            extent=192,
            batch_size=2,
            scratch_root=self.work,
        )
        same_name_report = compare_pdf.run_comparison(
            same_ref,
            same_cand,
            manifest=manifest,
            extent=192,
            batch_size=2,
            scratch_root=self.work,
        )

        self.assertEqual(distinct_report["summary"]["total_fixtures"], 3)
        self.assertEqual(distinct_report["summary"]["missing"], 0)
        self.assertEqual(distinct_report["summary"]["blocked"], 0)
        self.assertEqual(distinct_report["summary"]["failures"], 0)
        self.assertEqual(same_name_report["summary"], distinct_report["summary"])
        self.assertEqual(same_name_report["cases"], distinct_report["cases"])
        self.assertEqual(same_name_report["differences"], distinct_report["differences"])
        self.assertEqual(same_name_report, distinct_report)

    def test_self_compare_is_bit_exact(self):
        # Comparing each library against a copy of itself in another directory under
        # the same DLL basename must report every renderable case as bit-exact.
        manifest = self._write_subset_manifest()
        for label, dll in (("reference", self.ref_dll), ("candidate", self.cand_dll)):
            suffix = dll.suffix or ".dll"
            dir_a = self.work / f"self_{label}_a"
            dir_b = self.work / f"self_{label}_b"
            dir_a.mkdir()
            dir_b.mkdir()
            copy_a = dir_a / f"exreader{suffix}"
            copy_b = dir_b / f"exreader{suffix}"
            shutil.copyfile(dll, copy_a)
            shutil.copyfile(dll, copy_b)

            report = compare_pdf.run_comparison(
                copy_a,
                copy_b,
                manifest=manifest,
                extent=192,
                batch_size=2,
                scratch_root=self.work,
            )
            s = report["summary"]
            self.assertEqual(s["total_fixtures"], 3, label)
            self.assertEqual(s["missing"], 0, label)
            self.assertEqual(s["blocked"], 0, label)
            self.assertEqual(s["failures"], 0, label)
            self.assertEqual(s["status_mismatches"], 0, label)
            self.assertEqual(s["geometry_mismatches"], 0, label)
            self.assertEqual(s["size_mismatches"], 0, label)
            self.assertGreater(s["common_renderable"], 0, label)
            self.assertEqual(s["exact"], s["common_renderable"], label)
            self.assertEqual(s["pixel_diffs"], 0, label)
            self.assertEqual(s["total_changed_channels"], 0, label)
            self.assertEqual(s["total_changed_pixels"], 0, label)
            self.assertEqual(s["total_abs_error"], 0, label)
            self.assertEqual(compare_pdf.compute_exit_code(report, strict=True), 0, label)

    def test_cli_output_baseline_and_no_machine_paths(self):
        out1 = self.work / "run1.json"
        out2 = self.work / "run2.json"
        with contextlib.redirect_stdout(io.StringIO()):
            rc1 = compare_pdf.main([
                "--reference", str(self.ref_dll),
                "--candidate", str(self.cand_dll),
                "--extent", "192",
                "--prefix", "render-audit/",
                "--output", str(out1),
                "--scratch-dir", str(self.work),
            ])
        self.assertEqual(rc1, 0)
        self.assertTrue(out1.is_file())
        raw_text = out1.read_text(encoding="utf-8")
        for forbidden in (
            str(ROOT),
            str(self.ref_dll),
            str(self.cand_dll),
            self.ref_dll.name,
            self.cand_dll.name,
        ):
            self.assertNotIn(forbidden, raw_text)

        data = json.loads(raw_text)
        self.assertGreater(data["summary"]["total_fixtures"], 0)
        self.assertEqual(data["summary"]["failures"], 0)
        self.assertEqual(data["summary"]["status_mismatches"], 0)
        self.assertEqual(data["summary"]["geometry_mismatches"], 0)
        self.assertEqual(data["summary"]["size_mismatches"], 0)

        with contextlib.redirect_stdout(io.StringIO()):
            rc2 = compare_pdf.main([
                "--reference", str(self.ref_dll),
                "--candidate", str(self.cand_dll),
                "--extent", "192",
                "--prefix", "render-audit/",
                "--baseline", str(out1),
                "--output", str(out2),
                "--scratch-dir", str(self.work),
            ])
        self.assertEqual(rc2, 0)
        data2 = json.loads(out2.read_text(encoding="utf-8"))
        self.assertEqual(data2["regression_check"]["regression_count"], 0)

        leftover = [p.name for p in self.work.iterdir() if p.name.startswith("pdf-")]
        self.assertEqual(leftover, [])


if __name__ == "__main__":
    unittest.main()
