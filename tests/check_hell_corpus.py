#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline corpus contracts and scorecard arithmetic. No build, npm or downloads."""
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/hell_corpus"))

import generate  # noqa: E402
import graphics  # noqa: E402
import interactive  # noqa: E402
import metrics  # noqa: E402
from pdf_writer import CATEGORIES  # noqa: E402
import report  # noqa: E402
import typography  # noqa: E402


class Corpus(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.folder = Path(temp.name)
        cls.a, cls.b = (cls.folder / name for name in ("a", "b"))
        cls.manifest = generate.generate(cls.a)
        generate.generate(cls.b)
        cls.rows = cls.manifest["documents"]

    def test_repeatable_manifest_and_bytes(self):
        first = (self.a / "manifest.json").read_bytes()
        self.assertEqual(first, (self.b / "manifest.json").read_bytes())
        self.assertEqual(self.manifest, json.loads(first))
        self.assertEqual(self.manifest["schema"], 1)
        counts = Counter(r["category"] for r in self.rows)
        self.assertEqual(counts, self.manifest["categories"])
        self.assertEqual(set(counts), set(CATEGORIES))
        self.assertGreaterEqual(sum(r["source"] == "generated" for r in self.rows), 220)
        for category, minimum in zip(CATEGORIES, (25, 25, 25, 25, 25, 25, 22, 20, 15, 15), strict=True):
            self.assertGreaterEqual(counts[category], minimum, category)
        for key in ("id", "sha256", "path"):
            self.assertEqual(len(self.rows), len({r[key] for r in self.rows}), key)
        for row in self.rows:
            with self.subTest(case=row["id"]):
                self.assertEqual(set(row), {"id", "category", "path", "source", "tags", "sha256",
                                            "pages", "bytes", "width", "tile"})
                self.assertRegex(row["id"], "^" + row["category"] + r"/[a-z0-9-]+$")
                self.assertEqual(row["path"], row["id"] + ".pdf")
                self.assertIsInstance(row["tags"], list)
                self.assertTrue(row["tags"] and all(isinstance(t, str) and t for t in row["tags"]))
                self.assertIs(type(row["pages"]), int)
                self.assertGreater(row["pages"], 0)
                self.assertTrue(1 <= row["width"] <= 4096)
                if row["tile"]:
                    self.assertEqual(set(row["tile"]), {"x", "y", "w", "h", "scale"})
                    self.assertTrue(all(v > 0 for v in row["tile"].values()))
                for root in (self.a, self.b):
                    data = (root / row["path"]).read_bytes()
                    self.assertEqual(row["bytes"], len(data))
                    self.assertEqual(row["sha256"], sha256(data).hexdigest())
                    self.assertIn(b"%PDF-", data[:1024])
                if row["source"] != "generated":
                    self.assertEqual(row["category"], "real-samples")
                    self.assertEqual(data, (ROOT / row["source"]).read_bytes())

    def test_repository_inventory(self):
        sources = {r["source"] for r in self.rows if r["source"] != "generated"}
        for name in ("atlas", "shs", "stream", "interactive/field-notes"):
            self.assertIn(f"showcase/samples/{name}.pdf", sources)
        safe = {p.relative_to(ROOT).as_posix() for p in (ROOT / "tests/fixtures/pdf-color").glob("*.pdf")
                if not re.search("bad|budget|truncated|degenerate|shading-freeform", p.stem)}
        self.assertEqual({s for s in sources if s.startswith("tests/")}, safe)
        oracle = (ROOT / "tests/fixtures/pdf-color/shading-function-oracle.bin").read_bytes()
        rejected = {f"shading-function-{i}": status for i, status, *_ in struct.iter_unpack("6B", oracle) if status}
        rejected["mixed-rgb-nonisolated"] = 5
        actual = {Path(r["path"]).stem: 6 if "EXR_LIMIT" in r["tags"] else 5 for r in self.rows
                  if "oracle-rejection" in r["tags"]}
        self.assertEqual(actual, rejected)

    def test_offsets_lengths_and_page_counts(self):
        for row in self.rows:
            if row["source"] != "generated" or row["category"] == "recovery-damaged":
                continue
            with self.subTest(case=row["id"]):
                data = (self.a / row["path"]).read_bytes()
                tail = re.search(rb"startxref\n(\d+)\n%%EOF\n\Z", data)
                offset = int(tail[1])
                xref = data[offset:].splitlines()
                self.assertEqual(xref[0], b"xref")
                size = int(xref[1].split()[1])
                self.assertEqual(xref[2], b"0000000000 65535 f ")
                positions = [int(line[:10]) for line in xref[3:2+size]] + [offset]
                self.assertEqual(len(positions), size)
                for i, (a, b) in enumerate(zip(positions, positions[1:]), 1):
                    obj = data[a:b]
                    self.assertTrue(obj.startswith(f"{i} 0 obj\n".encode()))
                    self.assertTrue(obj.endswith(b"\nendobj\n"))
                    if b"\nstream\n" in obj:
                        header, body = obj.split(b"\nstream\n", 1)
                        length = int(re.search(rb"/Length (\d+)", header)[1])
                        self.assertEqual(body[length:], b"\nendstream\nendobj\n")
                self.assertEqual(row["pages"], len(re.findall(rb"/Type /Page\b", data)))
                self.assertIn(f"/Count {row['pages']} /Kids".encode(), data)

    def read(self, key):
        return (self.a / (key + ".pdf")).read_bytes()

    def test_codecs_and_embedded_fonts(self):
        for channels, space in ((1, "gray"), (3, "rgb"), (4, "cmyk")):
            for bits in (1, 2, 4, 8, 16):
                data = self.read(f"images-compression/flate-{space}-{bits}")
                body = data.split(b"\nstream\n", 1)[1].split(b"\nendstream")[0]
                self.assertIn(f"/BitsPerComponent {bits}".encode(), data)
                self.assertEqual(len(zlib.decompress(body)), 23*((37*bits*channels+7)//8))
        for i in range(4):
            data = self.read(f"images-compression/jbig2-template-{i}")
            body = data.split(b"\nstream\n", 1)[1]
            self.assertIn(b"/JBIG2Decode", data)
            self.assertEqual(body[30+4], 38)  # immediate generic region
            self.assertEqual(body[30+11+17], i << 1)
        self.assertIn(b"/JBIG2Globals", self.read("images-compression/jbig2-globals"))
        for face, gids in (("primary", {2, 3}), ("fallback", {3, 6})):
            font = typography.subset(face, gids)
            words = struct.unpack(f">{len(font)//4}I", font)
            self.assertEqual(sum(words) & 0xffffffff, 0xb1b0afba)
        self.assertIn(b"<75324e594e597532>", self.read("fonts-multilingual/cjk-identity"))
        self.assertIn(b"<d83dde00>", self.read("fonts-multilingual/cid-surrogate"))

    def test_coverage_is_executable_content(self):
        self.assertEqual(len(graphics.MODES), 16)
        for mode in graphics.MODES:
            data = self.read("color-blending/blend-" + mode.lower())
            self.assertIn(f"/BM /{mode} ".encode(), data)
            self.assertIn(b"/B0 gs", data)
        for kind in (4, 5, 6, 7):
            data = self.read(f"vectors-shadings/mesh-{kind}")
            self.assertIn(f"/ShadingType {kind}".encode(), data)
            self.assertIn(b"/S sh", data)
        for category, names in (("forms-navigation", interactive.FIELDS), ("annotations", interactive.ANNOTATIONS)):
            for name in names:
                for variant in ("ap", "no-ap"):
                    data = self.read(f"{category}/{name.lower()}-{variant}")
                    self.assertEqual(b"/AP <<" in data, variant == "ap")
                    self.assertIn(b"/Annots [", data)
                    if category == "forms-navigation":
                        self.assertIn(b"/AcroForm << /Fields [", data)
                        self.assertIn(b"/V " + interactive.FIELDS[name][2].encode(), data)
                    else:
                        self.assertIn(f"/Subtype /{name} ".encode(), data)
        self.assertEqual(self.read("stress-scale/text-2000").count(b") Tj"), 2000)
        self.assertEqual(self.read("stress-scale/paths-2000").count(b" re f"), 2000)
        self.assertEqual(self.read("stress-scale/form-depth-48").count(b"/Subtype /Form"), 48)
        self.assertEqual(self.read("stress-scale/stations-50").count(b"/Type /Page "), 50)
        self.assertEqual(sum(bool(r["tile"]) for r in self.rows), 3)
        self.assertNotIn(b"startxref", self.read("recovery-damaged/missing-startxref"))
        self.assertIn(b"/Prev ", self.read("recovery-damaged/incremental-torn"))
        for variant, relative in (("physical", False), ("relative", True)):
            data = self.read("recovery-damaged/preamble-" + variant)
            pos = int(data.split(b"startxref\n")[1].splitlines()[0])
            self.assertEqual(pos + (data.index(b"%PDF") if relative else 0), data.index(b"xref\n"))

    def test_widget_values_and_states(self):
        for kind, (_, flags, value, _) in interactive.FIELDS.items():
            for variant in ("ap", "no-ap"):
                data = self.read(f"forms-navigation/{kind}-{variant}").decode("latin-1")
                self.assertIn(f"/Ff {flags} /V {value} /DV {value}", data)
                self.assertIn("/NeedAppearances " + ("true" if variant == "no-ap" else "false"), data)
                if kind in ("checkbox", "radio"):
                    states = re.findall(r"/AS /(\w+)", data)
                    self.assertEqual(states, ["North", "Off"] if kind == "radio" else ["Yes"])
                    self.assertEqual(len(re.findall(r"/Parent 4 0 R", data)), len(states))
                if variant == "ap":
                    self.assertIn("/Subtype /Form", data)

    def test_navigation_and_structure(self):
        for name, style in (("roman", b"/S /r"), ("alpha", b"/S /A"), ("prefix", b"/P (Bank-)"),
                            ("decimal", b"/S /D /St 19")):
            data = self.read("forms-navigation/labels-" + name)
            self.assertIn(b"/PageLabels << /Nums [0 << " + style, data)
        outlines = self.read("forms-navigation/nested-outlines")
        self.assertIn(b"/Type /Outlines /First ", outlines)
        self.assertRegex(outlines, rb"/Title \(Bridge\) /Parent \d+ 0 R /First \d+ 0 R /Last \d+ 0 R")
        self.assertIn(b"/S /GoTo /D [", self.read("forms-navigation/goto"))
        self.assertIn(b"/Dest /station", self.read("forms-navigation/named-dest"))
        self.assertIn(b"/Names << /Dests << /Names [(station)", self.read("forms-navigation/names-tree"))
        for kind, scheme in (("safe", b"https://"), ("unsafe", b"javascript:")):
            data = self.read("forms-navigation/uri-" + kind)
            self.assertIn(b"/S /URI /URI (" + scheme, data)
            self.assertNotIn(b"/S /JavaScript", data)
        for role in ("p", "figure"):
            data = self.read("forms-navigation/tagged-" + role)
            self.assertIn(b"/StructTreeRoot /K [", data)
            self.assertIn(b"/StructParents 0", data)
            self.assertIn(b"/ParentTree << /Nums [0 [", data)
            self.assertEqual(re.findall(rb"/MCID (\d+)", data), [b"0", b"1"])

    def test_equivalent_codec_captures(self):
        # Independent encodings of the same card should give the same *within-engine*
        # raster, even if resampling and antialiasing differ between engines.
        data = json.loads((ROOT / "tools/hell_corpus/baseline.json").read_bytes())
        cards = {Path(r["id"]).name: r for r in data["documents"] if r["category"] == "images-compression"}
        groups = (("jbig2-mmr", *(f"jbig2-template-{i}" for i in range(4))), ("fax-g3", "fax-g4"),
                  ("flate-rgb-8", "ascii85", "hex", "run-length", "filter-chain"))
        for engine in report.ENGINES:
            controls = set()
            for group in groups:
                captures = [cards[key][engine] for key in group]
                self.assertTrue(all(r["rendered"] and not r.get("white_targets") for r in captures))
                hashes = {r["rgba_sha256"] for r in captures}
                self.assertEqual(len(hashes), 1, (engine, group))
                controls.update(hashes)
            self.assertEqual(len(controls), len(groups))

    def test_published_evidence(self):
        raw = (ROOT / "tools/hell_corpus/baseline.json").read_bytes()
        data = json.loads(raw)
        self.assertFalse(data["run"]["selection"])
        self.assertEqual(data["run"]["pdfjs"], "6.5.438")
        self.assertEqual(data["run"]["canvas"], "1.0.13")
        self.assertEqual(data["run"]["revision"], "f9f6fdc11293127ab84e20711543e74b3bb9e149")
        # Recreate the published run's manifest without changing the live oracle.
        # That revision charged the same indirect sample stream three times.
        historical = json.loads((self.a / "manifest.json").read_bytes())
        shared = next(r for r in historical["documents"] if r["id"] == "real-samples/shading-function-47")
        self.assertEqual(shared["sha256"], "60a5e8ee6a2cd017f218fc59211cc28d60afa52fa745faa5ba4caa840ef3d3c1")
        self.assertEqual(shared["tags"], ["pdf-color", "shading"])
        shared["tags"].extend(["oracle-rejection", "EXR_LIMIT"])
        for result, row in zip(data["documents"], historical["documents"], strict=True):
            for key in ("id", "category", "path", "tags", "source", "pages", "tile", "width"):
                self.assertEqual(result[key], row[key], row["id"])
        # Different deflate implementations can emit different, equivalent streams.
        if data["run"].get("zlib") == zlib.ZLIB_RUNTIME_VERSION:
            published = json.dumps(historical, ensure_ascii=False, indent=2) + "\n"
            manifest_hash = sha256(published.encode("utf-8")).hexdigest()
            self.assertEqual(data["run"]["manifest_sha256"], manifest_hash)
        control_bytes = (ROOT / "tools/hell_corpus/baseline.controls.json").read_bytes()
        checks = json.loads(control_bytes)
        self.assertEqual(len(checks["documents"]), 37)
        probe = ROOT / "tools/hell_corpus/probe_content.py"
        self.assertEqual(checks["probe_sha256"], sha256(probe.read_bytes()).hexdigest())
        for entry in checks["documents"]:
            if entry["id"] == report.DINGBATS:
                for engine in report.ENGINES:
                    self.assertEqual(entry[engine]["regions"], 12)
                continue
            pdf = self.read(entry["id"])
            start = pdf.index(b"/Annots [")
            end = pdf.index(b"]", start) + 1
            control = pdf[:start] + b" "*(end-start) + pdf[end:]
            self.assertEqual(sha256(control).hexdigest(), entry["sha256"])
        with self.assertRaisesRegex(ValueError, "unrelated"):
            report.check_controls(data, "0"*64, checks)
        markdown, stats = report.render(data, sha256(raw).hexdigest(), control_bytes)
        self.assertEqual(stats["All"]["documents"], len(self.rows))
        self.assertEqual(stats, json.loads((ROOT / "tools/hell_corpus/baseline.summary.json").read_bytes()))
        self.assertEqual(markdown, (ROOT / "docs/validation/PDFJS_200_BENCHMARK.md").read_text(encoding="utf-8"))
        fingerprint = report.outcome_digest(data)
        row = data["documents"][0]
        row["native"]["timings"][0][0] += 1
        row["native"]["peak_mib"] += 1
        self.assertEqual(report.outcome_digest(data), fingerprint)
        row["native"]["rgba_sha256"] = "0" * 64
        self.assertNotEqual(report.outcome_digest(data), fingerprint)
        data["documents"].pop()
        with self.assertRaisesRegex(ValueError, "manifest"):
            report.validate(data)


class Arithmetic(unittest.TestCase):
    def test_unicode_distance(self):
        self.assertEqual(metrics.normalize("  e\u0301 \r\n\t甲  "), "é 甲")
        self.assertEqual(metrics.distance("kitten", "sitting"), 3)
        self.assertEqual(metrics.distance("𠀀😀", "😀"), 1)
        self.assertEqual(metrics.distance("ab"*130, "ba"*130), 2)
        self.assertEqual(metrics.text_metrics(["x", ""], ["", "x"])["similarity"], 0)
        self.assertEqual(metrics.text_metrics([""], [""])["similarity"], 1)
        self.assertRaises(ValueError, metrics.text_metrics, ["a"], [])

    def test_ssim_and_pixel_exact(self):
        try:
            import numpy as np
        except ImportError:
            self.skipTest("NumPy is only required for pixel measurements")
        x = np.zeros((9, 13, 4), dtype=np.uint8)
        x[:, :, 3] = 255
        y = x.copy()
        self.assertEqual(metrics.visual(x, y), dict(ssim=1, mae=0, changed=0, pixels=117))
        y[:, :, :3] = 255
        self.assertAlmostEqual(metrics.visual(x, y)["ssim"], 2.55**2/(255**2+2.55**2))
        y = x.copy()
        y[8, 12, 0] = 63
        diff = metrics.visual(x, y)
        self.assertEqual(diff["changed"], 1)
        self.assertAlmostEqual(diff["mae"], 63/(3*117))
        self.assertLess(diff["ssim"], 1)
        self.assertRaises(ValueError, metrics.visual, x, y[:8])

    def test_glyph_probe(self):
        try:
            import numpy as np
        except ImportError:
            self.skipTest("NumPy is only required for pixel measurements")
        import probe_content

        canvas = np.full((32, 38, 4), 255, dtype=np.uint8)
        canvas[1:13, 2:14, :3] = 0
        canvas[4:10, 5:11, :3] = 255  # hollow rectangle
        canvas[1:13, 20:32, :3] = 0  # solid
        canvas[17:29, 2:14, :] = canvas[1:13, 2:14, :]
        canvas[17, 7, :3] = 255  # broken top edge
        self.assertEqual(probe_content.dingbats(canvas), {"regions": 3, "boxes": 1})

    def test_pairing_and_denominators(self):
        def row(ours, ref, values):
            def result(ms):
                return dict(opened=bool(ms), rendered=bool(ms), timings=[[1, ms-1]] if ms else [],
                            peak_mib=ms*4, text_ok=bool(ms))
            return dict(pages=1, native=dict(result(ours), vs_pdfjs=values), pdfjs=result(ref))

        a = dict(ssim=.5, mae=5, exact_pct=80, changed=2, text_exact=True, similarity=1, chars_compared=1)
        b = dict(ssim=.9, mae=1, exact_pct=90, changed=1, text_exact=False, similarity=.5, chars_compared=2)
        c = dict(ssim=1, mae=0, exact_pct=100, changed=0, text_exact=True, similarity=1, chars_compared=0)
        cases = [row(6, 12, a), row(8, 8, b), row(10, 5, c), row(0, 4, {}), row(4, 0, {}), row(0, 0, {})]
        cases[0]["native"]["timings"] = [[1, 5], [5, 1], [9, 9]]
        self.assertEqual(report.speed(cases[0]["native"]), 6)
        summary = report.compare(cases, "native")
        self.assertEqual([summary[k] for k in ("both", "only_exr", "only_pdfjs", "neither")], [3, 1, 1, 1])
        self.assertAlmostEqual(summary["render_pct"], 100*4/6)
        self.assertAlmostEqual(summary["ssim"], .8)
        self.assertEqual(summary["mae"], 2)
        self.assertEqual(summary["exact_pct"], 90)
        self.assertEqual(summary["text_exact"], 2)
        self.assertEqual(summary["text_pct"], 50)
        self.assertEqual(summary["similarity"], .75)
        self.assertEqual(summary["median_ms"], 8)
        self.assertEqual(summary["speedup"], 1)
        self.assertEqual(summary["peak_mib"], 32)
        self.assertEqual([summary[k] for k in ("wins", "ties", "gaps")], [1, 1, 1])
        self.assertEqual([summary[k] for k in ("rss_wins", "rss_ties", "rss_gaps")], [1, 1, 1])
        self.assertEqual(report.votes([1.1, 1/1.1, 1.1001, 1/1.1001]), (1, 2, 1))
        triples = [dict(case, wasm=case["native"]) for case in cases]
        common = report.summarize(triples)["native"]["common"]
        self.assertEqual(common["documents"], 3)
        self.assertEqual(common["median_open_ms"], 1)
        self.assertEqual(common["median_render_ms"], 7)
        self.assertEqual(common["median_combined_ms"], 8)
        self.assertEqual(common["p95_combined_ms"], 10)
        self.assertEqual(common["sum_combined_ms"], 24)
        self.assertEqual(common["max_peak_mib"], 40)
        gap = report.compare([row(2, 6, {"geometry_mismatch": True})], "native")
        self.assertEqual(gap["geometry_gaps"], 1)
        self.assertIsNone(gap["speedup"])
        self.assertIsNone(gap["ssim"])
        self.assertIsNone(gap["text_pct"])
        self.assertEqual(report.compare([row(4, 10, a)], "native")["speedup"], 2.5)


if __name__ == "__main__":
    unittest.main(verbosity=2)
