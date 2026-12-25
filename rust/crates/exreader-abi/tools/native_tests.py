# SPDX-License-Identifier: MIT
"""Build and run selected upstream C clients against a Rust DLL on Windows x64."""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
RUST = HERE.parents[2]
ROOT = RUST.parent
TESTS = ROOT / "tests"
MATRIX = HERE / "native_scenarios.json"
DEFINES = {
    "test_library_source": ["EXR_SOURCE_SQLITE_FIXTURES=1", "EXR_SOURCE_FIXED_READER=1"],
    "test_media_epub": ["EXR_TEST_DOCUMENT_EXPORT"],
    "test_pdf_crypto": ["EXR_ENABLE_PDF_CRYPTO=1"],
    "test_fixed_pdf": ["EXR_ENABLE_PDF_JPX=1"],
    "test_library_component": ["EXR_TEST_PDF=1"],
}
DEPS = {"miniz.h": ("miniz", "MINIZ_STATIC_DEFINE"),
        "expat.h": ("expat", "XML_STATIC"), "sqlite3.h": ("sqlite", None)}


def select(groups):
    matrix = json.loads(MATRIX.read_text(encoding="utf-8"))
    if len(matrix) != 164:
        raise ValueError("Expected 164 C clients")
    names = set()
    selected = {}
    for name, entry in matrix.items():
        if not re.fullmatch(r"test_[a-z0-9_]+", name) or not entry["tests"]:
            raise ValueError(f"Invalid client {name}")
        if set(entry.get("headers", [])) - DEPS.keys():
            raise ValueError(f"Unknown dependency in {name}")
        for scenario, args in entry["tests"].items():
            if not re.fullmatch(r"native-[a-z0-9-]+", scenario) or scenario in names:
                raise ValueError(f"Invalid or duplicate scenario {scenario}")
            names.add(scenario)
            if not isinstance(args, list) or any(not isinstance(x, str) for x in args):
                raise ValueError(f"Invalid arguments for {scenario}")
            if not groups or name in groups or scenario in groups:
                selected.setdefault(name, {})[scenario] = args
    if len(names) != 245:
        raise ValueError("Expected 245 distinct scenarios")
    unknown = set(groups) - names - matrix.keys()
    if unknown:
        raise ValueError(f"Unknown --group: {', '.join(sorted(unknown))}")
    return matrix, selected


def parse():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--group", action="append", default=[], metavar="NAME",
                   help="Client stem or scenario name, repeatable. Default: all.")
    p.add_argument("--list", action="store_true", help="List selection without building")
    p.add_argument("--dll", type=Path, default=RUST / "target/debug/exreader_abi.dll")
    p.add_argument("--implib", type=Path, help="Matching MSVC import library")
    p.add_argument("--fixtures", type=Path, default=TESTS / "fixtures")
    p.add_argument("--out", type=Path, help="Fresh directory, default below rust/target")
    p.add_argument("--timeout", type=float, default=300, help="Seconds per command")
    for dep, _ in DEPS.values():
        p.add_argument(f"--{dep}-include", type=Path, action="append", default=[],
                       help="Header directory, repeat for generated headers")
        p.add_argument(f"--{dep}-lib", type=Path, help="Static dependency .lib")
    args = p.parse_args()
    try:
        matrix, selected = select(args.group)
    except (ValueError, KeyError, OSError) as error:
        p.error(str(error))
    if args.list:
        for name, tests in selected.items():
            print(name, *tests)
        print(f"{len(selected)} clients, {sum(map(len, selected.values()))} scenarios")
        p.exit()
    if os.name != "nt" or any(not shutil.which(tool)
                              for tool in ("cl.exe", "dumpbin.exe", "lib.exe")):
        p.error("Use an x64 MSVC developer shell")
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        p.error("Expected a positive, finite --timeout")
    args.dll = args.dll.resolve()
    args.fixtures = args.fixtures.resolve()
    if args.dll.name.lower() not in {"exreader_abi.dll", "exreader.dll"}:
        p.error("Use exreader_abi.dll or the packaged exreader.dll")
    if not args.implib:
        args.implib = (args.dll.with_suffix(".dll.lib") if args.dll.stem.lower() == "exreader_abi"
                       else args.dll.parent.parent / "lib/exreader.lib")
    args.implib = args.implib.resolve()
    if not args.dll.is_file() or not args.implib.is_file() or not args.fixtures.is_dir():
        p.error("Check --dll, --implib and --fixtures")
    # A static .lib can also satisfy SDK names but would bypass the DLL under test.
    members = subprocess.check_output(["lib.exe", "/nologo", "/list", args.implib],
                                      timeout=30).lower().splitlines()
    if set(members) != {args.dll.name.lower().encode()}:
        p.error("--implib must contain only import records for the selected DLL")
    info = subprocess.check_output(["dumpbin.exe", "/nologo", "/headers", args.dll],
                                   timeout=30)
    if not re.search(rb"\b8664\s+machine", info, re.I):
        p.error("Expected an x64 DLL")
    for header in {h for n in selected for h in matrix[n].get("headers", [])}:
        dep, _ = DEPS[header]
        inc = getattr(args, dep + "_include")
        lib = getattr(args, dep + "_lib")
        if not any((path / header).is_file() for path in inc) or not lib or not lib.is_file():
            p.error(f"{header} needs --{dep}-include and --{dep}-lib")
    if args.out:
        args.out = args.out.resolve()
        try:
            args.out.mkdir(parents=True)
        except OSError as error:
            p.error(str(error))
    else:
        (RUST / "target").mkdir(exist_ok=True)
        args.out = Path(tempfile.mkdtemp(prefix="native-", dir=RUST / "target"))
    return args, matrix, selected


