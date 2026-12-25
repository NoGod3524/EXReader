# SPDX-License-Identifier: MIT
"""Build and run selected upstream C clients against a Rust DLL on Windows x64."""

import argparse
from contextlib import ExitStack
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
sys.path.insert(0, str(ROOT / "tools"))
from exr_guard import tool_run

TARGET = Path(os.environ.get("CARGO_TARGET_DIR") or RUST / "target").resolve()
TESTS = ROOT / "tests"
MATRIX = HERE / "native_scenarios.json"
PROFILE = ROOT / "src/profiles/default_cmyk.icc.zlib"
PROFILE_SHA256 = "8f37c1dc8cb6f112eb3909e1d630c37cb2262482b3b0ced8bc035b357e892642"
PROFILE_SIZE = 227488
PROFILE_HEADER = "default_cmyk_profile.h"
# Clients in this manifest that the root CMakeLists.txt builds with EXR_ENABLE_ICC=1.
ICC_CLIENTS = {
    "test_canvas_cmyk", "test_fixed_pdf", "test_native_inks", "test_pdf_color",
    "test_pdf_groupcs", "test_pdf_inline", "test_pdf_intent", "test_pdf_matte",
    "test_pdf_shading_mesh7",
}
ICC_DEFINES = ["EXR_ENABLE_ICC=1", "MINIZ_STATIC_DEFINE", "MINIZ_NO_ZLIB_COMPATIBLE_NAMES"]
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
    if ICC_CLIENTS - matrix.keys():
        raise ValueError("ICC client missing from the manifest")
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
    if len(names) != 249:
        raise ValueError("Expected 249 distinct scenarios")
    unknown = set(groups) - names - matrix.keys()
    if unknown:
        raise ValueError(f"Unknown --group: {', '.join(sorted(unknown))}")
    return matrix, selected


def profile_header():
    """The header CMake generates from the bundled public-domain CMYK profile."""
    data = PROFILE.read_bytes()
    if hashlib.sha256(data).hexdigest() != PROFILE_SHA256:
        raise ValueError("Default CMYK profile checksum mismatch")
    return ("/* Public-domain Argyll CMYK profile, zlib compressed. */\n"
            f"#define EXR_DEFAULT_CMYK_PROFILE_SIZE {PROFILE_SIZE}u\n"
            "static const unsigned char default_cmyk_data[] = {"
            + "".join(f"0x{byte:02x}," for byte in data) + "};\n")


def check_profile_header(text):
    size = re.search(r"#define\s+EXR_DEFAULT_CMYK_PROFILE_SIZE\s+(\d+)u", text)
    array = re.search(r"default_cmyk_data\[\]\s*=\s*\{([^}]*)\}", text)
    data = bytes(int(value, 16) for value in re.findall(r"0x([0-9a-fA-F]{2})\b", array[1])) \
        if array else b""
    if (not size or int(size[1]) != PROFILE_SIZE
            or hashlib.sha256(data).hexdigest() != PROFILE_SHA256):
        raise ValueError(f"{PROFILE_HEADER} does not contain the repository's CMYK profile")


def static_runtime(directives):
    """Map dumpbin /directives output of a static library to its cl.exe CRT option."""
    names = {name.upper() for name in
             re.findall(rb'/DEFAULTLIB:"?(LIBCMTD?|MSVCRTD?)(?:\.lib)?\b', directives, re.I)}
    options = {b"LIBCMT": "/MT", b"MSVCRT": "/MD"}
    if len(names) != 1 or not names <= options.keys():
        raise ValueError("expected a static release library using one MSVC runtime")
    return options[names.pop()]


