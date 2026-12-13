#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline validation of browser input identity, coverage and paired timings."""
from copy import deepcopy
import json
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools/hell_corpus"))

import browser_report as report  # noqa: E402
import grid_report  # noqa: E402


def verify_rejections(library, work):
    """Check precise SDK statuses in addition to the recorded failure flags."""
    import os
    from run_native import Reader
    lib = library.resolve(strict=True)
    folder = work.resolve(strict=True)
    rows = json.loads((folder/"corpus/manifest.json").read_bytes())["documents"]
    cases = [r for r in rows if "oracle-rejection" in r["tags"]]
    report.check(len(cases)==30, "Expected 30 rejection cases")
    old = Path.cwd()
    try:
        os.chdir(folder/"node")
        reader = Reader(lib)
        try:
            for row in cases:
                data = (folder/"corpus"/row["path"]).read_bytes()
                report.check(report.digest(data)==row["sha256"], "Input changed on "+row["id"])
                reader.open(data)
                try:
                    reader.render(0, row["width"], None)
                except ValueError:
                    expected = {5: "EXR_FORMAT", 6: "EXR_LIMIT"}.get(reader.error.code)
                    report.check(expected in row["tags"], "Unexpected status on "+row["id"])
                else:
                    raise ValueError("Unexpected render on "+row["id"])
                finally:
                    reader.close()
        finally:
            reader.destroy()
    finally:
        os.chdir(old)
    print(f"{len(cases)} SDK rejection statuses matched")


class BrowserEvidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.standard, cls.runs = report.load(report.PUBLISHED)
        cls.inputs = report.plans(cls.standard)

    def test_white_background_recheck(self):
        doc = "acl-modern/2023.acl-long.609"
        ordinary = {b: next(r for r in self.runs[b, "public"]["documents"] if r["id"] == doc)
                    for b in report.BROWSERS}
        files = ["chrome-recheck", "firefox-recheck"]+[f"chrome-alpha-{i}" for i in range(2,6)]
        for file in files:
            b = file.split("-")[0]
            expected = ordinary[b]
            data = json.loads((report.PUBLISHED/(file+".json")).read_bytes())
            run = data["run"]
            for key, value in self.runs[b, "public"]["run"].items():
                if key not in {"selection","rounds","documents"}:
                    self.assertEqual(run[key], value, key)
            self.assertEqual(run["selection"], [doc])
            self.assertEqual(run["rounds"], 5 if file.endswith("recheck") else 1)
            row, = data["documents"]
            for key in ("id","sha256","pages","width","tile"):
                self.assertEqual(row[key], expected[key])
            for name in report.READERS:
                item = row[name]
                if b=="chrome" and name=="pdfjs":
                    self.assertEqual(item.get("errors"), [["alpha",14,"Error"]])
                    self.assertEqual(item.get("errors"), expected[name]["errors"])
                    self.assertEqual((item["targets"],item["textPages"],item["timings"]), (17,18,[]))
                else:
                    self.assertTrue(report.stable(row, name))
                    self.assertEqual(item["rgba"], expected[name]["rgba"])
                    self.assertEqual(len(item["timings"]), run["rounds"])
                self.assertEqual(item["text"], expected[name]["text"])

    def test_function_and_disk_followup(self):
        computed = grid_report.render(grid_report.load(grid_report.ROOT))
        self.assertEqual((grid_report.ROOT / "grids.md").read_text(encoding="utf-8"), computed)

    def test_integrated_controls(self):
        runs = grid_report.load(grid_report.ROOT, True)
        computed = grid_report.current(runs)
        self.assertEqual((grid_report.ROOT / "reader.md").read_text(encoding="utf-8"), computed)

        bad = deepcopy(runs["reader", "node"]["run"])
        bad["native_sha256"] = "0"*64
        with self.assertRaisesRegex(ValueError, "All-page build mismatch / native_sha256"):
            grid_report.check_reader_build(bad, None)

    def test_tables(self):
        computed = report.render(self.standard, self.runs)
        self.assertEqual((report.PUBLISHED / "README.md").read_text(encoding="utf-8"), computed)

    def test_desktop_and_browser(self):
        # A failed file can still contribute a partial set of images. Bind the
        # complete row, including identical failures, to the paired Node run.
        for b in report.BROWSERS:
            for row, source in zip(self.runs[b, "standard"]["documents"], self.standard["documents"], strict=True):
                for name in ("direct", "worker"):
                    r, node = row[name], source["wasm"]
                    self.assertEqual((r["pages"], r["targets"]), (node["pages"], node["targets"]), row["id"])
                    self.assertEqual(r.get("rgba"), node.get("rgba_sha256"), row["id"])
                    self.assertEqual(r.get("text"), node.get("text_sha256"), row["id"])

    def test_exreader_public(self):
        chrome = self.runs["chrome", "public"]["documents"]
        firefox = self.runs["firefox", "public"]["documents"]
        for a, b in zip(chrome, firefox, strict=True):
            for doc in (a, b):
                for name in ("direct", "worker"):
                    self.assertTrue(report.stable(doc, name), doc["id"])
                    for field in ("rgba", "text", "white"):
                        self.assertEqual(a["direct"].get(field), doc[name].get(field), doc["id"])

    def test_standard_suite(self):
        rows = self.standard["documents"]
        self.assertEqual(sum(r["pages"] for r in rows), 644)
        self.assertEqual(sum(bool(r["tile"]) for r in rows), 3)
        self.assertEqual(sum("oracle-rejection" in r["tags"] for r in rows), 30)
        for row in rows:
            for key in ("targets", "pages", "rgba_sha256", "text_sha256", "text_ok", "rendered"):
                self.assertEqual(row["native"].get(key), row["wasm"].get(key), (row["id"], key))

    def test_partial_first_table_recovery(self):
        before = json.loads((report.PUBLISHED/"node-before-recovery.json").read_bytes())
        report.validate(before)
        after = self.standard
        for key in ("manifest_sha256", "pdfjs_zip_sha256", "node_sha256", "build", "selection", "rounds"):
            self.assertEqual(before["run"][key], after["run"][key])
        changed = []
        for old, new in zip(before["documents"], after["documents"], strict=True):
            self.assertEqual((old["id"], old["sha256"]), (new["id"], new["sha256"]))
            for k in ("text_sha256", "rgba_sha256"):
                self.assertEqual(old["pdfjs"].get(k), new["pdfjs"].get(k), old["id"])
            if old["id"] == "recovery-damaged/xref-cut":
                for e in ("native", "wasm"):
                    self.assertFalse(old[e]["opened"])
                    self.assertTrue(new[e]["rendered"] and new[e]["text_ok"])
                changed.append(new["id"])
            else:
                for e in ("native", "wasm"):
                    for k in ("pages", "targets", "text_sha256", "rgba_sha256"):
                        self.assertEqual(old[e].get(k), new[e].get(k), (new["id"], e, k))
        self.assertEqual(changed, ["recovery-damaged/xref-cut"])

    def test_reject_inconsistent_trials(self):
        data = self.runs["chrome", "standard"]
        bad = {**data, "documents": list(data["documents"])}
        r = bad["documents"][0] = deepcopy(data["documents"][0])
        assets = {k: data["run"][k] for k in ("zip", "modules", "font")}

        def verify():
            report.validate_browser(bad, "chrome", "standard", self.inputs["standard"], self.standard, assets)

        verify()
        r["direct"]["timings"].pop()
        with self.assertRaisesRegex(ValueError, "Incomplete evidence"):
            verify()
        r["sha256"] = "a"*64
        with self.assertRaisesRegex(ValueError, "Input mismatch"):
            verify()

    def test_paired_ratios_and_distinct_slots(self):
        rows = [{"direct": {"timings": [[a, 0, 1]]}, "pdfjs": {"timings": [[b, 0, 1]]}}
                for a, b in ((1000, 1100), (1100, 1000), (200, 400), (400, 100), (500, 500))]
        self.assertEqual(report.wins(rows, "direct"), (1, 3, 1, 1))
        rows[0]["direct"]["rasterChanges"] = [dict(round=1, slots=[1, 2]), dict(round=2, slots=[2, 3])]
        rows[1]["direct"]["rasterChanges"] = [dict(round=1, slots=[1])]
        self.assertEqual(report.variable_slots(rows, "direct", "rasterChanges"), 4)

    def test_all_engines_in_denominator(self):
        def case():
            return dict(pages=1, tile=None, **{n: dict(pages=1, targets=1, textPages=1) for n in report.READERS})
        runs = {(b, "test"): dict(documents=[case() for _ in range(4)]) for b in report.BROWSERS}
        data = runs["firefox", "test"]["documents"]
        data[0]["worker"]["rasterChanges"] = [dict(round=2, slots=[1])]
        data[1]["pdfjs"]["textChanges"] = [dict(round=2, slots=[1])]
        runs["chrome", "test"]["documents"][2]["direct"]["targets"] = 0
        self.assertEqual(report.paired(runs, "test"), [3])
        self.assertEqual(report.paired(runs, "test", report.finished), [0, 1, 3])


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument("--library", type=Path)
    parser.add_argument("--work", type=Path, default=ROOT/"build/wild")
    options, rest = parser.parse_known_args()
    if options.library:
        verify_rejections(options.library, options.work)
    unittest.main(argv=[sys.argv[0], *rest], verbosity=2)