def compile_command(name, entry, args, exe):
    flags = ["/nologo", "/utf-8", "/std:c11", "/MD", "/D_CRT_SECURE_NO_WARNINGS",
             f"/I{ROOT / 'include'}", f"/Fe:{exe}", f"/Fo{exe.with_suffix('.obj')}"]
    libs = [args.implib]
    if entry.get("private_headers"):
        flags.append(f"/I{ROOT / 'src'}")
    flags.extend("/D" + flag for flag in DEFINES.get(name, []))
    for header in entry.get("headers", []):
        dep, define = DEPS[header]
        if define:
            flags.append("/D" + define)
        flags.extend(f"/I{path.resolve()}" for path in getattr(args, dep + "_include"))
        libs.append(getattr(args, dep + "_lib").resolve())
    if name == "test_cjk_probe":
        libs.append("shell32.lib")
    return ["cl.exe", *flags, TESTS / (name + ".c"), "/link", *libs]


def command(cmd, cwd, log, timeout):
    env = os.environ.copy()
    for key in ("CL", "_CL_", "LINK", "_LINK_"):
        env.pop(key, None)
    temp = cwd / "temp"
    temp.mkdir(exist_ok=True)
    env.update(TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp),
               PYTHONDONTWRITEBYTECODE="1", PYTHONUTF8="1")
    with log.open("ab") as output:
        output.write(("$ " + subprocess.list2cmdline(cmd) + "\n").encode("utf-8"))
        output.flush()
        with subprocess.Popen(cmd, cwd=cwd, env=env, stdout=output,
                              stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL) as proc:
            try:
                return proc.wait(timeout)
            except (subprocess.TimeoutExpired, KeyboardInterrupt):
                # Python harnesses and cl.exe can own children.
                if proc.poll() is None:
                    try:
                        subprocess.run(["taskkill.exe", "/pid", str(proc.pid), "/T", "/F"],
                                       stdout=output, stderr=subprocess.STDOUT, timeout=10)
                    finally:
                        if proc.poll() is None:
                            proc.kill()
                raise


