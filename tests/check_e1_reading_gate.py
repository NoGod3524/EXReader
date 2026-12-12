#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline synthetic E1 protocol tests. All artifacts and registry writes are temporary."""
import copy
from contextlib import ExitStack, redirect_stdout
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools/perf"))
import e1_reading_gate as g


def native(book):
    pdf = book["format"] == "PDF"
    pages = book["source_structure"].get("pages", 0)
    samples = []
    seed = 20261023
    for i, phase in enumerate(["first"] + ["sequential"] * 32 + ["random"] * 16 +
                              (["reference"] * len(book["selected_pages"]) if pdf else [])):
        if phase == "random":
            seed = (seed * 1664525 + 1013904223) & 0xffffffff
            page = seed % (pages or 33)
        elif phase == "reference":
            page = book["selected_pages"][i - 49]
        else:
            page = i % (pages or 33)
        signature = f"{page:016x}"
        samples.append(dict(phase=phase, part=0, page=page, width=2, height=2, bitmap_bytes=16,
                            text_start=0, text_end=1, text_bytes=1, position_items=1, pixel_hash=signature,
                            text_hash=signature, position_hash=signature, layout_ms=0 if pdf else 2,
                            render_ms=3, total_ms=3 if pdf else 5, directory_metadata_bytes=8, layout_bytes=32,
                            workspace_bytes=8, peak_workspace_bytes=8, index_bytes=8, cache_bytes=8,
                            checkpoint_bytes=8, explicit_snapshot_bytes=0, oversize_fallback=0,
                            cache_rejection_status=0, failed_cache_ms=0))
    return dict(schema=1, engine_version=g.SDK, engine_abi=1, mode=book["format"].lower(), stage="complete",
                success=True, status=0, page_count=pages, open_ms=10, font_open_ms=1,
                first_visible_ms=11 + samples[0]["total_ms"], peak_rss_bytes=123457,
                baseline_peak_rss_bytes=100, fixed_directory_bytes=8, samples=samples, oversize_fallbacks=0)


