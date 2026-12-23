#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline integrity, denominator and targeted replay checks for the blind sample."""
from collections import Counter
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/hell_corpus"))

import metrics  # noqa: E402
from report import ENGINES, validate_measurements  # noqa: E402
from wild_fetch import SOURCES, load_rows, pdf_path, restore, targets, write_json  # noqa: E402
from wild_probes import examples  # noqa: E402
import wild_report as wild  # noqa: E402
import wild_recheck  # noqa: E402
import wild_full  # noqa: E402
import wild_compare  # noqa: E402
import wild_complete  # noqa: E402
import wild_followup  # noqa: E402
import wild_holdout  # noqa: E402
import wild_scorecard  # noqa: E402
import wild_repair  # noqa: E402
import wild_text  # noqa: E402
import wild_unicode  # noqa: E402
import wild_forms  # noqa: E402
import wild_layout  # noqa: E402
import wild_catalog  # noqa: E402
import signed_samples  # noqa: E402
import wild_replay  # noqa: E402
import wild_scans  # noqa: E402
import integration_report as integrated  # noqa: E402

MANIFEST = wild.PUBLISHED / "manifest.json"
HOLDOUT = wild.PUBLISHED / "holdout/manifest.json"


def evidence(name):
    return json.loads((wild.PUBLISHED / (name + ".json")).read_bytes())