def run_scenario(name, argv, args, exe, dll, folder, log):
    fixtures = args.fixtures
    if name == "test_fuzz_driver":
        fixtures = folder
        for file in ("comic.cbz", "fuzz-cbz-truncated.bin"):
            shutil.copyfile(args.fixtures / file, fixtures / file)
    elif name == "test_convert":
        prepare = [sys.executable, "-B", ROOT / "tools/generate_conversion_corpus.py",
                   "--out", folder / "convert-corpus", "--fixtures", fixtures]
        code = command(prepare, folder, log, args.timeout)
        if code:
            return "prepare_failed", code

    paths = {"ROOT": ROOT, "FIX": fixtures, "OUT": folder, "PROBE": exe, "DLL": dll}

    def expand(token):
        key, _, rest = token.partition("/")
        return str(paths[key] / rest) if key in paths else token

    if argv[:1] == ["PY"]:
        cmd = [sys.executable, "-B", *map(expand, argv[1:])]
    else:
        cmd = [exe, *map(expand, argv)]
    code = command(cmd, folder, log, args.timeout)
    return ("passed" if code == 0 else "failed"), code


def record(args, folder, action):
    folder.mkdir()
    log = folder / "run.log"
    start = time.monotonic()
    code = None
    try:
        status, code = action(folder, log)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        status = "timeout" if isinstance(error, subprocess.TimeoutExpired) else "error"
        with log.open("a", encoding="utf-8") as output:
            print(error, file=output)
    return dict(status=status, code=code, seconds=round(time.monotonic() - start, 3),
                log=log.relative_to(args.out).as_posix())


def build(name, entry, args, exe, folder, log):
    code = command(compile_command(name, entry, args, exe), folder, log, args.timeout)
    if code:
        return "compile_failed", code
    # Some clients check header-only contracts or call LoadLibrary explicitly.
    info = subprocess.check_output(["dumpbin.exe", "/nologo", "/dependents", exe],
                                   timeout=args.timeout, stderr=subprocess.STDOUT)
    with log.open("ab") as output:
        output.write(info)
    imported = set(re.findall(rb"(?im)^\s*(exreader\S*\.dll)\s*$", info.lower()))
    if imported - {args.dll.name.lower().encode()}:
        raise ValueError("Client imports a different EXReader DLL")
    return "passed", 0


def write_report(args, report):
    tests = report["scenarios"]
    report["passed"] = sum(row["status"] == "passed" for row in tests.values())
    report["missing"] = [key for key, row in tests.items() if row["status"] == "not_run"]
    report["failed"] = [key for key, row in tests.items()
                        if row["status"] not in ("passed", "not_run")]
    temp = args.out / "report.json.tmp"
    temp.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    temp.replace(args.out / "report.json")


def main():
    args, matrix, selected = parse()
    print(f"Output: {args.out}", flush=True)
    binaries = args.out / "bin"
    binaries.mkdir()
    dll = binaries / args.dll.name
    shutil.copyfile(args.dll, dll)
    rows = {key: dict(client=name, status="not_run")
            for name, tests in selected.items() for key in tests}
    report = dict(dll=dll.name, dll_sha256=hashlib.sha256(dll.read_bytes()).hexdigest(),
                  manifest_sha256=hashlib.sha256(MATRIX.read_bytes()).hexdigest(),
                  expected=len(rows), builds={}, scenarios=rows)
    write_report(args, report)
    try:
        for name, cases in selected.items():
            exe = binaries / (name + ".exe")
            result = record(args, args.out / name, lambda folder, log:
                            build(name, matrix[name], args, exe, folder, log))
            report["builds"][name] = result
            for scenario, argv in cases.items():
                if result["status"] == "passed":
                    outcome = record(args, args.out / scenario, lambda folder, log:
                                     run_scenario(name, argv, args, exe, dll, folder, log))
                else:
                    outcome = {**result, "status": "build_blocked"}
                rows[scenario].update(outcome)
                print(f"{scenario} {outcome['status']} ({outcome['code']}) "
                      f"{outcome['log']}", flush=True)
            write_report(args, report)
    finally:
        write_report(args, report)
    print(f"{report['passed']}/{report['expected']} passed. "
          f"{len(report['failed'])} failed or blocked. {len(report['missing'])} missing. "
          f"SHA-256 {report['dll_sha256']}")
    return int(report["passed"] != report["expected"] or bool(report["missing"]))


if __name__ == "__main__":
    sys.exit(main())
