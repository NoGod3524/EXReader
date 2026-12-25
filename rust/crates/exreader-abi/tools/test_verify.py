# SPDX-License-Identifier: MIT
"""Checks for verify.py option handling and compile commands. No compiler or Cargo build needed."""
import argparse
import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[2] / "packaging")]

import icc_probe  # noqa: E402
import native_tests  # noqa: E402
import verify  # noqa: E402

BINARIES = ["exreader_abi.dll", "exreader_abi.dll.lib", "exreader_abi.lib"]


class Options(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.bin, self.out = self.root / "bin", self.root / "out"
        self.bin.mkdir()
        for name in BINARIES:
            (self.bin / name).touch()
        self.reference = ["--icc"]
        for option, file in [("--lcms-include", "lcms2.h"), ("--miniz-include", "miniz.h"),
                             ("--lcms-lib", "lcms.lib"), ("--miniz-lib", "miniz.lib")]:
            path = self.root / file
            path.touch()
            self.reference += [option, str(path.parent if file.endswith(".h") else path)]
        self.detect = self.patch(icc_probe, "detect", return_value=False)
        self.patch(verify.shutil, "which", return_value="cl.exe")
        self.binaries = self.patch(native_tests, "check_binaries")
        self.patch(native_tests.subprocess, "check_output",
                   return_value=b"/DEFAULTLIB:LIBCMT")

    def patch(self, *args, **kwargs):
        patcher = mock.patch.object(*args, **kwargs)
        self.addCleanup(patcher.stop)
        return patcher.start()

    def parse(self, *argv):
        return verify.parse(["--bin", str(self.bin), "--out", str(self.out), *argv])

    def rejects(self, message, *argv):
        errors = io.StringIO()
        with contextlib.redirect_stderr(errors), self.assertRaises(SystemExit) as caught:
            self.parse(*argv)
        self.assertEqual(caught.exception.code, 2)
        self.assertIn(message, errors.getvalue())

    def test_tasks(self):
        self.assertEqual(self.parse().tasks, ["signatures", "layout", "static", "consumers"])
        args = self.parse("signatures", "layout", "exports")
        self.assertEqual(args.tasks, ["signatures", "layout", "exports"])
        self.assertEqual((args.bin, args.out, args.icc), (self.bin, self.out, False))
        # Options can separate task names.
        args = verify.parse(["exports", "--bin", str(self.bin), "layout", "--out", str(self.out)])
        self.assertEqual(args.tasks, ["exports", "layout"])
        self.rejects("Unknown task: export", "layout", "export")

    def test_header_tasks_need_no_binaries(self):
        for name in BINARIES:
            (self.bin / name).unlink()
        self.parse("signatures", "layout")
        self.detect.assert_not_called()
        self.binaries.assert_not_called()
        self.rejects("exreader_abi.dll", "exports")
        self.rejects("exreader_abi.lib", "static")
        self.rejects("exreader_abi.dll.lib", "consumers")

    def test_mode_must_match(self):
        self.parse("consumers", "corpus")
        self.rejects("without ICC", *self.reference, "consumers")
        self.detect.return_value = True
        self.rejects("Use --icc", "consumers")
        self.rejects("Use --icc", "corpus")
        # The remaining tasks do not depend on colors.
        self.parse("signatures", "layout", "exports", "static")
        self.parse(*self.reference, "consumers")

    def test_reference(self):
        self.detect.return_value = True
        args = self.parse(*self.reference, "corpus")
        self.assertEqual(args.icc_runtime, "/MT")
        header = args.icc_include[0] / native_tests.PROFILE_HEADER
        self.assertEqual(header.parent.parent, self.out)
        native_tests.check_profile_header(header.read_text("ascii"))
        self.rejects("--icc needs --lcms-lib", "--icc", "consumers")
        self.assertEqual(self.parse("--icc", "exports").icc_include, [])
        for option in ("--lcms-lib", "--miniz-lib", "--icc-include"):
            self.rejects("need --icc", option, str(self.root), "layout")

    def test_stale_dll(self):
        self.out.mkdir()
        (self.out / "exreader_abi.dll").touch()
        self.rejects("another exreader_abi.dll", "consumers")


class Commands(unittest.TestCase):
    def setUp(self):
        self.icc = argparse.Namespace(
            icc=True, implib=Path("sdk.lib"), icc_runtime="/MT", icc_include=[Path("generated")],
            lcms_include=[Path("lcms")], miniz_include=[Path("miniz")],
            lcms_lib=Path("lcms.lib"), icc_miniz_lib=Path("miniz-mt.lib"))

    def command(self, name, icc):
        path = verify.TESTS / name
        with mock.patch.object(verify, "ICC", icc), mock.patch.object(verify, "run") as run:
            verify.compile_consumer(path)
        return [str(word) for word in run.call_args.args]

    def test_color_clients(self):
        self.assertEqual(verify.color_clients(["signatures", "layout", "exports", "static"]), set())
        self.assertEqual(verify.color_clients(["consumers"]), {"test_canvas_cmyk"})
        self.assertEqual(verify.color_clients(["consumers", "corpus"]),
                         native_tests.ICC_CLIENTS - {"test_pdf_inline"})

    def test_only_color_clients_change(self):
        for name in ["test_viewport.c", "test_pdf_crypto.c", "bounded_txt_scan/check.c",
                     "consumer.cpp"]:
            self.assertEqual(self.command(name, self.icc), self.command(name, None))

    def test_matches_native_runner(self):
        for client in verify.color_clients(["consumers", "corpus"]):
            plain, color = self.command(client + ".c", None), self.command(client + ".c", self.icc)
            self.assertIn("/MD", plain)
            self.assertFalse(any("EXR_ENABLE_ICC" in word for word in plain))
            self.assertIn("/MT", color)
            self.assertNotIn("/MD", color)
            native = native_tests.compile_command(client, {}, self.icc, Path("x.exe"))
            flags, libs = native_tests.icc_build(self.icc)
            for word in [*flags, *map(str, libs)]:
                self.assertIn(word, color)
                self.assertIn(word, map(str, native))
            link = color.index("/link")
            self.assertEqual(color[link + 2:], [str(lib) for lib in libs])


if __name__ == "__main__":
    unittest.main()