class Sample(unittest.TestCase):
    def test_web_profile_preserves_cmyk_bytes(self):
        import re
        from runpy import run_path
        import zlib

        pack = run_path(str(ROOT/"tools/pack_pdf_tables.py"))["pack_cmyk"]
        original = (ROOT/"src/profiles/default_cmyk.icc.zlib").read_bytes()
        header = pack(original)
        values = header.split("default_cmyk_data[] = {", 1)[1].split("};", 1)[0]
        packed = bytes(map(int, values.strip().removesuffix(",").split(",")))
        self.assertLess(len(packed), len(original))
        # Read the serialized layout and recover each word independently
        # from its transposed index. Neither the packer's input indices nor
        # the C decoder's nested loops are used as the reference.
        planes = zlib.decompress(packed)
        half = len(planes)//2
        words = []
        value = 0
        for high, low in zip(planes[:half], planes[half:]):
            value = (value + (high << 8) + low) & 65535
            words.append(value)
        raw = bytearray()
        layout = header.split("default_cmyk_sections[]={", 1)[1].split("};", 1)[0]
        for fields in re.findall(r"{(\d+),(\d+),(\d+)}", layout):
            end, channels, step = map(int, fields)
            start = len(raw)
            self.assertGreater(end, start)
            self.assertEqual(step % (2*channels), 0)
            groups, rem = divmod(end-start, step)
            self.assertEqual(rem, 0)
            samples = (end-start)//(2*channels)
            for offset in range(0, end-start, 2):
                group, within = divmod(offset, step)
                sample, channel = divmod(within//2, channels)
                pos = start//2 + channel*samples + sample*groups + group
                raw.extend(words[pos].to_bytes(2, "big"))
        self.assertEqual(len(raw), len(planes))
        self.assertEqual(raw, zlib.decompress(original))
        with self.assertRaises(ValueError):
            pack(zlib.compress(b"truncated"))

    def test_packed_unicode_tables(self):
        import re
        from runpy import run_path
        import zlib

        pack = run_path(str(ROOT/"tools/pack_pdf_tables.py"))["pack"]
        for target, filename, tables in (("cjk", "pdf_cmap_cjk.c", 37), ("prep", "pdf_saslprep_data.h", 8)):
            source = (ROOT/"src"/filename).read_text(encoding="utf-8")
            header = pack(source, target)
            values = header.split("char packed[]={", 1)[1].split("};", 1)[0]
            delta = zlib.decompress(bytes(map(int, re.findall(r"\d+", values))))
            layout = re.findall(r"\{\(unsigned char \*\)(\w+),(\d+),(\d+),(\d+)\}", header)
            self.assertEqual(len(layout), tables)
            offset = 0
            for name, count, columns, width in layout:
                count, columns, width = map(int, (count, columns, width))
                original = source.split(name+"[]", 1)[1].split("};", 1)[0]
                expected = [int(x, 0) for x in re.findall(r"0x[0-9a-fA-F]+|\d+", original)]
                self.assertEqual(len(expected), count*columns)
                for c in range(columns):
                    total = 0
                    for i in range(count):
                        word = delta[offset+i:offset+count*width:count]
                        total = (total+int.from_bytes(word, "little")) % (1 << (8*width))
                        self.assertEqual(total, expected[i*columns+c], name)
                    offset += count*width
            self.assertEqual(offset, len(delta))

    def test_packed_glyph_tables(self):
        import re
        from runpy import run_path
        import struct
        import zlib

        source = (ROOT/"src/pdf_font_data.h").read_text(encoding="utf-8")
        pack = run_path(str(ROOT/"tools/pack_pdf_names.py"))["pack"]
        header = pack(source)

        def array(body, name):
            values = body.split(name+"[] = {", 1)[1].split("};", 1)[0]
            return list(map(int, re.findall(r"\d+", values)))

        names = zlib.decompress(bytes(array(header, "pdf_packed_names")))
        self.assertEqual(names, bytes(array(source, "pdf_glyph_names")))
        offsets = [0] + [i+1 for i, b in enumerate(names[:-1]) if not b]
        self.assertEqual(offsets, array(source, "pdf_glyph_offsets"))
        deltas = zlib.decompress(bytes(array(header, "pdf_packed_agl")))
        glyphs = source.split("pdf_agl[] = {", 1)[1].split("};", 1)[0]
        expected = {int(k): int(v, 0) for k, v in re.findall(r"\{(\d+),(0x[0-9a-f]+|\d+)\}", glyphs)}
        value = 0
        for i, delta in enumerate(struct.unpack(f"<{len(offsets)}H", deltas)):
            value = (value+delta) & 0xffff
            self.assertEqual(value, expected.get(i, 0xffff), i)
        first = re.search(r"\{\d+,(0x[0-9a-f]+|\d+)\}", glyphs)
        with self.assertRaisesRegex(ValueError, "sentinel"):
            pack(source.replace(glyphs, glyphs[:first.start(1)]+"0xffff"+glyphs[first.end(1):]))

    def test_integrated_replay(self):
        forms = evidence("forms/irs-forms")
        results = evidence("full/replay")
        wild_replay.check(results, forms)
        for label, pages in (("first", 6729), ("second", 6821)):
            row = results["cohorts"][label]
            self.assertEqual(row["summary"]["sampled_pages"], pages)
            for engine in ENGINES:
                self.assertEqual(row["summary"][engine]["rendered"], 500)
            self.assertEqual(row["summary"]["pixels_agreement"], [500, 500])
            self.assertEqual(row["summary"]["text_agreement"], [500, 500])
        bad = deepcopy(results)
        bad["cohorts"]["first"]["outcomes_sha256"] = "0"*64
        with self.assertRaisesRegex(ValueError, "outcomes"):
            wild_replay.check(bad, forms)
        bad = deepcopy(results)
        change = next(iter(bad["cohorts"]["first"]["changes"].values()))
        change["comparison"]["ssim"] = 1
        with self.assertRaisesRegex(ValueError, "Only text"):
            wild_replay.check(bad, forms)
        bad = deepcopy(results)
        bad["cohorts"]["first"]["raw"]["variants"] = "0"*64
        with self.assertRaisesRegex(ValueError, "Unicode"):
            wild_replay.check(bad, forms)

    def test_catalog_snapshots(self):
        report = evidence("forms/catalog")
        self.assertEqual(wild_catalog.check(report), dict(inspected=814, encrypted=186, layer_files=5,
                         layers=9, signature_files=2, unsigned=3, leaves=30150))
        forms = evidence("forms/irs-forms")
        self.assertEqual(report["native_sha256"], forms["library"])
        self.assertEqual(report["wasm_sha256"], forms["wasm"])
        bad = deepcopy(report)
        bad["layers"][bad["encrypted"][0]] = 1
        with self.assertRaisesRegex(ValueError, "layers"):
            wild_catalog.check(bad)
        bad = deepcopy(report)
        bad["unsigned"].popitem()
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            wild_catalog.check(bad)
        bad = deepcopy(report)
        bad["encrypted"].pop()
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            wild_catalog.check(bad)

    def test_authenticated_catalog(self):
        report = evidence("forms/authenticated")
        self.assertEqual(wild_catalog.check(report), dict(inspected=1000, encrypted=186, layer_files=191,
                         layers=204, signature_files=2, unsigned=3, leaves=30150))
        self.assertEqual(sum(report["layers"][name] for name in report["encrypted"]), 195)
        bad = deepcopy(report)
        bad["layer_labels"][bad["encrypted"][0]] = "00"*32
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            wild_catalog.check(bad)

    def test_external_signatures(self):
        report = evidence("forms/signed")
        self.assertEqual(signed_samples.check(report), dict(documents=12, current=10, earlier=12, timestamps=1))
        catalog = evidence("forms/catalog")
        for key in ("native_sha256", "wasm_sha256"):
            self.assertEqual(report[key], catalog[key])
        for field, value, message in (("current", "valid", "prior"),
                                      ("changed", "valid", "detached CMS"),
                                      ("revision", "unsupported", "detached CMS")):
            bad = deepcopy(report)
            earlier = next(item for d in bad["documents"] for item in d["signatures"]
                           if item["current"] == "incomplete-coverage")
            earlier[field] = value
            with self.assertRaisesRegex(ValueError, message):
                signed_samples.check(bad)
        bad = deepcopy(report)
        bad["documents"].pop()
        with self.assertRaisesRegex(ValueError, "Incomplete sample"):
            signed_samples.check(bad)

    def test_document_timestamps(self):
        report = evidence("forms/verified-signatures")
        self.assertEqual(report["schema"], 2)
        self.assertEqual(signed_samples.check(report), dict(documents=12, current=10, earlier=12, timestamps=1))
        stamp = next(s for doc in report["documents"] for s in doc["signatures"] if "timestamp_utc" in s)
        stamp["changed"] = "valid"
        with self.assertRaisesRegex(ValueError, "timestamp"):
            signed_samples.check(report)

    def test_xfa_template_geometry(self):
        report = evidence("forms/layout")
        self.assertEqual(wild_layout.check(report), dict(files=200, declared=34472, instances=34561,
                         widgets=33297, bound=31796, unique_paths=29106, leaves=30150, dynamic=7,
                         plain=32151, computed=27, unsupported=0, unresolved=2383, invalid=0,
                         dynamic_pages=41, controls=1154))
        for column, expected in (("web", "Web parity"), ("body_controls", "dynamic controls"),
                                 ("missing_sources", "missing sources")):
            bad = deepcopy(report)
            row = next(x for x in bad["documents"] if x["dynamic"])
            if column == "web":
                row[column] = "0"*64
            elif column == "body_controls":
                row[column][0] += 1
            else:
                row[column] += 1
            with self.assertRaisesRegex(ValueError, expected):
                wild_layout.check(bad)

    def test_xfa_snapshots(self):
        results = evidence("forms/irs-forms")
        summary = wild_forms.check(results)
        self.assertEqual(summary, dict(files=200, pages=710, acroforms=200, with_permissions=200,
                                       with_order=0, nonempty_snapshots=187, fields=30150, populated=3898,
                                       packet_types={"array": 197, "no-datasets": 3}))
        bad = deepcopy(results)
        bad["documents"][0]["reference"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            wild_forms.check(bad)
        bad = deepcopy(results)
        bad["documents"].pop()
        with self.assertRaises(ValueError):
            wild_forms.check(bad)

    def test_locked_prefixes(self):
        self.assertEqual(sha256(MANIFEST.read_bytes()).hexdigest(),
                         "8fdf277376aa3c6c7fc752e353e5356df00b1ba8918bce8bef0a86b1fad6f7a8")
        rows = wild.audit_selection(MANIFEST)
        self.assertEqual(Counter(r["category"] for r in rows), dict.fromkeys(SOURCES, 100))
        self.assertEqual(sum(len(r["indices"]) for r in rows), 906)
        self.assertEqual(sum(r["pages"] for r in rows), 6729)
        baseline = json.loads((wild.PUBLISHED.parent / "baseline.json").read_bytes())
        known = {r["sha256"] for r in baseline["documents"]}
        self.assertFalse(known.intersection(r["sha256"] for r in rows))

    def test_targeting(self):
        self.assertEqual([targets(n) for n in (None, 1, 2, 3, 10)], [[0], [0], [0, 1], [0, 1], [0, 5]])
        plan = json.loads(MANIFEST.read_bytes())
        plan["documents"][0]["indices"] = [0, 1]
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "manifest.json"
            write_json(path, plan)
            with self.assertRaisesRegex(ValueError, "invalid sample"):
                load_rows(path)

    def test_drift_does_not_replace_input(self):
        row = load_rows(MANIFEST)[0]
        with TemporaryDirectory() as tmp:
            path = pdf_path(Path(tmp), row["sha256"])
            path.parent.mkdir()
            path.write_bytes(b"old")
            with self.assertRaisesRegex(ValueError, "source drift"):
                restore(Path(tmp), row)
            self.assertEqual(path.read_bytes(), b"old")

    def test_sampled_slots(self):
        try:
            import numpy  # noqa: F401
        except ImportError:
            self.skipTest("NumPy needed for the capture contract")
        raw = dict(pages=7, text=["A", "B"], surfaces=[], timings=[[1, 2]], errors=[])
        row = dict(indices=[0, 3], pages=7, tile=None)
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for i in (0, 1):
                data = bytes((0, i, 0, 255))
                (folder / f"{i}.rgba").write_bytes(data)
                raw["surfaces"].append(dict(slot=i, width=1, height=1, hash=sha256(data).hexdigest()))
            good = metrics.capture(folder, row, raw, 1)
            self.assertTrue(good[0]["rendered"] and good[0]["text_ok"])
            self.assertEqual(good[0]["pages"], 7)
            wrong = metrics.capture(folder, row, dict(raw, pages=6), 1)
            self.assertFalse(wrong[0]["rendered"] or wrong[0]["text_ok"])
            incomplete = metrics.capture(folder, row, dict(raw, surfaces=raw["surfaces"][1:]), 1)
            self.assertFalse(incomplete[0]["rendered"])
            self.assertNotIn("timings", incomplete[0])
            paired = metrics.compare(incomplete, good, folder, folder)
            self.assertTrue(paired["text_exact"])
            self.assertNotIn("ssim", paired)


class Evidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.raw = (wild.PUBLISHED / "results.json").read_bytes()
        cls.data = json.loads(cls.raw)
        cls.rows = cls.data["documents"]

    def test_replay(self):
        run = self.data["run"]
        self.assertEqual(run["revision"], "8a5b6a8e577b0133d2b660ef01619491091a1920")
        self.assertEqual((run["pdfjs"], run["selection"], run["rounds"]), ("6.5.438", [], 3))
        md, stats = wild.render(self.data, sha256(self.raw).hexdigest(), MANIFEST)
        self.assertEqual(stats, json.loads((wild.PUBLISHED / "summary.json").read_bytes()))
        self.assertEqual(md, (ROOT / "docs/validation/PDFJS_WILD_500.md").read_text(encoding="utf-8"))
        self.assertEqual(len(self.rows), 500)
        for r in self.rows:
            for engine in ENGINES:
                self.assertFalse({"text", "surfaces", "file", "output"} & r[engine].keys())

    def test_missing_or_reordered_measurements(self):
        for rows in (self.rows[:-1], list(reversed(self.rows))):
            with self.assertRaises(ValueError):
                wild.validate(dict(self.data, documents=rows), MANIFEST)
        edited = deepcopy(self.rows[0])
        edited["native"]["targets"] = 0
        with self.assertRaises(ValueError):
            wild.validate(dict(self.data, documents=[edited, *self.rows[1:]]), MANIFEST)

    def test_selected_repetition(self):
        row = deepcopy(self.rows[0])
        repeat = dict(self.data, documents=[row], run=dict(self.data["run"], selection=[row["id"]]))
        row["native"]["timings"][0][0] += 1
        wild.validate(repeat, MANIFEST)
        wild.compare_repeat(self.data, repeat)
        row["native"]["rgba_sha256"] = "0"*64
        with self.assertRaisesRegex(ValueError, "outcomes changed"):
            wild.compare_repeat(self.data, repeat)

    def test_errors_count_files(self):
        records = wild.issues(self.rows)
        for errors in records.values():
            for ids in errors.values():
                self.assertEqual(len(ids), len(set(ids)))
        for e in ENGINES:
            self.assertEqual({r["id"] for r in self.rows if r[e].get("errors")},
                             {doc for issue in records.values() for doc in issue.get(e, [])})

    def test_compatibility_recheck(self):
        evidence = json.loads((wild.PUBLISHED / "recheck.json").read_bytes())
        rows = wild_recheck.replay(self.raw, evidence)
        recovered = set()
        for old, new in zip(self.rows, rows, strict=True):
            if old["category"] == "acl-archive" or old["id"] == "court/594us1r53_0pm1":
                self.assertFalse(old["native"]["rendered"])
                self.assertTrue(new["native"]["rendered"] and new["native"]["text_ok"], new["id"])
                self.assertFalse(new["native"].get("white_targets"))
                self.assertIn("ssim", new["native"]["vs_pdfjs"])
                self.assertEqual(new["native"], new["wasm"])
                recovered.add(new["id"])
        self.assertEqual(set(evidence["changed"]), recovered)
        self.assertEqual(len(recovered), 101)
        self.assertEqual(evidence["after"]["rendered"], 477)
        self.assertEqual(evidence["after"]["text_ok"], 498)
        changed = deepcopy(rows[0])
        changed["native"]["rgba_sha256"] = "0"*64
        with self.assertRaisesRegex(ValueError, "changed native"):
            wild_recheck.differences(self.rows[:1], [changed])

    def test_final_recheck(self):
        previous = (wild.PUBLISHED / "recheck.json").read_bytes()
        final = json.loads((wild.PUBLISHED / "recheck-500.json").read_bytes())
        rows = wild_recheck.replay(self.raw, final, previous)
        self.assertEqual(set(final["changed"]), {r["id"] for r in wild_full.targets()})
        self.assertEqual(len(final["changed"]), 23)
        self.assertEqual(final["before"], json.loads(previous)["after"])
        scores = final["after"]
        self.assertEqual((scores["rendered"], scores["captured_pages"], scores["text_ok"]), (500, 906, 500))
        self.assertEqual((scores["visual_pairs"], scores["exits"], scores["timeouts"]), (500, 0, 0))
        for row in rows:
            for engine in ("native", "wasm"):
                self.assertFalse(row[engine].get("white_targets") or row[engine].get("errors"), row["id"])
        with self.assertRaisesRegex(ValueError, "missing preceding"):
            wild_recheck.replay(self.raw, final)
        with self.assertRaisesRegex(ValueError, "wrong preceding"):
            wild_recheck.replay(self.raw, final, previous + b" ")

    def test_full_follow_up(self):
        final = json.loads((wild.PUBLISHED / "recheck-500.json").read_bytes())
        full = json.loads((wild.PUBLISHED / "full-23.json").read_bytes())
        wild_full.validate(full)
        for key in ("native_sha256", "wasm_sha256", "previous_sha256", "runner_sha256"):
            self.assertEqual(final[key], full["run"][key])
        for key in ("manifest_sha256", "pdfjs_zip_sha256"):
            self.assertEqual(self.data["run"][key], full["run"][key])
        self.assertEqual(full["run"]["rounds"], 0)
        self.assertEqual(full["score"]["captured_pages"], 342)
        self.assertEqual(full["score"]["visual_pairs"], 23)
        self.assertEqual(full["score"]["text_ok"], 23)
        for row in full["documents"]:
            for engine in ENGINES:
                self.assertFalse(row[engine].get("white_targets"), row["id"])
        incomplete = deepcopy(full)
        incomplete["documents"][0]["indices"].pop()
        with self.assertRaisesRegex(ValueError, "unexpected full-paper target"):
            wild_full.validate(incomplete)

    def test_paired_probes(self):
        results = json.loads((wild.PUBLISHED / "probes.json").read_bytes())
        for key in ("native_sha256", "wasm_sha256", "pdfjs_zip_sha256"):
            self.assertEqual(results[key], self.data["run"][key])
        for key, variant, blob in examples():
            sample = results["probes"][key]
            record = sample["variant" if variant else "control"]
            if key != "image-padding":  # compressed bytes can differ with zlib
                self.assertEqual(sha256(blob).hexdigest(), record["sha256"])
            for engine in ENGINES:
                if not variant or engine == "pdfjs":
                    self.assertTrue(record[engine]["rendered"] and record[engine]["text_ok"])
                else:
                    self.assertFalse(record[engine]["rendered"])
                    self.assertEqual(record[engine]["text_ok"], key == "image-padding")
                    cause = {"ocr-widths": "requires Widths", "stream-join": "'RGBT'",
                             "image-padding": "Invalid PDF image dictionary"}[key]
                    self.assertIn(cause, record[engine]["errors"][0])
                for field in ("text_sha256", "rgba_sha256"):
                    if field in record[engine]:
                        self.assertEqual(record[engine][field], sample["control"][engine][field])

    def test_repaired_probes_and_paper(self):
        current = json.loads((wild.PUBLISHED / "repaired-probes.json").read_bytes())
        initial = json.loads((wild.PUBLISHED / "probes.json").read_bytes())
        evidence = json.loads((wild.PUBLISHED / "recheck.json").read_bytes())
        for key in ("native_sha256", "wasm_sha256"):
            self.assertEqual(current[key], evidence[key])
        self.assertEqual(current["pdfjs_zip_sha256"], initial["pdfjs_zip_sha256"])
        for key, old in initial["probes"].items():
            pair = current["probes"][key]
            self.assertEqual(pair["control"], old["control"])
            self.assertEqual(pair["variant"]["sha256"], old["variant"]["sha256"])
            for engine in ENGINES:
                self.assertEqual(pair["variant"][engine], pair["control"][engine])
        paper = current["paper"]
        original = next(r for r in self.rows if r["id"] == "acl-archive/P88-1001")
        self.assertEqual(paper["sha256"], original["sha256"])
        self.assertEqual(paper["indices"], list(range(original["pages"])))
        self.assertEqual(paper["native"], paper["wasm"])
        for engine in ENGINES:
            self.assertTrue(paper[engine]["text_ok"] and paper[engine]["rendered"])
            self.assertEqual(paper[engine]["targets"], original["pages"])
            self.assertFalse(paper[engine].get("white_targets"))

    def test_public_probe_attribution(self):
        observed = json.loads((wild.PUBLISHED / "probes.json").read_bytes())["observed"]
        archived = {r["id"]: r for r in self.rows if r["category"] == "acl-archive"}
        self.assertEqual(set(observed["archive"]), set(archived))
        joins = 0
        for key, pages in observed["archive"].items():
            self.assertEqual(set(pages), {str(index+1) for index in archived[key]["indices"]})
            for page, flags in pages.items():
                self.assertTrue(flags["ccitt"] and flags["invisible_text"] and flags["no_widths"])
                joins += flags["rg_bt"]
                for engine in ("native", "wasm"):
                    errors = archived[key][engine].get("errors", [])
                    self.assertEqual(flags["rg_bt"], any(s.startswith(f"render p{page} / ") and
                                                         "'RGBT'" in s for s in errors))
        self.assertEqual(joins, 83)
        padding = observed["padding"]
        self.assertEqual(padding["expected"], ((padding["width"] + 7) // 8) * padding["height"])
        self.assertEqual(padding["actual"] - padding["expected"], 16)
        self.assertTrue(padding["zero_tail"])


class FullDocuments(unittest.TestCase):
    def test_composed_unicode(self):
        def stage(name):
            first, second = (evidence(f"unicode/{key}-{name}") for key in ("first", "second"))
            return first, wild_unicode.check_pair(first, second)

        default, plain = stage("compose")
        five, matched = stage("compose-five")
        seven, extended = stage("compose-seven")
        old, prior = stage("variants")
        _, fallback = stage("repaired")
        self.assertFalse(default["supplied_faces"])
        self.assertEqual(len(five["supplied_faces"]), 5)
        self.assertEqual(len(seven["supplied_faces"]), 7)
        self.assertEqual(five["supplied_faces"], old["supplied_faces"])
        self.assertEqual(five["supplied_faces"], seven["supplied_faces"][:5])
        for key in "native_sha256", "wasm_sha256":
            self.assertEqual(five[key], default[key])
            self.assertEqual(seven[key], default[key])
        for before, after, counts in ((fallback, plain, (811, 2, 16, 24)),
                                      (prior, matched, (74, 2, 4, 6)),
                                      (prior, extended, (41, 0, 3, 3))):
            stats = wild_unicode.stats(after)
            self.assertEqual((stats["files"], stats["pages"]), (1000, 13550))
            self.assertEqual((stats["replacements"], stats["nul"], stats["files_with_replacements"],
                              stats["pages_with_replacements"]), counts)
            for a, b in zip(before, after, strict=True):
                if not a["problems"]:
                    self.assertEqual(a["text_sha256"], b["text_sha256"], a["id"])
                pages = {n: (bad, nul) for n, bad, nul in a["problems"]}
                for n, bad, nul in b["problems"]:
                    self.assertIn(n, pages)
                    self.assertLessEqual(bad, pages[n][0])
                    self.assertLessEqual(nul, pages[n][1])

    def test_unicode_all_pages(self):
        base = wild.PUBLISHED / "unicode"
        self.assertEqual(wild_unicode.report(base), (base / "README.md").read_text(encoding="utf-8"))
        checked = []
        for name, bad, nul, affected in (("original", 12363, 2110, 199), ("repaired", 968, 2, 36),
                                          ("fonts", 527, 2, 34), ("variants", 242, 2, 27)):
            first, second = (evidence(f"unicode/{key}-{name}") for key in ("first", "second"))
            rows = wild_unicode.check_pair(first, second)
            stats = wild_unicode.stats(rows)
            self.assertEqual((stats["files"], stats["pages"]), (1000, 13550))
            self.assertEqual((stats["replacements"], stats["nul"], stats["files_with_replacements"]),
                             (bad, nul, affected))
            for engine in ("native_sha256", "wasm_sha256"):
                if name == "original":
                    self.assertEqual(first[engine], evidence("full/first")["run"][engine])
                if name == "fonts":
                    self.assertEqual(first[engine], evidence("unicode/first-repaired")[engine])
            checked.append(rows)
        for a, b, c, latest in zip(*checked, strict=True):
            if not a["problems"]:
                self.assertEqual(a["text_sha256"], b["text_sha256"], b["id"])
                self.assertEqual(a["text_sha256"], c["text_sha256"], c["id"])
            if not c["problems"]:
                self.assertEqual(latest["text_sha256"], c["text_sha256"], latest["id"])
            self.assertEqual(latest["characters"], c["characters"], latest["id"])
        first["documents"][0]["text_sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "parity digest"):
            wild_unicode.check_pair(first, second)

    def test_text_recovery(self):
        before, after = evidence("text-before"), evidence("text-audit")
        locked = load_rows(MANIFEST)
        for stage, ref, failed, docs, replacements in (
                (before, evidence("recheck-500"), 25, 19, 78976),
                (after, evidence("final-6729")["run"], 0, 0, 6398)):
            self.assertEqual(stage["native_sha256"], ref["native_sha256"])
            self.assertEqual(stage["manifest_sha256"], sha256(MANIFEST.read_bytes()).hexdigest())
            self.assertEqual(stage["page_base"], 1)
            summary = wild_text.summary(stage["documents"])
            self.assertEqual(summary, stage["summary"])
            self.assertEqual((summary["files"], summary["pages"]), (500, 6729))
            self.assertEqual((summary["failed_text_pages"], summary["files_with_text_errors"],
                              summary["replacement_characters"]), (failed, docs, replacements))
            for row, source in zip(stage["documents"], locked, strict=True):
                for key in ("sha256", "id", "pages"):
                    self.assertEqual(row[key], source[key])
                for key in ("text_errors", "replacements"):
                    pages = [err["page"] for err in row[key]]
                    self.assertEqual(pages, sorted(set(pages)))
                    self.assertTrue(all(1 <= p <= row["pages"] for p in pages))
            court = next(r for r in stage["documents"] if r["id"] == "court/594us1r53_0pm1")
            self.assertEqual(sum(v["replacements"] for v in court["replacements"]), 72642 if failed else 0)

        pins = {r["sha256"]: [v["page"] - 1 for v in r["text_errors"]]
                for r in before["documents"] if r["text_errors"]}
        old, fixed = evidence("text-pages-before"), evidence("text-pages-after")
        for stage, ref in ((old, evidence("recheck-500")), (fixed, evidence("all-6729")["run"])):
            for k in ("native_sha256", "wasm_sha256"):
                self.assertEqual(stage[k], ref[k])
            rows = stage["documents"]
            validate_measurements(rows, dict(rounds=0, idle_percent=100), sampled=True)
            self.assertEqual(len(rows), 19)
            self.assertEqual({r["sha256"]: r["indices"] for r in rows}, pins)
            for e in ENGINES:
                passed = stage is fixed or e == "pdfjs"
                self.assertEqual(sum(r[e]["targets"] for r in rows), 25 if passed else 0)
                self.assertTrue(all(r[e]["text_ok"] == passed for r in rows))
        for a, b in zip(old["documents"], fixed["documents"], strict=True):
            self.assertEqual(a["id"], b["id"])
            for k in ("text_sha256", "rgba_sha256"):
                self.assertEqual(a["pdfjs"][k], b["pdfjs"][k])
                self.assertEqual(b["native"][k], b["wasm"][k])

    def test_full_sweeps(self):
        raw = (wild.PUBLISHED / "all-6729.json").read_bytes()
        first, retry = json.loads(raw), evidence("fixed-16")
        wild_followup.validate(retry, raw)
        self.assertEqual(first["summary"]["native"]["captured_pages"], 6707)
        self.assertEqual(len(wild_followup.targets(first)), 16)
        self.assertEqual(retry["summary"]["sampled_pages"], 409)
        final = evidence("final-6729")
        wild_compare.validate(final, MANIFEST)
        self.assertEqual(final["run"]["scope"], "all")
        self.assertEqual(final["summary"]["sampled_pages"], 6729)
        self.assertEqual(final["issues"], {})
        self.assertEqual(final["outcomes_sha256"],
                         "31b3d67039ee88ce88acba1ea62894abe539b02f76204afff2f79c7a38ff1a7c")
        for e in ENGINES:
            s = final["summary"][e]
            self.assertEqual((s["rendered"], s["captured_pages"], s["text_ok"]), (500, 6729, 500))
        changed = set()
        for a, b in zip(first["documents"], final["documents"], strict=True):
            for k in ("text_sha256", "rgba_sha256"):
                self.assertEqual(a["pdfjs"][k], b["pdfjs"][k], b["id"])
                self.assertEqual(b["native"][k], b["wasm"][k], b["id"])
            self.assertEqual(a["native"]["text_sha256"], b["native"]["text_sha256"])
            self.assertEqual(b["native"].get("white_targets"), b["pdfjs"].get("white_targets"))
            if a["native"]["rendered"] and a["native"]["rgba_sha256"] != b["native"]["rgba_sha256"]:
                changed.add(b["id"])
                self.assertGreaterEqual(b["native"]["vs_pdfjs"]["ssim"], a["native"]["vs_pdfjs"]["ssim"])
        self.assertEqual(changed, {"acl-modern/2023.acl-long.761", "acl-modern/2023.acl-long.165"})
        final["documents"][0]["indices"].pop()
        with self.assertRaisesRegex(ValueError, "changed target"):
            wild_compare.validate(final, MANIFEST)

    def test_gradient_controls(self):
        self.compare_controls("perf", ["real-samples/shading-mesh7-cmyk"])

    def test_gradient_sampling(self):
        self.compare_controls("gradient", [])
        after, repeat = evidence("gradient-after"), evidence("gradient-repeat")
        for key in ("native_sha256", "wasm_sha256", "pdfjs_zip_sha256", "runner_sha256", "manifest_sha256"):
            self.assertEqual(after["run"][key], repeat["run"][key])
        self.assertEqual(repeat["run"]["rounds"], 9)
        self.assertEqual(repeat["run"]["selection"], ["vectors-shadings/axial-power-ft"])
        validate_measurements(repeat["documents"], repeat["run"])
        self.assertEqual(len(repeat["documents"]), 1)
        wild.compare_repeat(after, repeat)

    def test_integrated_public_and_standard_runs(self):
        folder = integrated.FOLDER
        self.assertEqual(integrated.render(folder), (folder / "README.md").read_text(encoding="utf-8"))
        record = evidence("integration/public")["first"]
        record["outcomes_sha256"] = "0"*64
        with self.assertRaisesRegex(ValueError, "Public output digest changed"):
            integrated.unpack("first", record)
        record["changes"]["unlisted"] = {}
        with self.assertRaisesRegex(ValueError, "Unknown input"):
            integrated.unpack("first", record)

    def test_paint_performance(self):
        self.compare_controls("speed/controls", ["real-samples/shading-mesh7-cmyk"])
        self.compare_controls("speed/icc", [], count=8)
        controls = evidence("speed/controls-after")
        color = evidence("speed/icc-after")
        repeat = evidence("speed/repeat")
        for key in ("native_sha256", "wasm_sha256", "pdfjs_zip_sha256", "runner_sha256", "manifest_sha256"):
            self.assertEqual(controls["run"][key], color["run"][key])
            self.assertEqual(controls["run"][key], repeat["run"][key])
        self.assertEqual(repeat["run"]["rounds"], 9)
        validate_measurements(repeat["documents"], repeat["run"])
        original = {r["id"]: r for r in controls["documents"] + color["documents"]}
        self.assertEqual(len(repeat["documents"]), 6)
        for row in repeat["documents"]:
            item = original[row["id"]]
            self.assertEqual(item["sha256"], row["sha256"])
            for e in ENGINES:
                self.assertEqual(len(row[e]["timings"]), 9)
                for k in ("rgba_sha256", "text_sha256"):
                    self.assertEqual(row[e][k], item[e][k])
        mesh = evidence("speed/mesh")
        self.assertEqual(mesh["new_wasm"], controls["run"]["wasm_sha256"])
        self.assertEqual(mesh["old_wasm"], evidence("speed/controls-before")["run"]["wasm_sha256"])
        self.assertEqual([p["index"] for p in mesh["patches"]], list(range(40)))
        self.assertEqual(Counter(p["kind"] for p in mesh["patches"]), {6: 20, 7: 20})
        for p in mesh["patches"]:
            self.assertEqual(p["changed_alpha"], 0)
            self.assertLessEqual(p["max_rgb"], 2)
            self.assertLessEqual(p["abs_rgb"], .1 * 3 * p["rendered"]**2)

    def compare_controls(self, stem, expected_changes, count=33):
        before, after = evidence(stem + "-before"), evidence(stem + "-after")
        for key in ("manifest_sha256", "pdfjs_zip_sha256", "node_sha256", "selection", "build", "cpu"):
            self.assertEqual(before["run"][key], after["run"][key])
        for stage in (before, after):
            self.assertEqual(stage["run"]["rounds"], 5)
            self.assertEqual(len(stage["documents"]), count)
            validate_measurements(stage["documents"], stage["run"])
            for row in stage["documents"]:
                for e in ENGINES:
                    self.assertEqual(len(row[e]["timings"]), 5)
                self.assertEqual(row["native"]["rgba_sha256"], row["wasm"]["rgba_sha256"])
        changed = []
        for a, b in zip(before["documents"], after["documents"], strict=True):
            self.assertEqual((a["id"], a["sha256"]), (b["id"], b["sha256"]))
            self.assertEqual(a["pdfjs"]["rgba_sha256"], b["pdfjs"]["rgba_sha256"])
            if a["native"]["rgba_sha256"] != b["native"]["rgba_sha256"]:
                changed.append(b["id"])
                self.assertGreaterEqual(b["native"]["vs_pdfjs"]["ssim"], a["native"]["vs_pdfjs"]["ssim"])
        self.assertEqual(changed, expected_changes)

    def test_host_fonts(self):
        sample = evidence("host-fonts")
        final = evidence("final-6729")["run"]
        for k in ("native_sha256", "wasm_sha256"):
            self.assertEqual(sample[k], final[k])
        source = {r["id"]: r for r in evidence("../baseline")["documents"]}
        self.assertEqual(len(sample["fonts"]), 12)
        self.assertEqual(len({r["id"] for r in sample["documents"]}), 12)
        for r in sample["documents"]:
            base = source[r["id"]]
            self.assertEqual((r["sha256"], r["pdfjs"]), (base["sha256"], base["pdfjs"]["rgba_sha256"]))
            self.assertGreaterEqual(r["family"]["ssim"], max(0.98, r["single"]["ssim"]))

    def test_scan_previews_and_lab_fonts(self):
        from zipfile import ZipFile
        scans = evidence("full/area-scans")
        summary = wild_scans.summarize(scans)
        self.assertEqual(scans["summary"], summary)
        self.assertGreater(summary["after_ssim"], summary["before_ssim"])
        self.assertLess(summary["after_mae"], summary["before_mae"])
        self.assertEqual((summary["pages"], summary["improved"]), (1404, 200))
        for before, after in zip(wild_scans.reference(), scans["documents"], strict=True):
            metrics = before["native"]["vs_pdfjs"]
            scores = metrics.get("ssim_by_target", [metrics["ssim"]])
            self.assertTrue(all(b > a for a, b in zip(scores, after["ssim"], strict=True)), after["id"])
        sample = evidence("full/standard-fonts")
        for run, manifest in zip(scans["runs"], (MANIFEST, HOLDOUT), strict=True):
            self.assertEqual(run["manifest_sha256"], sha256(manifest.read_bytes()).hexdigest())
            self.assertEqual(run["selection"], ["acl-archive"])
            for key in ("native_sha256", "wasm_sha256"):
                self.assertEqual(run[key], sample[key])
        with ZipFile(ROOT / "showcase/pdfjs.zip") as archive:
            bundled = {Path(n).name: sha256(archive.read(n)).hexdigest() for n in archive.namelist()
                       if n.startswith("standard_fonts/") and n.endswith((".ttf", ".pfb"))}
        self.assertEqual(len(bundled), 14)
        self.assertEqual(sample["fonts"], bundled)
        source = {r["id"]: r for r in evidence("../baseline")["documents"] if "/base14-" in r["id"]}
        self.assertEqual(set(source), {r["id"] for r in sample["documents"]})
        self.assertEqual(len(sample["documents"]), 14)
        for row in sample["documents"]:
            before = source[row["id"]]
            self.assertEqual(row["sha256"], before["sha256"])
            self.assertEqual(row["pdfjs"], before["pdfjs"]["rgba_sha256"])
            self.assertGreaterEqual(row["family"]["ssim"], max(0.98, row["single"]["ssim"]))
        wrong = deepcopy(scans)
        wrong["documents"][0]["wasm"] = "00"*32
        with self.assertRaises(ValueError):
            wild_scans.summarize(wrong)

    def test_truncated_streams(self):
        sample = evidence("recovery")
        validate_measurements(sample["documents"], sample["run"])
        source = {r["id"]: r for r in evidence("../baseline")["documents"]}
        final = evidence("final-6729")["run"]
        for k in ("native_sha256", "wasm_sha256", "pdfjs_zip_sha256"):
            self.assertEqual(sample["run"][k], final[k])
        self.assertEqual(len(sample["documents"]), 2)
        for row, length in zip(sample["documents"], (25, 12), strict=True):
            base = source[row["id"]]
            self.assertEqual(row["sha256"], base["sha256"])
            # The current baseline includes truncated-stream recovery. The
            # shorter file still only contains one complete text operation.
            for e in ENGINES:
                self.assertTrue(row[e]["rendered"] and row[e]["text_ok"])
                self.assertEqual(row[e]["text_chars"], length)
                self.assertEqual(row[e]["text_sha256"], base["pdfjs"]["text_sha256"])
                for key in ("rendered", "text_ok", "text_chars", "text_sha256", "rgba_sha256"):
                    self.assertEqual(base[e][key], row[e][key], (row["id"], e, key))
            self.assertEqual(row["native"]["rgba_sha256"], row["wasm"]["rgba_sha256"])

    def test_thousand_complete_files(self):
        missing = wild_complete.remaining()
        self.assertEqual((len(missing), sum(map(len, missing.values()))), (354, 5871))
        first, second, initial = map(evidence, ("full/first", "full/second", "full/second-initial"))
        report = wild_complete.render(first, second, initial)
        self.assertEqual(report, (wild.PUBLISHED / "full/README.md").read_text(encoding="utf-8"))
        self.assertEqual([record["outcomes_sha256"] for record in (first, second, initial)], [
            "01d947f8fea7217f5e83604f89fd9a86c427d4146e7a46efc8c103a38905deba",
            "66f40179142002c6e1118d9dc1c786e8450449b80e5fe6de2f09f1e6d8f90513",
            "64bc0270397366d98d4e8ae07784c1bfb7750a5b9c6b5c5a1ce35b910cc3674c"])
        for a, b in zip(initial["documents"], second["documents"], strict=True):
            for e in ("native", "wasm"):
                for success, key in (("rendered", "rgba_sha256"), ("text_ok", "text_sha256")):
                    if a[e][success]:
                        self.assertEqual(a[e][key], b[e][key], a["id"])
        self.assertEqual(initial["summary"]["native"]["captured_pages"], 6812)
        self.assertEqual(initial["summary"]["wasm"]["text_ok"], 499)
        self.assertEqual(len({r["sha256"] for d in (first, second) for r in d["documents"]}), 1000)
        for data, pages in ((first, 6729), (second, 6821)):
            for e in ENGINES:
                s = data["summary"][e]
                self.assertEqual((s["opened"], s["rendered"], s["captured_pages"], s["text_ok"]),
                                 (500, 500, pages, 500))
                self.assertEqual((s["timeouts"], s["exits"]), (0, 0))
            self.assertFalse(data["issues"])
            for row in data["documents"]:
                for key in "text_sha256", "rgba_sha256":
                    self.assertEqual(row["native"][key], row["wasm"][key], row["id"])
                self.assertEqual(row["native"].get("white_targets"), row["pdfjs"].get("white_targets"), row["id"])
        with self.assertRaisesRegex(ValueError, "different readers"):
            wild_complete.check(first, initial, initial)

    def test_independent_holdout(self):
        self.assertEqual(sha256(HOLDOUT.read_bytes()).hexdigest(),
                         "900176bd5060997c311d517e6bc89788a0f4248f79415f2753da467b047c57b1")
        rows = wild_holdout.validate(HOLDOUT)
        self.assertEqual(Counter(r["category"] for r in rows), dict.fromkeys(SOURCES, 100))
        self.assertEqual(sum(r["pages"] for r in rows), 6821)
        self.assertEqual(sum(len(r["indices"]) for r in rows), 909)
        blind = evidence("holdout/blind-500")
        wild_compare.validate(blind, HOLDOUT)
        self.assertEqual(blind["run"]["scope"], "sample")
        self.assertEqual(blind["summary"]["sampled_pages"], 909)
        self.assertEqual(blind["outcomes_sha256"],
                         "7d902fe7010833fcc893e9cc529c126264a9fcf0add71b71ac99b46529aa4ad8")
        for e in ENGINES:
            s = blind["summary"][e]
            expected = (500, 909, 500) if e == "pdfjs" else (497, 906, 498)
            self.assertEqual((s["rendered"], s["captured_pages"], s["text_ok"]), expected)
            self.assertEqual((s["opened"], s["timeouts"], s["exits"]), (500, 0, 0))
        final = evidence("final-6729")["run"]
        for k in ("native_sha256", "wasm_sha256", "runner_sha256", "comparison_sha256",
                  "pdfjs_zip_sha256", "node_sha256", "rounds"):
            self.assertEqual(blind["run"][k], final[k])
        with self.assertRaisesRegex(ValueError, "wrong study identity"):
            wild_compare.validate(blind, MANIFEST)

    def test_published_tables(self):
        tables = wild_scorecard.render(evidence("final-6729"), evidence("holdout/blind-500"))
        self.assertEqual(tables, (wild.PUBLISHED / "tables.md").read_text(encoding="utf-8"))

    def test_post_blind_repairs(self):
        full, sample = evidence("holdout/full-3"), evidence("holdout/recheck-500")
        wild_repair.replay(sample, full)
        self.assertEqual(set(sample["changed"]), {r["id"] for r in full["documents"]})
        self.assertEqual(len(sample["changed"]), 3)
        for record, files, pages in ((full, 3, 47), (sample, 500, 909)):
            s = record["summary"]
            self.assertEqual(s["pixels_agreement"], [files, files])
            self.assertEqual(s["text_agreement"], [files, files])
            for e in ENGINES:
                self.assertEqual((s[e]["rendered"], s[e]["text_ok"], s[e]["captured_pages"]),
                                 (files, files, pages))
        bad = deepcopy(full)
        bad["documents"][0]["indices"].pop()
        with self.assertRaisesRegex(ValueError, "changed page plan"):
            wild_repair.check_full(bad)
        bad = deepcopy(sample)
        bad["run"]["native_sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "different builds"):
            wild_repair.replay(bad, full)


if __name__ == "__main__":
    unittest.main(verbosity=2)
