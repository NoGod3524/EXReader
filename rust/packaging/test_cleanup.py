# SPDX-License-Identifier: MIT
"""Cleanup integration checks with fake inputs. No native compiler, browser or engine."""

import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
RUST = HERE.parent
sys.path[:0] = [str(HERE), str(RUST / "crates/exreader-abi/tools")]
import native_tests
import windows


class Cleanup(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.target = self.home / "target"
        self.target.mkdir()
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))
        for module in (native_tests, windows):
            self.enterContext(patch.object(module, "TARGET", self.target))
            self.enterContext(patch.object(module, "os", types.SimpleNamespace(name="nt")))
            self.enterContext(patch.object(module, "tool_run", return_value=None))
        self.enterContext(patch.object(shutil, "which", return_value="stub"))
        self.enterContext(patch.object(native_tests, "check_binaries"))
        self.enterContext(patch.object(native_tests, "check_dll_icc"))
        self.dll = self.home/"exreader_abi.dll"
        self.dll.write_bytes(b"fake")
        self.dll.with_suffix(".dll.lib").touch()

    def native(self, *extra, fail=False):
        argv = ["native_tests.py", "--dll", str(self.dll), "--group", "test_abi", *extra]

        def fake_client(args, matrix, selected):
            (args.out/"mock.exe").touch()
            (args.out/"report.json").write_text('{"passed":123}')
            if fail:
                raise RuntimeError("test cancelled")
            return 0

        with patch.object(sys, "argv", argv), patch.object(native_tests, "run_clients", fake_client):
            return native_tests.main()

    def test_success(self):
        self.assertEqual(self.native(), 0)
        self.assertEqual(list(self.target.iterdir()), [self.target/"native-latest.json"])

    def test_failure_retains_only_report(self):
        with self.assertRaisesRegex(RuntimeError, "cancelled"):
            self.native(fail=True)
        self.assertEqual(list(self.target.iterdir()), [self.target/"native-latest.json"])
        self.assertEqual(json.loads((self.target/"native-latest.json").read_text()), {"passed": 123})

    def test_managed_report(self):
        (self.home/"reports").mkdir()
        native_tests.tool_run.return_value = self.home
        self.native()
        self.assertFalse(list(self.target.iterdir()))
        self.assertEqual(len(list((self.home/"reports").glob("native-*.json"))), 1)

    def test_explicit_manual_destination_survives(self):
        dest = self.home/"manual"
        self.native("--out", str(dest))
        self.assertTrue((dest/"mock.exe").is_file())
        self.assertTrue((dest/"report.json").is_file())

    def test_supervised_package_requires_explicit_release(self):
        parse = windows.options().parse_args
        self.assertEqual(windows.package_directory(self.home, parse([]).keep_release),
                         self.home/"qa"/"dist")
        self.assertEqual(windows.package_directory(self.home, parse(["--keep-release"]).keep_release),
                         RUST/"dist")
        self.assertEqual(windows.package_directory(None, False), RUST/"dist")

    def test_package_staging_is_reclaimed_on_failure(self):
        (self.home/"include").mkdir()
        (self.home/"include"/"stub.h").write_text(
            '#define EXR_SDK_VERSION "1.0.0"\n#define EXR_ABI_VERSION 1u\nEXR_API int exr_stub();')
        (self.home/"Cargo.toml").write_text('[workspace.package]\nversion="1.0.0"\n')
        (self.home/"exreader.exe").write_bytes(b"stub")
        args = ["windows.py", "--input", str(self.home)]
        seen = []

        def stop(*params):
            scratch = params[-1]
            (scratch/"stage").mkdir()
            seen.append(scratch)
            raise RuntimeError("stopped before compiler")

        with patch.object(sys, "argv", args), patch.object(windows, "ROOT", self.home), \
                patch.object(windows, "RUST", self.home), \
                patch.object(windows, "exports", return_value={"exr_stub"}), \
                patch.object(windows, "run", return_value="exreader 1.0.0"), \
                patch.object(windows, "check_icc", stop), self.assertRaisesRegex(RuntimeError, "stopped"):
            windows.main()
        self.assertEqual(len(seen), 1)
        self.assertFalse(seen[0].exists())
        self.assertEqual(self.dll.read_bytes(), b"fake")

    def test_wasm_scratch_success_and_failure(self):
        code = """
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
const {scratch} = await import(process.argv[1]);
for (const prefix of ["wasm-tests-", "wasm-browser-"]) {
  for (const fail of [false, true]) {
    try {
      await scratch(prefix, async path => {
        await writeFile(join(path, "tmp"), "fixture");
        if (fail) throw new Error("intentional");
      });
    } catch (e) {
      if (!fail || e.message !== "intentional") throw e;
    }
  }
}
"""
        env = dict(os.environ, CARGO_TARGET_DIR=str(self.target), EXR_RUN_DIR=str(self.home),
                   EXR_RUN_TOKEN="fixture")
        subprocess.run(["node", "--input-type=module", "-e", code,
                        (RUST/"wasm"/"scratch.mjs").as_uri()], env=env, timeout=10, check=True)
        self.assertFalse(list(self.target.iterdir()))


if __name__ == "__main__":
    unittest.main()
