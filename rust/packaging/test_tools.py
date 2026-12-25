# SPDX-License-Identifier: MIT
"""Checks for the native-test and packaging tools. No compiler or Cargo build needed."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import sys
import tempfile
import tomllib
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
RUST = HERE.parent
sys.path[:0] = [str(HERE), str(RUST / "crates/exreader-abi/tools")]

import icc_probe  # noqa: E402
import native_tests  # noqa: E402
import notices  # noqa: E402
import windows  # noqa: E402

LCMS_HEADER = """//-----------------
//
//  Little Color Management System
//  Copyright (c) 1998-2026 Marti Maria Saguer
//
// Permission is hereby granted, free of charge, to any person
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
//
//-----------------
//
// Version 2.20
//

#define LCMS_VERSION        2200
"""


class Probe(unittest.TestCase):
    def test_fixture_offsets(self):
        data = icc_probe.fixture()
        start = int(re.search(rb"startxref\n(\d+)", data)[1])
        self.assertTrue(data[start:].startswith(b"xref\n0 5\n"))
        for number, offset in enumerate(re.findall(rb"(\d{10}) 00000 n ", data), 1):
            self.assertTrue(data[int(offset):].startswith(b"%d 0 obj" % number))
        length = int(re.search(rb"/Length (\d+)", data)[1])
        body = re.search(rb"stream\n(.*)\nendstream", data, re.S)[1]
        self.assertEqual(len(body), length)

    def test_classification(self):
        for column, enabled in [(1, True), (2, False)]:
            pixels = [list(sample[column]) for sample in icc_probe.SAMPLES]
            self.assertIs(icc_probe.classify(pixels), enabled)
            pixels[0][2] -= icc_probe.TOLERANCE
            self.assertIs(icc_probe.classify(pixels), enabled)
            pixels[0][2] -= 1
            with self.assertRaises(ValueError):
                icc_probe.classify(pixels)
        with self.assertRaises(ValueError):
            icc_probe.classify([])

    def test_bitmap(self):
        width, height = len(icc_probe.SAMPLES) * icc_probe.SIDE, icc_probe.SIDE
        row = b"".join(bytes(sample[1][::-1]) * icc_probe.SIDE for sample in icc_probe.SAMPLES)
        row += bytes(-len(row) % 4)
        head = b"BM" + struct.pack("<IIIIiiHH", 0, 0, 54, 40, width, height, 1, 24) + bytes(24)
        self.assertEqual(icc_probe.read_bmp(head + row * height),
                         [list(sample[1]) for sample in icc_probe.SAMPLES])
        with self.assertRaises(ValueError):
            icc_probe.read_bmp(head.replace(struct.pack("<H", 24), struct.pack("<H", 32)))

    def test_mixed_renderers(self):
        on, off = ([list(sample[i]) for sample in icc_probe.SAMPLES] for i in (1, 2))
        for colors, expected in [({"canvas": on, "PDF": on, "CLI": on}, True),
                                 ({"canvas": off, "PDF": off}, False)]:
            with mock.patch.object(icc_probe, "measure", return_value=colors):
                self.assertIs(icc_probe.detect("x.dll"), expected)
        for colors in [{"canvas": on, "PDF": off}, {"canvas": on, "PDF": on, "CLI": off}]:
            with mock.patch.object(icc_probe, "measure", return_value=colors), \
                    self.assertRaisesRegex(ValueError, "Inconsistent"):
                icc_probe.detect("x.dll")

    def test_package_flag_must_match(self):
        for enabled in (True, False):
            with mock.patch.object(windows, "detect", return_value=enabled):
                self.assertIs(windows.check_icc(enabled, "dll", "cli", None), enabled)
                with self.assertRaises(ValueError):
                    windows.check_icc(not enabled, "dll", "cli", None)

    def test_package_options(self):
        parse = windows.options().parse_args
        for argv, icc, name in [([], True, "exreader-1.2.3-windows-x64"),
                                (["--icc"], True, "exreader-1.2.3-windows-x64"),
                                (["--no-icc"], False, "exreader-1.2.3-windows-x64-noicc")]:
            args = parse(argv)
            self.assertIs(args.icc, icc)
            self.assertEqual(windows.default_name("1.2.3", args.icc), name)
            for enabled in (True, False):
                with mock.patch.object(windows, "detect", return_value=enabled):
                    if enabled == icc:
                        self.assertIs(windows.check_icc(args.icc, "dll", "cli", None), icc)
                    else:
                        with self.assertRaisesRegex(ValueError, "Rebuild"):
                            windows.check_icc(args.icc, "dll", "cli", None)
        with mock.patch("sys.stderr"), self.assertRaises(SystemExit):
            parse(["--icc", "--no-icc"])


class Features(unittest.TestCase):
    """Native packages default to ICC. Engine crates and the browser build do not."""

    @staticmethod
    def manifest(name):
        return tomllib.loads((RUST / "crates" / name / "Cargo.toml").read_text("utf-8"))

    def test_native_defaults(self):
        for name in ("exreader", "exreader-abi", "exreader-cli"):
            self.assertIn("icc", self.manifest(name)["features"]["default"])
        cmake = (RUST.parent / "CMakeLists.txt").read_text("utf-8")
        self.assertRegex(cmake, r"option\(EXR_ENABLE_ICC [^)]* ON\)")

    def test_engine_opt_in(self):
        for name in ("exreader-core", "exreader-pdf", "exreader-reflow"):
            features = self.manifest(name)["features"]
            self.assertIn("icc", features)
            self.assertNotIn("icc", features.get("default", []))
        wasm = self.manifest("exreader-wasm")
        self.assertNotIn("icc", json.dumps([wasm["dependencies"], wasm.get("features", {})]))
        self.assertNotIn("exreader", wasm["dependencies"])

    def test_cli_opt_out(self):
        """The CLI keeps every facade service and lets its own default select ICC."""
        workspace = tomllib.loads((RUST / "Cargo.toml").read_text("utf-8"))["workspace"]
        self.assertIs(workspace["dependencies"]["exreader"]["default-features"], False)
        facade = self.manifest("exreader-cli")["dependencies"]["exreader"]
        services = set(self.manifest("exreader")["features"]["default"]) - {"icc"}
        self.assertEqual(set(facade["features"]), services)
        self.assertNotIn("default-features", facade)


class NativeClients(unittest.TestCase):
    def test_clients_match_cmake(self):
        text = (native_tests.ROOT / "CMakeLists.txt").read_text("utf-8")
        block = re.search(r"foreach\(color_test ([^)]+)\)", text)[1].split()
        sources = {re.search(rf"add_executable\({target} tests/(\w+)\.c", text)[1]
                   for target in block}
        matrix, _ = native_tests.select([])
        self.assertEqual(sources & matrix.keys(), native_tests.ICC_CLIENTS)
        self.assertEqual(sources - matrix.keys(), {"test_pdf_image"})
        self.assertIn(native_tests.PROFILE_SHA256, text)

    def test_profile_header(self):
        text = native_tests.profile_header()
        native_tests.check_profile_header(text)
        for old, new in [("227488u", "227489u"), ("{0x78", "{0x79"), ("0x78,0xda,", "0x78,")]:
            with self.assertRaises(ValueError):
                native_tests.check_profile_header(text.replace(old, new, 1))

    def test_runtime(self):
        self.assertEqual(native_tests.static_runtime(b" /DEFAULTLIB:LIBCMT\r\n" * 2), "/MT")
        self.assertEqual(native_tests.static_runtime(b' /DEFAULTLIB:"MSVCRT"\r\n'), "/MD")
        for text in [b"", b"/DEFAULTLIB:LIBCMTD", b"/DEFAULTLIB:LIBCMT\n/DEFAULTLIB:MSVCRT"]:
            with self.assertRaises(ValueError):
                native_tests.static_runtime(text)

    def test_commands(self):
        args = argparse.Namespace(
            icc=False, implib=Path("sdk.lib"), miniz_include=[Path("miniz")],
            miniz_lib=Path("miniz-md.lib"), icc_runtime="/MT", icc_include=[Path("generated")],
            lcms_include=[Path("lcms")], lcms_lib=Path("lcms.lib"),
            icc_miniz_lib=Path("miniz-mt.lib"))
        entry = {"headers": ["miniz.h"]}

        def command(name):
            words = native_tests.compile_command(name, entry, args, Path("x.exe"))
            return " ".join(map(str, words))

        plain, other = command("test_pdf_inline"), command("test_cbz")
        self.assertIn("/MD", plain)
        self.assertNotIn("EXR_ENABLE_ICC", plain)
        args.icc = True
        self.assertEqual(command("test_cbz"), other)
        color = command("test_pdf_inline")
        for word in ["/MT", "/DEXR_ENABLE_ICC=1", "lcms.lib", "miniz-mt.lib"]:
            self.assertIn(word, color)
        for word in ["/MD ", "miniz-md.lib"]:
            self.assertNotIn(word, color)
        self.assertIn("/DEXR_ENABLE_PDF_JPX=1", command("test_fixed_pdf"))

    def test_manifest_counts_and_selection(self):
        matrix, selected = native_tests.select([])
        self.assertEqual(len(matrix), 164)
        self.assertEqual(sum(map(len, selected.values())), 249)
        expected = {
            "test_pdf_ocg_sigs": {
                "native-pdf-signature-verify": ["PY", "ROOT/tests/test_pdf_signature_verify.py", "PROBE"],
            },
            "test_hyphen": {
                "native-hyphen-compound-oracle": ["PY", "ROOT/tools/check_hyphen_compound.py", "DLL"],
            },
            "test_hyphen_replacements": {
                "native-hyphen-replacement-oracle": ["PY", "ROOT/tools/check_hyphen_replacements.py", "DLL"],
                "native-hyphen-conditional-oracle": ["PY", "ROOT/tools/check_hyphen_conditional.py", "DLL"],
            },
        }
        for client, scenarios in expected.items():
            _, by_client = native_tests.select([client])
            self.assertEqual(set(by_client.keys()), {client})
            for scenario, argv in scenarios.items():
                self.assertEqual(by_client[client][scenario], argv)
                _, by_scenario = native_tests.select([scenario])
                self.assertEqual(by_scenario, {client: {scenario: argv}})
                _, dedup = native_tests.select([client, scenario])
                self.assertEqual(dedup, by_client)
        with self.assertRaisesRegex(ValueError, "Unknown --group"):
            native_tests.select(["native-does-not-exist"])
        with tempfile.TemporaryDirectory() as temp:
            for extra in (False, True):
                data = json.loads(native_tests.MATRIX.read_text("utf-8"))
                if extra:
                    data["test_abi"]["tests"]["native-extra-scenario"] = []
                else:
                    del data["test_pdf_ocg_sigs"]["tests"]["native-pdf-signature-verify"]
                bad = Path(temp) / f"manifest-{int(extra)}.json"
                bad.write_text(json.dumps(data), encoding="utf-8")
                with mock.patch.object(native_tests, "MATRIX", bad), \
                        self.assertRaisesRegex(ValueError, "Expected 249 distinct scenarios"):
                    native_tests.select([])

    def test_python_interop_scenarios_match_cmake_and_expand(self):
        cmake = (native_tests.ROOT / "CMakeLists.txt").read_text("utf-8")
        cases = [
            ("test_pdf_ocg_sigs", "native-pdf-signature-verify",
             "tests/test_pdf_signature_verify.py", True),
            ("test_hyphen", "native-hyphen-compound-oracle",
             "tools/check_hyphen_compound.py", False),
            ("test_hyphen_replacements", "native-hyphen-replacement-oracle",
             "tools/check_hyphen_replacements.py", False),
            ("test_hyphen_replacements", "native-hyphen-conditional-oracle",
             "tools/check_hyphen_conditional.py", False),
        ]
        matrix, _ = native_tests.select([])
        args = argparse.Namespace(fixtures=native_tests.TESTS / "fixtures", timeout=30)
        exe = Path("C:/work/bin/probe.exe")
        dll = Path("C:/work/bin/exreader_abi.dll")
        folder = Path("C:/work/out")
        log = folder / "run.log"
        for client, scenario, rel_script, uses_probe in cases:
            script = native_tests.ROOT / rel_script
            self.assertTrue(script.is_file(), rel_script)
            self.assertRegex(cmake, rf"add_test\(NAME {re.escape(scenario)}\b[^)]*{re.escape(rel_script)}")
            argv = matrix[client]["tests"][scenario]
            with mock.patch.object(native_tests, "command", return_value=0) as run:
                status, code = native_tests.run_scenario(client, argv, args, exe, dll, folder, log)
            self.assertEqual((status, code), ("passed", 0))
            expected_cmd = [sys.executable, "-B", str(script), str(exe if uses_probe else dll)]
            self.assertEqual(run.call_args.args[0], expected_cmd)


class Notices(unittest.TestCase):
    def collect(self, temp, icc, linked, header=LCMS_HEADER):
        """Run the collector on a synthetic registry containing only the wrappers."""
        registry = Path(temp, "registry")
        lock, packages, tree = "", [], "exreader-abi v1.0.0 (local)\n"
        for name in ("lcms2", "lcms2-sys") if linked else ():
            folder = registry / "src/index" / f"{name}-1.0.0"
            folder.mkdir(parents=True)
            (folder / "Cargo.toml").touch()
            # As published, lcms2-sys only has the license of its vendored C code.
            if name == "lcms2-sys":
                (folder / "vendor/include").mkdir(parents=True)
                (folder / "vendor/include/lcms2.h").write_text(header)
                (folder / "vendor/LICENSE").write_text("vendored license")
            else:
                (folder / "LICENSE").write_text(f"{name} wrapper license")
            archive = registry / "cache/index" / f"{name}-1.0.0.crate"
            archive.parent.mkdir(parents=True, exist_ok=True)
            archive.write_bytes(name.encode())
            digest = hashlib.sha256(name.encode()).hexdigest()
            lock += f'[[package]]\nname = "{name}"\nversion = "1.0.0"\nchecksum = "{digest}"\n'
            packages.append(dict(name=name, version="1.0.0", source="registry", license="MIT",
                                 license_file=None, manifest_path=str(folder / "Cargo.toml"),
                                 repository=None, authors=[f"{name} author"]))
            tree += f"{name} v1.0.0\n"
        packages.append(dict(name="exreader-abi", version="1.0.0", source=None))
        rust = Path(temp, "repo/rust")
        for file in ["../bindings/assets/NotoSans-OFL.txt", "../licenses/sqlite-public-domain.txt",
                     "../licenses/default-cmyk-profile.txt",
                     "crates/exreader-reflow/data/hyph-en-us.LICENSE.txt"]:
            path = rust / file
            rust.mkdir(parents=True, exist_ok=True)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(path.name)
        (rust / "../LICENSE").write_text(
            "Copyright (c) EXReader contributors\n\nPermission is hereby granted, free of charge\n")
        (rust / "Cargo.lock").write_text(lock or "package = []\n")
        out = Path(temp, "sdk")
        out.mkdir()
        calls = []

        def cargo(command, **_):
            calls.append(command)
            return json.dumps(dict(packages=packages)) if command[1] == "metadata" else tree

        with mock.patch.object(notices.subprocess, "check_output", cargo):
            notices.collect(rust, out, False, icc)
        return out, calls

    def test_icc_notices(self):
        with tempfile.TemporaryDirectory() as temp:
            out, calls = self.collect(temp, True, True)
            for command in calls:
                self.assertNotIn("--no-default-features", command)
            licenses = out / "licenses"
            self.assertTrue((licenses / "default-cmyk-profile.txt").is_file())
            notice = (licenses / "LittleCMS.txt").read_text()
            self.assertTrue(notice.startswith("Little Color Management System\nCopyright (c) 1998-2026"))
            self.assertTrue(notice.endswith("WITHOUT WARRANTY OF ANY KIND,\n"))
            self.assertEqual((licenses / "lcms2-1.0.0/LICENSE").read_text(), "lcms2 wrapper license")
            self.assertEqual((licenses / "lcms2-sys-1.0.0/vendor/LICENSE").read_text(), "vendored license")
            wrapper = (licenses / "lcms2-sys-1.0.0.txt").read_text("utf-8")
            for text in ["metadata: MIT", "metadata: lcms2-sys author", "Permission is hereby granted"]:
                self.assertIn(text, wrapper)
            for text in ["Copyright", "EXReader", "Marti Maria"]:
                self.assertNotIn(text, wrapper)
            self.assertFalse((licenses / "lcms2-1.0.0.txt").exists())
            self.assertEqual((out / "sources/lcms2-sys-1.0.0.crate").read_bytes(), b"lcms2-sys")
            plain, row = json.loads((out / "dependencies.json").read_text())
            self.assertEqual(plain["notices"], ["lcms2-1.0.0/LICENSE"])
            self.assertEqual(row["bundled"], dict(name="LittleCMS", version="2.20", license="MIT"))
            self.assertEqual(row["source"],
                             "https://static.crates.io/crates/lcms2-sys/lcms2-sys-1.0.0.crate")
            self.assertEqual(row["notices"], ["lcms2-sys-1.0.0/vendor/LICENSE", "lcms2-sys-1.0.0.txt",
                                              "LittleCMS.txt"])
            index = (out / "THIRD_PARTY_NOTICES.txt").read_text("utf-8")
            for file in row["notices"]:
                self.assertIn("licenses/" + file, index)
                self.assertTrue((licenses / file).is_file())
            self.assertIn("Windows default build", index)
            self.assertIn("statically links LittleCMS", index)

    def test_littlecms_version(self):
        for number, version in [(2200, "2.20"), (2190, "2.19"), (2131, "2.13.1"),
                                (2080, "2.8"), (3000, "3.0")]:
            self.assertEqual(notices.littlecms_version(number), version)

    def test_notices_without_icc(self):
        with tempfile.TemporaryDirectory() as temp:
            out, calls = self.collect(temp, False, False)
            for command in calls:
                self.assertIn("--no-default-features", command)
            index = (out / "THIRD_PARTY_NOTICES.txt").read_text("utf-8")
            self.assertIn("Windows build without ICC", index)
            self.assertNotIn("LittleCMS", index)
            self.assertFalse((out / "licenses/default-cmyk-profile.txt").exists())
            self.assertFalse((out / "sources").exists())

    def test_rejected_graphs(self):
        for icc, linked, header in [(True, False, ""), (False, True, LCMS_HEADER),
                                    (True, True, "#define LCMS_VERSION 2200\n"),
                                    (True, True, LCMS_HEADER.replace("#define", "//"))]:
            with tempfile.TemporaryDirectory() as temp, self.assertRaises(ValueError):
                self.collect(temp, icc, linked, header)


if __name__ == "__main__":
    unittest.main()