def check_icc(args):
    """Validate the independent LittleCMS reference used by the nine color clients."""
    libs = [("lcms", args.lcms_lib), ("icc-miniz", args.icc_miniz_lib or args.miniz_lib)]
    for name, lib in libs:
        if not lib or not lib.is_file():
            raise ValueError(f"--icc needs --{name}-lib")
    for header, name, paths in [("lcms2.h", "lcms", args.lcms_include),
                                ("miniz.h", "miniz", args.miniz_include)]:
        if not any((path / header).is_file() for path in paths):
            raise ValueError(f"{header} needs --{name}-include")
    if args.icc_include:
        found = next((path / PROFILE_HEADER for path in args.icc_include
                      if (path / PROFILE_HEADER).is_file()), None)
        if not found:
            raise ValueError(f"{PROFILE_HEADER} is missing from --icc-include")
        check_profile_header(found.read_text(encoding="ascii"))
    runtimes = set()
    for name, lib in libs:
        info = subprocess.check_output(["dumpbin.exe", "/nologo", "/directives", lib], timeout=60)
        try:
            runtimes.add(static_runtime(info))
        except ValueError as error:
            raise ValueError(f"--{name}-lib: {error}") from None
    if len(runtimes) != 1:
        raise ValueError("LittleCMS and miniz use different MSVC runtimes. "
                         "Supply a matching --icc-miniz-lib")
    args.icc_miniz_lib = libs[1][1]
    args.icc_runtime = runtimes.pop()


def add_dependency_options(parser, dep):
    parser.add_argument(f"--{dep}-include", type=Path, action="append", default=[],
                        help="Header directory, repeat for generated headers")
    parser.add_argument(f"--{dep}-lib", type=Path, help="Static dependency .lib")


def add_icc_options(parser):
    """Options for the color reference. The caller also needs the miniz options."""
    parser.add_argument("--icc", action="store_true",
                        help="Test an ICC build. Compiles color clients with EXR_ENABLE_ICC=1.")
    parser.add_argument("--lcms-include", type=Path, action="append", default=[],
                        help="LittleCMS header directory for --icc")
    parser.add_argument("--lcms-lib", type=Path, help="Static LittleCMS .lib for --icc")
    parser.add_argument("--icc-include", type=Path, action="append", default=[],
                        help=f"Directory with {PROFILE_HEADER}. Default: generate it.")
    parser.add_argument("--icc-miniz-lib", type=Path,
                        help="miniz .lib using the LittleCMS runtime. Default: --miniz-lib")


def write_profile(args, folder):
    """Generate the profile header unless --icc-include supplied a checked copy."""
    if not args.icc_include:
        generated = folder / "generated"
        generated.mkdir(exist_ok=True)
        (generated / PROFILE_HEADER).write_text(profile_header(), encoding="ascii")
        args.icc_include = [generated]


def icc_build(args):
    """Compiler flags and libraries that a color client needs besides its runtime option."""
    includes = [*args.icc_include, *args.lcms_include, *args.miniz_include]
    flags = [*("/D" + flag for flag in ICC_DEFINES),
             *(f"/I{path.resolve()}" for path in includes)]
    return flags, [args.lcms_lib.resolve(), args.icc_miniz_lib.resolve()]


def check_binaries(dll, implib):
    """Require an x64 DLL and an import library that cannot bypass it."""
    # A static .lib can also satisfy SDK names but would bypass the DLL under test.
    members = subprocess.check_output(["lib.exe", "/nologo", "/list", implib],
                                      timeout=30).lower().splitlines()
    if set(members) != {dll.name.lower().encode()}:
        raise ValueError("The import library must contain only import records for the selected DLL")
    info = subprocess.check_output(["dumpbin.exe", "/nologo", "/headers", dll], timeout=30)
    if not re.search(rb"\b8664\s+machine", info, re.I):
        raise ValueError("Expected an x64 DLL")


def check_dll_icc(args, clients):
    """Compare measured colors with the requested mode before compiling clients."""
    if not args.icc and ICC_CLIENTS.isdisjoint(clients):
        return
    sys.path.insert(0, str(RUST / "packaging"))
    from icc_probe import detect
    TARGET.mkdir(parents=True, exist_ok=True)
    try:
        enabled = detect(args.dll, scratch=TARGET)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        if args.icc:
            raise ValueError(f"Cannot confirm ICC support: {error}") from None
        return  # Report the original clients' own diagnostics.
    if enabled and not args.icc:
        raise ValueError("This DLL converts colors with ICC. Use --icc for the color clients")
    if args.icc and not enabled:
        raise ValueError("This DLL paints DeviceCMYK without ICC. "
                         "Build it with the icc feature or omit --icc")


