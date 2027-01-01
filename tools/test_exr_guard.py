# SPDX-License-Identifier: MIT
"""Filesystem-only checks. Never invokes Cargo, an EXReader engine or an AI provider."""

import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import types
import unittest
from unittest.mock import patch

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))
import exr_guard as guard
import exr_policy as policy

PY = [sys.executable, "-I", "-B"]
ROOT = TOOLS.parent


class Sandbox(unittest.TestCase):
    @unittest.skipUnless(os.name == "nt", "Windows Cargo artifacts")
    def test_idle_trim_threshold(self):
        root = self.base / "run"
        deps = root / "target" / "debug" / "deps"
        deps.mkdir(parents=True)
        lock = deps.parent / ".cargo-lock"
        lock.touch()
        exe = deps / "test-a123456789abcdef.exe"
        pdb = exe.with_suffix(".pdb")
        for f in (exe, pdb, deps / "user.exe", deps / "keep.rlib"):
            f.write_bytes(b"abc")
            os.utime(f, (1_700_000_000, 1_700_000_000))
        fresh = deps / "fresh-a123456789abcdef.exe"
        fresh.touch()
        idle = types.SimpleNamespace(may_run=lambda names: False)
        self.assertEqual(guard.trim_tests(root, 10 * guard.GIB - 1, idle), 0)
        # Test dispatch continues after Cargo releases its build lock. Pending
        # programs can be much older than the two-minute cooldown.
        for process in ("cargo.exe", "cargo-nextest.exe"):
            running = types.SimpleNamespace(may_run=lambda names: process in names)
            self.assertEqual(guard.trim_tests(root, 10 * guard.GIB, running), 0)
            self.assertTrue(exe.exists() and pdb.exists())
        self.assertEqual(guard.trim_tests(root, 10 * guard.GIB, None), 0)
        self.assertEqual(guard.trim_tests(root, 10 * guard.GIB, idle), 6)
        self.assertFalse(exe.exists() or pdb.exists())
        self.assertTrue(fresh.exists() and (deps / "user.exe").exists() and (deps / "keep.rlib").exists())
        self.assertEqual(lock.stat().st_size, 0)

    @unittest.skipUnless(os.name == "nt", "Windows Cargo artifacts")
    def test_trim_defers_disappearing_profiles_but_rejects_unsafe_paths(self):
        root = self.base / "run"
        deps = root / "target" / "debug" / "deps"
        deps.mkdir(parents=True)
        lock = deps.parent / ".cargo-lock"
        lock.touch()
        exe = deps / "test-a123456789abcdef.exe"
        exe.write_bytes(b"test")
        os.utime(exe, (1_700_000_000, 1_700_000_000))
        idle = types.SimpleNamespace(may_run=lambda names: False)
        checked = guard.checked

        def check(path, **kwargs):
            if path == target:
                raise error
            return checked(path, **kwargs)

        with patch.object(guard, "checked", side_effect=check):
            for target, error in ((deps, FileNotFoundError()), (lock, PermissionError())):
                with self.subTest(path=target):
                    self.assertEqual(guard.trim_tests(root, guard.TRIM_CACHE, idle), 0)
                    self.assertTrue(exe.exists())
            target, error = deps, guard.GuardError("Unsafe path")
            with self.assertRaises(guard.GuardError):
                guard.trim_tests(root, guard.TRIM_CACHE, idle)
        self.assertTrue(exe.exists())
        self.assertEqual(guard.trim_tests(root, guard.TRIM_CACHE, idle), 4)

    @unittest.skipUnless(os.name == "nt", "Windows Cargo artifacts")
    def test_trim_uses_each_profile_lock_and_preserves_release_binaries(self):
        root = self.base / "run"
        target = root / "target"
        idle = types.SimpleNamespace(may_run=lambda names: False)
        running = types.SimpleNamespace(may_run=lambda names: "cargo.exe" in names)
        for profile in ("debug", "release"):
            deps = target / profile / "deps"
            deps.mkdir(parents=True)
            test = deps / "reflow-0123456789abcdef.exe"
            test.write_bytes(b"test")
            os.utime(test, (1_700_000_000, 1_700_000_000))
        deps = target / "release" / "deps"
        test = deps / "reflow-0123456789abcdef.exe"
        # No release lock yet. A debug lock must never authorize a release trim.
        (target / "debug" / ".cargo-lock").touch()
        self.assertEqual(guard.trim_tests(root, guard.TRIM_CACHE, idle), 4)
        self.assertTrue(test.exists())
        ordinary = target / "release" / "reader.exe"
        ordinary.write_bytes(b"app")
        os.utime(ordinary, (1_700_000_000, 1_700_000_000))
        linked = deps / "reader-0123456789abcdef.exe"
        linked.hardlink_to(ordinary)
        (target / "release" / ".cargo-lock").touch()
        self.assertEqual(guard.trim_tests(root, guard.TRIM_CACHE, running), 0)
        self.assertTrue(test.exists())
        self.assertEqual(guard.trim_tests(root, guard.TRIM_CACHE, idle), 4)
        self.assertFalse(test.exists())
        self.assertTrue(ordinary.exists() and linked.exists())

    @unittest.skipUnless(os.name == "nt", "Windows job membership")
    def test_job_checks_only_its_own_children_before_trim(self):
        record, lock, path = self.active()
        tree = guard.Tree()
        self.addCleanup(tree.close)
        tree.start([*PY, "-c", "import time; time.sleep(60)"], self.store.child_env(record))
        self.assertTrue(tree.job.may_run({Path(sys.executable).name.lower()}))
        self.assertFalse(tree.job.may_run({"cargo.exe"}))
        with patch.object(tree.job, "query", return_value=False):
            self.assertTrue(tree.job.may_run({"cargo.exe"}))
        tree.close()
        self.store.finish(record, lock, "cancelled", 130, 0)

    def setUp(self):
        self.inside_pool = bool(os.environ.get("EXR_RUN_DIR"))
        temp = tempfile.TemporaryDirectory(prefix="exr-guard-check-")
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.repo = self.base / "repo"
        self.repo.mkdir()
        self.enterContext(patch.dict(os.environ, {"LOCALAPPDATA": str(self.base),
                                                 "XDG_CACHE_HOME": str(self.base)}))
        for k in ("EXR_RUN_DIR", "EXR_AGENT", "EXR_RUN_TOKEN", "EXR_REPORT_DIR", "EXR_QA_DIR",
                  "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"):
            os.environ.pop(k, None)
        self.store = guard.Store(root=self.repo)
        self.enterContext(patch.object(guard, "MIN_FREE", 0))

    def launch(self, snippet, *args):
        with contextlib.redirect_stderr(io.StringIO()):
            return guard.run(self.store, "stub", [*PY, "-c", snippet, *map(str, args)])

    def receipts(self):
        return [guard.read_json(p, 3 << 20) for p in self.store.reports.glob("*.json")]

    def empty(self):
        self.assertEqual(list(self.store.runs.iterdir()), [])
        self.assertEqual(list(self.store.leases.iterdir()), [])

    def active(self):
        record, lock = self.store.prepare("unit")
        self.addCleanup(lock.close)
        return record, lock, self.store.runs / record["id"]

    def test_delete_pending_directory_restarts_measurement(self):
        (self.repo / "payload").write_bytes(b"abc")
        child = self.repo / "rmeta-temp"
        child.mkdir()
        scan = os.scandir
        def deleting(path):
            if Path(path) == child:
                child.rmdir()
                exc = PermissionError("delete pending")
                exc.winerror = 5
                raise exc
            return scan(path)
        with patch.object(os, "scandir", side_effect=deleting):
            self.assertEqual(guard.usage(self.repo, disposable=True), 3)

    def test_concurrent_qa_removal_revalidates_remaining_files(self):
        (self.repo / "payload").write_bytes(b"abc")
        child = self.repo / "qa"
        child.mkdir()
        scan = os.scandir
        attempts = []
        def pending(path):
            if Path(path) == child:
                attempts.append(path)
                if len(attempts) == 6:
                    child.rmdir()
                exc = PermissionError("delete pending")
                exc.winerror = 5
                raise exc
            return scan(path)
        with patch.object(os, "scandir", side_effect=pending), patch.object(time, "sleep"):
            self.assertEqual(guard.usage(self.repo, disposable=True), 3)
        self.assertEqual(len(attempts), 6)

    def test_unreadable_directory_still_blocks_measurement(self):
        for code in (5, 32, 33, 1234):
            with self.subTest(winerror=code):
                exc = PermissionError("denied")
                exc.winerror = code
                with patch.object(os, "scandir", side_effect=exc) as scan, patch.object(time, "sleep"):
                    with self.assertRaises(PermissionError):
                        guard.usage(self.repo)
                    self.assertEqual(scan.call_count, 1 if code == 1234 else 9)

    def test_success_with_separate_reports(self):
        self.assertEqual(self.launch("""
import os,tempfile,pathlib
d = pathlib.Path(os.environ['EXR_RUN_DIR'])
assert d / 'tmp' == pathlib.Path(tempfile.gettempdir())
assert d / 'target' == pathlib.Path(os.environ['CARGO_TARGET_DIR'])
assert os.environ['CARGO_INCREMENTAL'] == '0'
(d/'target'/'cache.o').write_bytes(b'a'*1024)
(d/'reports'/'native.json').write_text('{"passed":42}')
(d/'reports'/'private.txt').write_text('do not retain')
(d/'reports'/'huge.json').write_bytes(b'x'*2200000)
"""), 0)
        self.empty()
        receipt, = self.receipts()
        self.assertEqual(receipt["reports"], {"native.json": {"passed": 42}})
        self.assertEqual(receipt["after"]["managed"], 0)
        self.assertGreater(receipt["removed_bytes"], 2_000_000)
        self.assertNotIn("token", receipt)
        self.assertNotIn("argv", receipt)

    def test_failed_child_keeps_exit_code(self):
        self.assertEqual(self.launch("import sys;sys.exit(17)"), 17)
        self.empty()
        self.assertEqual(self.receipts()[0]["status"], "failed")

    def test_reap_preserves_reports_when_snapshot_fails_after_removal(self):
        data, lease, path = self.active()
        (path / "reports" / "native.json").write_text('{"passed":42}')
        with patch.object(self.store, "snapshot", side_effect=OSError("snapshot unavailable")):
            with self.assertRaises(OSError):
                self.store.finish(data, lease, "ok", 0, 0)
        self.assertFalse(path.exists())
        with self.store.exclusive():
            self.assertEqual(self.store.recover(), 1)
        self.empty()
        receipt, = self.receipts()
        self.assertEqual(receipt["status"], "recovered")
        self.assertEqual(receipt["reports"], {"native.json": {"passed": 42}})
        self.assertGreater(receipt["removed_bytes"], 0)

    def test_reap_preserves_completed_receipt_if_lease_removal_failed(self):
        data, lease, path = self.active()
        (path / "reports" / "native.json").write_text('{"passed":42}')
        metadata = self.store.leases / (data["id"] + ".json")
        unlink = Path.unlink

        def deny_metadata_removal(file, *args, **kwargs):
            if file == metadata:
                raise PermissionError("busy lease")
            return unlink(file, *args, **kwargs)

        with patch.object(Path, "unlink", new=deny_metadata_removal):
            with self.assertRaises(PermissionError):
                self.store.finish(data, lease, "ok", 0, 0)
        receipt, = self.receipts()
        self.assertEqual(receipt["status"], "ok")
        with self.store.exclusive():
            self.assertEqual(self.store.recover(), 1)
        self.empty()
        self.assertEqual(self.receipts(), [receipt])

    def test_reap_refuses_unverified_pending_reports_before_deleting(self):
        data, lease, path = self.active()
        (path / "reports" / "native.json").write_text("42")
        with patch.object(guard, "remove_owned", side_effect=PermissionError("busy run")):
            with self.assertRaises(PermissionError):
                self.store.finish(data, lease, "ok", 0, 0)
        file = self.store.reports / (data["id"] + ".json")
        pending = guard.read_json(file)
        with patch.object(guard, "REPORT_BYTES", 64):
            for change in ({"directory": [0, 0]}, {"reports": {"../outside.json": 1}},
                           {"reports": {f"{i}.json": 1 for i in range(17)}},
                           {"reports": {"large.json": "x" * 65}}):
                guard.atomic_json(file, {**pending, **change})
                with self.store.exclusive(), self.assertRaises(guard.GuardError):
                    self.store.recover()
                self.assertTrue(path.exists())

    def test_refuse_before_spawning_and_preserve_other_areas(self):
        outside = self.repo / "rust" / "target" / "qa-20" / "rust" / "target"
        outside.mkdir(parents=True)
        f = outside / "unknown"
        f.write_bytes(b"old work")
        with patch.object(guard, "MAX_CACHE", f.stat().st_size), patch.object(guard, "Tree") as tree:
            with self.assertRaises(guard.GuardError):
                self.launch("raise AssertionError")
            tree.assert_not_called()
        self.assertEqual(f.read_bytes(), b"old work")
        with patch.object(guard, "MIN_FREE", 50 * guard.GIB), \
                patch.object(shutil, "disk_usage", return_value=types.SimpleNamespace(free=50 * guard.GIB - 1)):
            with self.assertRaisesRegex(guard.GuardError, "below 50"):
                self.launch("raise AssertionError")
        self.empty()

    def test_live_over_budget_and_short_command(self):
        for end in ("", "; time.sleep(20)"):
            with self.subTest(end=end), patch.object(guard, "MAX_CACHE", 1024):
                started = time.monotonic()
                self.assertEqual(self.launch(
                    "import os,pathlib,time; (pathlib.Path(os.environ['EXR_QA_DIR']) / 'probe').write_bytes(b'1'*4096)"
                    + end), 125)
                self.assertLess(time.monotonic()-started, 12)
                self.empty()
        self.assertTrue(all(r["status"] == "blocked" for r in self.receipts()))

    def test_volume_drops_during_work(self):
        real = self.store.snapshot
        started = self.base / "child-started"

        def snapshot(live=False):
            sample = real(live=live)
            if started.exists() and sample["managed"]:
                sample["free"] = 1
            return sample

        with patch.object(self.store, "snapshot", snapshot), patch.object(guard, "MIN_FREE", 2):
            self.assertEqual(self.launch(
                "import os,sys,pathlib,time;pathlib.Path(sys.argv[1]).touch();"
                "(pathlib.Path(os.environ['EXR_QA_DIR'])/'fragment').write_text('disk');time.sleep(15)",
                started), 125)
        self.assertTrue(started.exists())
        self.empty()

    def test_cancellation_and_launch_exception(self):
        for error in (KeyboardInterrupt, OSError):
            with self.subTest(exception=error), patch.object(guard.Tree, "release", side_effect=error):
                if error is KeyboardInterrupt:
                    self.assertEqual(self.launch("raise AssertionError"), 130)
                else:
                    with self.assertRaises(OSError):
                        self.launch("raise AssertionError")
                self.empty()

    def test_lease_is_live_until_unlocked_and_shared_across_worktrees(self):
        one, lock, path = self.active()
        (path/"tmp"/"data").write_bytes(b"x"*400)
        sibling = self.base/"another"
        sibling.mkdir()
        other = guard.Store(root=sibling)
        with patch.object(guard, "MAX_CACHE", 300), self.assertRaises(guard.GuardError):
            other.prepare("other")
        self.assertEqual((path/"tmp"/"data").stat().st_size, 400)
        with patch.dict(os.environ, self.store.child_env(one)):
            self.assertEqual(other.validated_run(), path)
            with self.assertRaises(SystemExit):
                guard.tool_run(self.repo/"original.epub")
            self.assertEqual(guard.tool_run(path/"qa"/"case"), path)
            with patch.dict(os.environ, EXR_RUN_TOKEN="bad"), self.assertRaises(guard.GuardError):
                other.validated_run()
            lock.close()
            with self.assertRaises(guard.GuardError):
                other.validated_run()
        new, lease = other.prepare("other")
        self.addCleanup(lease.close)
        self.assertFalse(path.exists())
        self.assertEqual(self.receipts()[0]["status"], "recovered")
        other.finish(new, lease, "ok", 0, 0)
        self.empty()

    def test_keep_live_even_if_a_different_run_was_abandoned(self):
        rec, lock, a = self.active()
        old, dead, b = self.active()
        dead.close()
        with self.store.exclusive():
            self.assertEqual(self.store.recover(), 1)
        self.assertTrue(a.exists())
        self.assertFalse(b.exists())
        self.store.finish(rec, lock, "ok", 0, 0)
        self.empty()

    def test_do_not_remove_unregistered_or_replaced_directory(self):
        data, lease, path = self.active()
        lease.close()
        path.rename(self.base/"saved")
        path.mkdir()
        keep = path / "book.epub"
        keep.write_bytes(b"user")
        with self.assertRaises(guard.GuardError):
            self.store.prepare("new")
        self.assertEqual(keep.read_bytes(), b"user")
        foreign = self.store.runs / "manual"
        foreign.mkdir()
        with self.assertRaises(guard.GuardError):
            self.store.lease("../manual")
        self.assertTrue(foreign.is_dir())

    def inject_entry(self, path, stat_result):
        # A real junction in a shared run would halt every concurrent guard.
        # Present this entry only to the sandbox's own scanner.
        scan = os.scandir
        def listing(directory):
            if isinstance(directory, int) or Path(directory) != path.parent:
                return scan(directory)
            def item_stat(*, follow_symlinks):
                self.assertFalse(follow_symlinks)
                return stat_result
            item = types.SimpleNamespace(name=path.name, path=str(path), stat=item_stat)
            with scan(directory) as it:
                return contextlib.nullcontext(iter([*it, item]))
        self.enterContext(patch.object(os, "scandir", side_effect=listing))

    def test_quarantine_worktree(self):
        data, lease, path = self.active()
        keep = path/"tmp"/"test"
        keep.touch()
        self.inject_entry(path / "qa" / ".git", keep.stat())
        with self.assertRaisesRegex(guard.GuardError, "Protected"):
            self.store.finish(data, lease, "failed", 1, 0)
        self.assertTrue(keep.exists())
        with self.assertRaises(guard.GuardError):
            self.store.prepare("again")

    def test_link_or_junction_never_followed(self):
        data, lease, path = self.active()
        original = self.repo/"source.rs"
        original.write_text("keep me")
        link = path / "tmp" / "nested"
        if self.inside_pool:
            self.inject_entry(link, types.SimpleNamespace(
                st_mode=self.repo.stat().st_mode if os.name == "nt" else guard.stat.S_IFLNK,
                st_file_attributes=guard.stat.FILE_ATTRIBUTE_REPARSE_POINT,
            ))
        elif os.name == "nt":
            import _winapi
            _winapi.CreateJunction(str(self.repo), str(link))
        else:
            link.symlink_to(self.repo, target_is_directory=True)
        with self.assertRaises(guard.GuardError):
            self.store.finish(data, lease, "ok", 0, 0)
        self.assertEqual(original.read_text(), "keep me")
        self.assertTrue(path.exists())

    def test_bounded_reports_and_preserve_foreign_files(self):
        with patch.object(guard, "KEEP_REPORTS", 2):
            for i in range(4):
                data, lock, path = self.active()
                (path/"reports"/"run.json").write_text(str(i))
                self.store.finish(data, lock, "ok", 0, 0)
                (self.store.reports/"manual.txt").touch()
            self.assertEqual(len(self.receipts()), 2)
            self.assertTrue((self.store.reports/"manual.txt").is_file())

    def test_reject_output_override(self):
        with contextlib.redirect_stderr(io.StringIO()), patch.object(guard, "Tree") as tree:
            self.assertEqual(guard.run(self.store, "agent", ["cargo", "build", "--target-dir", "../oops"]), 125)
            self.assertEqual(guard.run(self.store, "agent", ["cmake", "-S", ".", "-B", "build"]), 125)
            self.assertEqual(guard.run(self.store, "agent", ["ctest", "--test-dir", "build"]), 125)
            tree.assert_not_called()
        self.empty()

    @unittest.skipUnless(os.name == "nt", "Windows kernel Job object")
    def test_hard_stop_kills_descendant_and_recovers_on_next_start(self):
        # The simulated worker leaves a grandchild with an open file. On
        # Windows an alive grandchild would prevent deletion of that file.
        signal_file = self.base / "has-grandchild"
        program = """import pathlib,subprocess,sys,time,os
child = 'import os,sys,pathlib,time; f=open(pathlib.Path(os.environ["EXR_RUN_DIR"])/"held","wb");pathlib.Path(sys.argv[1]).touch();time.sleep(30)'
subprocess.run([sys.executable,'-I','-B','-c',child,sys.argv[1]])
"""
        supervisor = """import sys,pathlib
sys.path.insert(0,sys.argv[1])
import exr_guard as g
g.MIN_FREE=0
sys.exit(g.run(g.Store(root=pathlib.Path(sys.argv[2])),'test-crash',[sys.executable,'-I','-B','-c',sys.argv[3],sys.argv[4]]))
"""
        proc = subprocess.Popen([*PY, "-c", supervisor, str(TOOLS), str(self.repo), program,
                                 str(signal_file)], stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 12
            while not signal_file.exists() and proc.poll() is None and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertTrue(signal_file.exists())
            with self.store.exclusive():
                self.assertEqual(self.store.recover(), 0)
        finally:
            proc.kill()
            proc.wait(10)
        self.assertTrue(any(self.store.runs.iterdir()))
        rec, lease, path = self.active()
        self.assertEqual(list(self.store.runs.iterdir()), [path])
        self.store.finish(rec, lease, "ok", 0, 0)
        self.empty()

    def test_command_policy(self):
        for line in ("git status --short", "Get-Content file | Select-Object -First 1",
                     "python -I -B tools/exr_guard.py run --agent agy -- cargo test",
                     r"python tools\exr_guard.py status"):
            self.assertIsNone(policy.decision(line, self.store), line)
        for line in ("cargo test", "cmake --build build", "claude -p task", "agy chat",
                     "python setup.py", "git status; cargo test", "git diff | pwsh",
                     "python tools/exr_guard.py status && cargo build",
                     "python tools/exr_guard.py run --agent cli -- git status; ninja"):
            self.assertTrue(policy.decision(line, self.store), line)
        record, lease, path = self.active()
        with patch.dict(os.environ, self.store.child_env(record)):
            self.assertIsNone(policy.decision("cargo test", self.store))
            self.assertTrue(policy.decision("cargo test --target-dir stray", self.store))
        self.store.finish(record, lease, "ok", 0, 0)

    def test_project_hooks_using_real_command_strings(self):
        # The strings are the static, checked-in hook commands, never tool input.
        for host, filename in (("codex", ".codex/hooks.json"), ("claude", ".claude/settings.json"),
                               ("agy", ".agents/hooks.json")):
            cfg = json.loads((ROOT / filename).read_text(encoding="utf-8"))
            hooks = cfg["exreader-storage" if host == "agy" else "hooks"]
            invoke = hooks["PreToolUse"][0]["hooks"][0]["command"]
            for line, denied in (("cargo test", True), ("git status", False),
                                 ("python -I -B tools/exr_guard.py run --agent ci -- cargo test", False)):
                with self.subTest(host=host, line=line):
                    event = {"toolCall": {"args": {"CommandLine": line}}} if host == "agy" else {
                        "tool_input": {"command": line}}
                    p = subprocess.run(invoke, shell=True, cwd=TOOLS, text=True,
                                       input=json.dumps(event), capture_output=True, timeout=10)
                    self.assertEqual(p.returncode, 0, p.stderr)
                    doc = json.loads(p.stdout or "{}")
                    actual = doc.get("decision") if host == "agy" else (
                        doc.get("hookSpecificOutput", {}).get("permissionDecision"))
                    self.assertEqual(actual, "deny" if denied else None)


if __name__ == "__main__":
    unittest.main()