class ReadingGate(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.temp.cleanup)
        cls.root = Path(cls.temp.name)
        cls.books = g.parse(g.MANIFEST.read_bytes())["files"]
        cls.by_path = {b["path"]: b for b in cls.books}
        # Exercise the real collection loop with tiny pinned inputs and an in-process stand-in for the C binary.
        corpus = cls.root / "assets"
        for book in cls.books:
            source = corpus / book["path"]
            source.parent.mkdir(parents=True, exist_ok=True)
            source.write_bytes(book["id"].encode())
            book.update(size=source.stat().st_size, sha256=g.sha256(source))
        manifest = cls.root / "manifest.json"
        manifest.write_bytes(g.encoded(dict(files=cls.books)))
        cls.font = cls.root / "Reader.otf"
        cls.font.write_bytes(b"test font")
        cls.binary = cls.root / "reading-real-benchmark"
        cls.binary.write_bytes(b"test binary")
        cls.contract = g.parse(g.CONTRACT.read_bytes())
        cls.contract["font_sha256"] = g.sha256(cls.font)
        contract = cls.root / "contract.json"
        contract.write_bytes(g.encoded(cls.contract))
        registry = cls.root / "environments.json"
        cls.empty = dict(schema=1, sdk_version=g.SDK, corpus_manifest_sha256=g.sha256(manifest), environments=[])
        registry.write_bytes(g.encoded(cls.empty))
        cls.stack = ExitStack()
        cls.addClassCleanup(cls.stack.close)
        for key, value in (("MANIFEST", manifest), ("CONTRACT", contract), ("REGISTRY", registry)):
            cls.stack.enter_context(patch.object(g, key, value))
        cls.source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=g.ROOT, text=True).strip()
        cls.stack.enter_context(patch.dict(os.environ, GITHUB_SHA=cls.source, GITHUB_RUN_ID="100",
                                           GITHUB_RUN_ATTEMPT="1", GITHUB_ACTIONS="true",
                                           GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_REPOSITORY=g.REPO,
                                           RUNNER_OS="Linux", RUNNER_ARCH="X64", ImageOS="ubuntu22", ImageVersion="1",
                                           PERF_RUNNER_LABEL="ubuntu-22.04"))
        # The synthetic source need not contain the (possibly uncommitted) exporter under test.
        cls.stack.enter_context(patch.object(g, "exporter_at", return_value=g.sha256(g.ROOT / g.EXPORTER)))
        cls.stack.enter_context(patch.object(os, "sched_setaffinity", create=True))
        cls.stack.enter_context(patch.object(os, "sched_getaffinity", create=True, return_value={3, 5}))
        cls.stack.enter_context(patch.object(g, "host_environment",
            side_effect=lambda _: dict(cpu="fixture CPU", cores=2, memory_bytes=4096, os="Linux", os_version="22.04",
                                       kernel="test", compiler="cc test", flags={"CMAKE_C_FLAGS_RELEASE": "-O3"},
                                       runner_label="ubuntu-22.04")))
        cls.argv = ["--binary", str(cls.binary), "--corpus", str(corpus), "--font", str(cls.font), "--build", str(cls.root)]
        cls.calls = []

        def execute(command, out, err, timeout, affinity):
            binary, mode, source, font, dump, pages = command
            book = cls.by_path[source.relative_to(corpus).as_posix()]
            assert (binary, mode, font, affinity, timeout) == (
                cls.binary, book["format"].lower(), cls.font, True, cls.contract["process_timeout_seconds"])
            assert pages == (",".join(map(str, book["selected_pages"])) if mode == "pdf" else "-")
            assert Path(dump).is_dir()
            cls.calls.append(book["id"])
            out.write_bytes(json.dumps(native(book)).encode())
            err.write_bytes(b"")
            return dict(exit_code=0, command=list(map(str, command)), stdout=out.name, stderr=err.name,
                        stdout_sha256=g.sha256(out), stderr_sha256=g.sha256(err))

        cls.stack.enter_context(patch.object(g, "execute", side_effect=execute))
        cls.freeze = cls.root / "freeze"
        with redirect_stdout(io.StringIO()):
            rc = g.main(["freeze", *cls.argv, "--output", str(cls.freeze)])
        cls.summary = g.parse((cls.freeze / "summary.json").read_bytes())
        assert rc == 0, cls.summary["problems"]
        cls.env = cls.summary["environment"]
        cls.entry = g.parse((cls.freeze / "environment_entry.json").read_bytes())
        cls.budget = g.parse((cls.freeze / "derived/budgets.json").read_bytes())
        cls.budgets = {cls.entry["id"]: cls.budget}
        cls.members = {p.relative_to(cls.freeze).as_posix(): p.read_bytes() for p in cls.freeze.rglob("*") if p.is_file()}

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=self.root)
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.registry = self.work / "environments.json"
        self.registry.write_bytes(g.encoded(self.empty))

    def archive(self, members=None):
        path = self.work / "freeze.zip"
        with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
            for name, data in (members or self.members).items():
                archive.writestr(name, data)
        return path

    def test_freeze_coverage_provenance_and_nearest_rank(self):
        self.assertEqual(self.calls[:40], [book["id"] for book, _ in g.plan()])
        self.assertEqual(len(list((self.freeze / "raw").glob("*.json"))), 40)
        self.assertFalse(self.summary["accepted"])
        self.assertEqual(g.percentile([*range(1, 21)], .95), 19)
        self.assertEqual(self.env["raw_samples_sha256"], g.digest(g.encoded(self.summary["attempts"])))
        self.assertEqual(self.budget["provenance"]["statistical_method"], "nearest-rank")
        self.assertEqual(self.budget["provenance"]["environment"], self.env)
        self.assertEqual(self.entry["budget_sha256"], g.sha256(self.freeze / "derived/budgets.json"))
        for book in self.books:
            limits = self.budget["limits"][book["id"]]
            self.assertEqual(limits["open_ms"], 12.5)
            self.assertEqual(limits["peak_rss_bytes"], 123457 * 105 // 100 + 1048576)
            self.assertEqual(limits["oversize_fallbacks"], 0)
            self.assertIn("random_render_ms", limits)
            self.assertIn("sequential_total_ms", limits)

    def test_environment_flags_and_explicit_unknowns(self):
        cache = self.work / "CMakeCache.txt"
        cache.write_text("CMAKE_C_FLAGS:STRING=-g\nCMAKE_C_FLAGS_RELEASE:STRING=-O3\n")
        from perf_policy import environment
        with patch.dict(os.environ, {}, clear=True), patch.object(g, "host_environment", environment):
            env = g.observe(self.work, self.binary, self.font)
        self.assertEqual(env["compiler_flags"], dict(CMAKE_C_FLAGS="-g", CMAKE_C_FLAGS_RELEASE="-O3"))
        for key in (*g.MATCH[:3], "runner_image_version", "runner_label", "run_attempt", "run_id"):
            self.assertEqual(env[key], "unknown")
        self.assertEqual(env["cores"], os.cpu_count())

    def test_p95_pools_operations_and_keeps_five_independent_startups(self):
        case = self.books[0]["id"]
        attempts = copy.deepcopy(self.summary["attempts"])
        files = self.members.copy()
        first = attempts[0]
        key = "raw/" + first["stdout"]
        record = g.parse(files[key])
        record["open_ms"] += 9
        record["first_visible_ms"] += 9
        for sample in record["samples"][1:4]:
            sample["render_ms"] += 100
            sample["total_ms"] += 100
        files[key] = g.encoded(record)
        first["stdout_sha256"] = g.digest(files[key])
        result = g.replay(attempts, files.__getitem__)["p95"][case]
        self.assertEqual(result["open_ms"], 19)
        self.assertEqual(result["sequential_render_ms"], 3)

    def compare_metric(self, field, baseline, observed):
        case = self.books[0]["id"]
        budget = copy.deepcopy(self.budget)
        budget["baseline_p95"][case][field] = baseline
        budget["limits"][case][field] = g.limit(field, baseline)
        results = copy.deepcopy(self.summary["results"])
        results["p95"][case][field] = observed
        env_id = self.entry["id"]
        report = g.compare(self.env, results, {env_id: budget})
        row, = (r for r in report["comparisons"][env_id] if r["case"] == case and r["metric"] == field)
        return report, row

    def test_strict_thresholds_and_human_review(self):
        for baseline, observed, hard_limit, outcome in (
                (10, 10, 15, "pass"), (10, 12.5, 15, "pass"),
                (10, 12.51, 15, "warn"), (10, 15, 15, "warn"), (10, 15.01, 15, "fail"),
                (0.73, 1.07, 1.73, "warn"), (0.73, 1.73, 1.73, "warn"), (0.73, 1.74, 1.73, "fail"),
                (0.0, 0.0, 1.0, "pass"), (0.0, 1.0, 1.0, "warn"), (0.0, 1.001, 1.0, "fail"),
                (0.001, 1.001, 1.001, "warn"), (0.001, 1.002, 1.001, "fail")):
            with self.subTest(baseline=baseline, observed=observed):
                report, row = self.compare_metric("open_ms", baseline, observed)
                self.assertEqual(row["limit"], hard_limit)
                self.assertEqual(row["warning_limit"], baseline * 1.25)
                self.assertEqual(row["ratio"], observed / baseline if baseline else ("infinity" if observed else None))
                self.assertIs(report["passed"], outcome != "fail")
                self.assertIs(report["accepted"], outcome != "fail")
                self.assertFalse(report["advisory"])
                self.assertIs(report["human_review_required"], outcome == "fail")
                self.assertEqual(report["warnings"], [row] if outcome == "warn" else [])
                self.assertEqual(report["breaches"], [row] if outcome == "fail" else [])
                self.assertEqual(report["human_review"], [row] if outcome == "fail" else [])

    def test_memory_bound_and_review_are_independent(self):
        limit = 4_000_000 * 105 // 100 + 1048576
        for baseline, observed, breach, review in (
                (4_000_000, limit, False, False), (4_000_000, limit + 1, True, False),
                (4_000_000, 6_000_000, True, False), (4_000_000, 6_000_001, True, True),
                (100_000, 150_000, False, False), (100_000, 150_001, False, True)):
            with self.subTest(baseline=baseline, observed=observed):
                report, row = self.compare_metric("peak_rss_bytes", baseline, observed)
                self.assertEqual(row["limit"], baseline * 105 // 100 + 1048576)
                self.assertNotIn("warning_limit", row)
                self.assertEqual(report["warnings"], [])
                self.assertEqual(report["breaches"], [row] if breach else [])
                self.assertEqual(report["human_review"], [row] if review else [])
                self.assertIs(report["human_review_required"], review)
                self.assertIs(report["accepted"], not (breach or review))

    def test_cross_environment_exact_identity_and_quality(self):
        baseline = self.summary["results"]
        case = self.books[0]["id"]
        for key in g.MATCH:
            env = dict(self.env, **{key: self.env[key] + "-different"})
            results = copy.deepcopy(baseline)
            results["p95"][case]["open_ms"] *= 1000
            results["p95"][case]["sequential_total_ms"] *= 1.4
            results["p95"][case]["peak_rss_bytes"] *= 1000
            report = g.compare(env, results, self.budgets)
            self.assertTrue(report["passed"] and report["advisory"] and report["cross_environment"])
            self.assertFalse(report["accepted"] or report["human_review_required"])
            for findings in ("warnings", "breaches", "human_review"):
                self.assertEqual(report[findings], [])
            self.assertEqual(len(report["comparisons"]), 1)
        empty = g.compare(self.env, baseline, {})
        self.assertTrue(empty["passed"] and empty["advisory"])
        self.assertFalse(empty["accepted"])

    def test_deterministic_gates_on_every_environment(self):
        case = next(book["id"] for book in self.books if book["format"] == "EPUB")
        for env in (self.env, dict(self.env, cpu_model="different")):
            for field in ("pixel_hash", "text_hash", "position_hash", "oversize_fallbacks", "explicit_snapshot_bytes"):
                with self.subTest(cpu=env["cpu_model"], field=field):
                    results = copy.deepcopy(self.summary["results"])
                    if field.endswith("_hash"):
                        next(iter(results["canonical_signatures"][case].values()))[field] = "f" * 16
                    else:
                        results["p95"][case][field] += 1
                    report = g.compare(env, results, self.budgets)
                    self.assertTrue(report["problems"])
                    self.assertFalse(report["passed"] or report["accepted"])

    def test_rejects_damaged_native_records(self):
        for book in (self.books[0], self.books[-1]):
            for mutate in (lambda r: r.update(engine_version="0.0.0"), lambda r: r.update(engine_abi=True),
                           lambda r: r.update(success=False), lambda r: r["samples"].pop(),
                           lambda r: r["samples"][1].update(explicit_snapshot_bytes=1),
                           lambda r: r["samples"][1].update(render_ms=float("nan")),
                           lambda r: r["samples"][33].update(page=999), lambda r: r.update(oversize_fallbacks=1),
                           lambda r: r["samples"][33].update(oversize_fallback=1)):
                record = native(book)
                mutate(record)
                with self.assertRaises(ValueError):
                    g.process_metrics(record, book, self.contract)
        for payload in ('{"x":NaN}', '{"x":1e999}', '{"x":-Infinity}', '{"x":0,"x":1}'):
            with self.assertRaises(ValueError):
                g.parse(payload)

    def test_cli_retains_failures_and_never_accepts_cross_environment_latency(self):
        runner = g.execute.side_effect
        case = self.books[0]["id"]
        for scenario, arch, expected_rc in (("slow", "X64", 1), ("slow", "ARM64", 0),
                                           ("corruption", "ARM64", 1), ("crash", "ARM64", 1)):
            def changed(command, out, err, timeout, affinity):
                item = runner(command, out, err, timeout, affinity)
                if out.name.startswith(case):
                    raw = g.parse(out.read_bytes())
                    if scenario == "slow":
                        raw["open_ms"] *= 2
                        raw["first_visible_ms"] += 10
                    elif scenario == "corruption":
                        for sample in raw["samples"]:
                            sample["position_hash"] = "f" * 16
                    else:
                        item.update(exit_code=1, failure="process_failure")
                    out.write_bytes(g.encoded(raw))
                    item["stdout_sha256"] = g.sha256(out)
                return item

            dest = self.work / (scenario + arch)
            with self.subTest(scenario=scenario, arch=arch), patch.object(g, "read_registry", return_value=({}, self.budgets)), \
                    patch.object(g, "verify_new_origins"), patch.object(g, "execute", side_effect=changed), \
                    patch.dict(os.environ, RUNNER_ARCH=arch, GITHUB_RUN_ID="102"), \
                    redirect_stdout(io.StringIO()):
                self.assertEqual(g.main(["check", *self.argv, "--output", str(dest)]), expected_rc)
                gate = g.parse((dest / "gate.json").read_bytes())
                self.assertFalse(gate["accepted"])
                self.assertIs(gate["human_review_required"], arch == "X64")
                self.assertEqual(len(list((dest / "raw").glob("*.json"))), 40)
                if arch == "X64":
                    self.assertTrue(gate["breaches"])
                if scenario == "corruption":
                    self.assertIn("signatures", str(gate["problems"]))

    def test_ci_archive_register_and_separate_cli_check(self):
        archive = self.archive()
        job = dict(head_sha=self.source, name="reading-perf-e1-freeze", conclusion="success")
        run = dict(id=100, run_attempt=1, head_sha=self.source, path=".github/workflows/reading-perf-e1.yml",
                   event="workflow_dispatch", status="completed", conclusion="success")
        artifact = dict(name="reading-perf-e1-100-1", digest="sha256:" + g.sha256(archive))
        with patch.object(g, "REGISTRY", self.registry), patch.object(g, "verify_new_origins"), redirect_stdout(io.StringIO()):
            for wrong in (dict(artifact, digest="sha256:" + "0" * 64), dict(artifact, name="wrong-attempt")):
                with patch.object(g, "github", side_effect=[run, {"jobs": [job]}, {"artifacts": [wrong]}]):
                    with self.assertRaisesRegex(ValueError, "GitHub"):
                        g.register(archive, self.registry)
            self.assertEqual(g.parse(self.registry.read_bytes()), self.empty)
            with patch.object(g, "github", side_effect=[run, {"jobs": [dict(job, name="reading-perf-e1")]}]):
                with self.assertRaisesRegex(ValueError, "job"):
                    g.register(archive, self.registry)
            for _ in range(2):
                with patch.object(g, "github", side_effect=[run, {"jobs": [job]}, {"artifacts": [artifact]}]):
                    self.assertEqual(g.main(["register", "--artifact", str(archive)]), 0)
            self.assertEqual(len(g.read_registry(self.registry)[1]), 1)
            for run_id, arch, rc, accepted in (("100", "X64", 1, False), ("101", "X64", 0, True),
                                                ("102", "ARM64", 0, False)):
                out = self.work / run_id
                with patch.dict(os.environ, GITHUB_RUN_ID=run_id, RUNNER_ARCH=arch):
                    self.assertEqual(g.main(["check", *self.argv, "--output", str(out)]), rc)
                self.assertIs(g.parse((out / "gate.json").read_bytes())["accepted"], accepted)
                self.assertEqual(len(g.parse((out / "summary.json").read_bytes())["attempts"]), 40)
        path = self.registry.parent / self.entry["budget_path"]
        changed = copy.deepcopy(self.budget)
        case = self.books[0]["id"]
        changed["limits"][case]["open_ms"] += 1
        path.write_bytes(g.encoded(changed))
        data = g.parse(self.registry.read_bytes())
        data["environments"][0]["budget_sha256"] = g.sha256(path)
        self.registry.write_bytes(g.encoded(data))
        with self.assertRaises(ValueError):
            g.read_registry(self.registry)

    def test_new_registry_hash_requires_independent_actions_origin(self):
        entry = dict(self.entry, artifact_sha256="a" * 64)
        registry = dict(self.empty, environments=[entry])
        prior = subprocess.CompletedProcess([], 0, stdout=g.encoded(registry))
        with patch.object(subprocess, "run", return_value=prior), patch.object(g, "verify_origin") as authenticate:
            g.verify_new_origins(registry, self.budgets)
            authenticate.assert_not_called()
            changed = dict(registry, environments=[dict(entry, artifact_sha256="b" * 64)])
            g.verify_new_origins(changed, self.budgets)
            authenticate.assert_called_once_with(self.budget, "b" * 64)

    def test_refuses_handwritten_archive_and_missing_evidence(self):
        raw = "raw/" + self.summary["attempts"][0]["stdout"]
        budget = "derived/budgets.json"
        for name, member, mutate in (
                ("failed process", "summary.json", lambda s: s["attempts"][0].update(exit_code=1)),
                ("missing process", "summary.json", lambda s: s["attempts"].pop()),
                ("missing provenance", "summary.json", lambda s: s["environment"].pop("run_id")),
                ("foreign exporter", "summary.json", lambda s: s["environment"].update(exporter_sha256="0"*64)),
                ("tampered sample", raw, lambda r: r.update(open_ms=123)),
                ("rewritten p95", "summary.json", lambda s: s["results"]["p95"][self.books[0]["id"]].update(open_ms=99)),
                ("loose bound", budget, lambda b: b["limits"][self.books[0]["id"]].update(open_ms=123)),
                ("wrong cap", budget, lambda b: b["formula"].update(byte_multiplier=2)),
                ("wrong identity", "environment_entry.json", lambda e: e.update(cpu_model="other"))):
            members = dict(self.members)
            value = g.parse(members[member])
            mutate(value)
            members[member] = g.encoded(value)
            with self.subTest(name=name), self.assertRaises((ValueError, KeyError)):
                g.verify_zip(self.archive(members))
        members = dict(self.members)
        del members[raw]
        with self.assertRaisesRegex(ValueError, "inventory"):
            g.verify_zip(self.archive(members))
        with self.assertRaisesRegex(ValueError, "binary digest"):
            g.verify_zip(self.archive(dict(self.members, **{"reading-real-benchmark": b"altered"})))


class CpuAffinity(unittest.TestCase):
    def test_each_subprocess_pins_to_first_allowed_cpu(self):
        from measure_reading_real import execute
        with tempfile.TemporaryDirectory() as tmp, patch.object(os, "sched_getaffinity", create=True, return_value={4, 2}), \
                patch.object(os, "sched_setaffinity", create=True) as pin:
            def launch(command, *, stdout, stderr, timeout, env, preexec_fn):
                self.assertEqual(env["OMP_NUM_THREADS"], "1")
                preexec_fn()
                return subprocess.CompletedProcess(command, 0)

            with patch.object(subprocess, "run", side_effect=launch):
                result = execute(["benchmark"], Path(tmp) / "out", Path(tmp) / "err", 10, affinity=True)
            self.assertEqual(result["exit_code"], 0)
            pin.assert_called_once_with(0, {2})


if __name__ == "__main__":
    unittest.main(verbosity=2)