def parse(temps):
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--group", action="append", default=[], metavar="NAME",
                   help="Client stem or scenario name, repeatable. Default: all.")
    p.add_argument("--list", action="store_true", help="List selection without building")
    p.add_argument("--dll", type=Path, default=TARGET / "debug/exreader_abi.dll")
    p.add_argument("--implib", type=Path, help="Matching MSVC import library")
    p.add_argument("--fixtures", type=Path, default=TESTS / "fixtures")
    p.add_argument("--out", type=Path, help="Fresh directory. By default keep only a JSON report.")
    p.add_argument("--timeout", type=float, default=300, help="Seconds per command")
    for dep, _ in DEPS.values():
        add_dependency_options(p, dep)
    add_icc_options(p)
    args = p.parse_args()
    if not args.icc and (args.lcms_include or args.lcms_lib or args.icc_include
                         or args.icc_miniz_lib):
        p.error("LittleCMS options need --icc")
    try:
        matrix, selected = select(args.group)
    except (ValueError, KeyError, OSError) as error:
        p.error(str(error))
    if args.list:
        for name, tests in selected.items():
            print(name, *tests)
        print(f"{len(selected)} clients, {sum(map(len, selected.values()))} scenarios")
        p.exit()
    args.run_dir = tool_run(args.out)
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
    try:
        check_binaries(args.dll, args.implib)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        p.error(str(error))
    icc_clients = ICC_CLIENTS & selected.keys() if args.icc else set()
    for header in {h for n in selected if n not in icc_clients
                   for h in matrix[n].get("headers", [])}:
        dep, _ = DEPS[header]
        inc = getattr(args, dep + "_include")
        lib = getattr(args, dep + "_lib")
        if not any((path / header).is_file() for path in inc) or not lib or not lib.is_file():
            p.error(f"{header} needs --{dep}-include and --{dep}-lib")
    try:
        if icc_clients:
            check_icc(args)
        check_dll_icc(args, selected)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        p.error(str(error))
    args.temporary = args.out is None
    if args.out:
        args.out = args.out.resolve()
        try:
            args.out.mkdir(parents=True)
        except OSError as error:
            p.error(str(error))
    else:
        TARGET.mkdir(parents=True, exist_ok=True)
        args.out = Path(temps.enter_context(tempfile.TemporaryDirectory(prefix="native-", dir=TARGET)))
    if icc_clients:
        try:
            write_profile(args, args.out)
        except (OSError, ValueError) as error:
            p.error(str(error))
    return args, matrix, selected


def compile_command(name, entry, args, exe):
    icc = args.icc and name in ICC_CLIENTS
    flags = ["/nologo", "/utf-8", "/std:c11", args.icc_runtime if icc else "/MD",
             "/D_CRT_SECURE_NO_WARNINGS",
             f"/I{ROOT / 'include'}", f"/Fe:{exe}", f"/Fo{exe.with_suffix('.obj')}"]
    libs = [args.implib]
    if entry.get("private_headers"):
        flags.append(f"/I{ROOT / 'src'}")
    flags.extend("/D" + flag for flag in DEFINES.get(name, []))
    headers = entry.get("headers", [])
    if icc:
        # The reference replaces the client's ordinary miniz dependency.
        headers = [header for header in headers if header != "miniz.h"]
        reference = icc_build(args)
        flags.extend(reference[0])
        libs.extend(reference[1])
    for header in headers:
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
    with ExitStack() as temps:
        args, matrix, selected = parse(temps)
        try:
            return run_clients(args, matrix, selected)
        finally:
            report = args.out / "report.json"
            if (args.temporary or args.run_dir) and report.is_file():
                if args.run_dir:
                    saved = args.run_dir / "reports" / f"native-{time.time_ns()}.json"
                else:
                    saved = TARGET / "native-latest.json"
                with tempfile.NamedTemporaryFile(dir=saved.parent, delete=False) as tmp:
                    tmp.write(report.read_bytes())
                Path(tmp.name).replace(saved)
                print(f"Report: {saved}", flush=True)


def run_clients(args, matrix, selected):
    print(f"Output: {args.out}", flush=True)
    binaries = args.out / "bin"
    binaries.mkdir()
    dll = binaries / args.dll.name
    shutil.copyfile(args.dll, dll)
    rows = {key: dict(client=name, status="not_run")
            for name, tests in selected.items() for key in tests}
    report = dict(dll=dll.name, dll_sha256=hashlib.sha256(dll.read_bytes()).hexdigest(),
                  manifest_sha256=hashlib.sha256(MATRIX.read_bytes()).hexdigest(),
                  icc=args.icc, expected=len(rows), builds={}, scenarios=rows)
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
