# SPDX-License-Identifier: MIT
"""Manually stage and test a Windows x64 SDK from a trusted local release build."""
import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile

from icc_probe import detect
from notices import collect

HERE = Path(__file__).resolve().parent
RUST = HERE.parent
ROOT = RUST.parent
sys.path.insert(0, str(ROOT / "tools"))
from exr_guard import tool_run

TARGET = Path(os.environ.get("CARGO_TARGET_DIR") or RUST / "target").resolve()


def run(*args, cwd=RUST):
    return subprocess.run(args, cwd=cwd, check=True, stdout=subprocess.PIPE,
                          text=True, errors="replace").stdout


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def exports(dll):
    info = run("dumpbin.exe", "/nologo", "/headers", dll)
    if not re.search(r"\b8664\s+machine", info, re.I):
        raise ValueError(f"Expected x64 PE file {dll.name}")
    table = run("dumpbin.exe", "/nologo", "/exports", dll)
    names = re.findall(r"^ +\d+ +[0-9A-F]+ +[0-9A-F]{8} +(\S+)", table, re.M)
    count = int(re.search(r"(\d+) number of functions", table).group(1))
    if count != len(set(names)):
        raise ValueError(f"Unexpected anonymous exports in {dll.name}")
    return set(names)


def check_paths(file):
    data = file.read_bytes().lower()
    # Check byte strings and UTF-16LE literals, including linker/PDB paths.
    for path in [str(ROOT), str(Path.home()), str(Path.home()).replace("\\", "/")]:
        for enc in ["utf-8", "utf-16-le"]:
            if path.encode(enc).lower() in data:
                raise ValueError(f"Local paths in {file.name}. Rebuild with --remap-path-prefix.")
    for needle in [b":\\users\\", b":/users/", b":\\documents and settings\\"]:
        if needle in data or needle.decode().encode("utf-16-le") in data:
            raise ValueError(f"Unmapped profile path in {file.name}")


def verify_clients(sdk, scratch):
    fixture = ROOT / "tests/fixtures"
    for source, program in [(sdk / "examples/client", "reader"),
                            (ROOT / "tests/sdk_cpp", "exreader-cpp-test")]:
        build = scratch / program
        location = (f"-DEXR_SDK={sdk.as_posix()}" if program == "exreader-cpp-test"
                    else f"-DEXReader_DIR={sdk.as_posix()}/lib/cmake/EXReader")
        subprocess.run(["cmake", "-S", source, "-B", build, "-G", "Ninja",
                        "-DCMAKE_BUILD_TYPE=Release", location], check=True)
        subprocess.run(["cmake", "--build", build], check=True)
        exe = build / (program + ".exe")
        imports = run("dumpbin.exe", "/nologo", "/imports", exe).lower()
        if "exreader_abi.dll" in imports or "exreader.dll" not in imports:
            raise ValueError("Client imports the wrong DLL")
        if sha(build / "exreader.dll") != sha(sdk / "bin/exreader.dll"):
            raise ValueError("Client DLL copy mismatch")
        print(run(exe, cwd=build).strip())
        if program == "exreader-cpp-test":
            print(run(exe, fixture / "fonts/primary.ttf", fixture / "table-fragments-12.epub",
                      cwd=build).strip())


def check_icc(requested, binary, cli, scratch):
    """Measured colors decide the capability. A flag cannot override them."""
    enabled = detect(binary, cli, scratch)
    if requested and not enabled:
        raise ValueError("The binaries paint without ICC. Rebuild the DLL and CLI with "
                         "default features, or pass --no-icc for a package without it.")
    if enabled and not requested:
        raise ValueError("--no-icc was given, but the binaries use ICC. "
                         "Rebuild the DLL and CLI with --no-default-features.")
    return enabled


def options():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=Path, default=TARGET / "release")
    parser.add_argument("--with-python", action="store_true", help="Include the wheel helper and font")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--icc", action="store_true", default=True,
                      help="Require a DLL and CLI with ICC conversion (default)")
    mode.add_argument("--no-icc", dest="icc", action="store_false",
                      help="Require a DLL and CLI built with --no-default-features")
    parser.add_argument("--name", help="Fresh package directory name")
    parser.add_argument("--keep-release", action="store_true",
                        help="Publish an official SDK to rust/dist even in a supervised run. "
                             "Otherwise supervised QA packages expire with the job.")
    return parser


def default_name(version, icc):
    return f"exreader-{version}-windows-x64" + ("" if icc else "-noicc")


def package_directory(run_dir, keep_release):
    if run_dir is not None and not keep_release:
        return run_dir / "qa" / "dist"
    return RUST / "dist"


def main():
    with ExitStack() as temps:
        package(temps)


def package(temps):
    parser = options()
    args = parser.parse_args()
    run_dir = tool_run()
    release = args.input.resolve(strict=True)
    version = tomllib.loads((RUST / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    name = args.name or default_name(version, args.icc)
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_-]*(?:\.[a-zA-Z0-9_-]+)*", name):
        parser.error("expected one portable output name")
    out = package_directory(run_dir, args.keep_release) / name
    archive = out.parent / (name + ".zip")
    if any(p.exists() for p in [out, archive, Path(str(archive) + ".sha256")]):
        parser.error("destination exists; choose a fresh --name")
    if os.name != "nt":
        parser.error("run in a Windows x64 MSVC developer shell")
    for tool in ["cmake", "ninja", "cl.exe", "lib.exe", "dumpbin.exe", "cargo"]:
        if not shutil.which(tool):
            parser.error(f"{tool} is missing from PATH")
    binary = release / "exreader_abi.dll"
    cli = release / "exreader.exe"
    helper = release / "exreader_outline.dll"
    for file in [binary, cli] + ([helper] if args.with_python else []):
        check_paths(file)
    if run(cli, "--version").strip() != f"exreader {version}":
        raise ValueError("CLI version mismatch")
    if args.with_python and exports(helper) != {"exreader_read_outline"}:
        raise ValueError("Python helper exports do not match")
    headers = ROOT / "include"
    text = "\n".join(p.read_text("utf-8") for p in sorted(headers.rglob("*.h")))
    declared = set(re.findall(r"EXR_API\s+[^;#{}]*?\b(exr_\w+)\s*\(", text))
    actual = exports(binary)
    if actual != declared or not declared:
        raise ValueError(f"Header/DLL mismatch: {actual ^ declared}")
    if f'#define EXR_SDK_VERSION "{version}"' not in text:
        raise ValueError("Header version mismatch")
    abi = int(re.search(r"#define EXR_ABI_VERSION (\d+)u", text).group(1))
    TARGET.mkdir(parents=True, exist_ok=True)
    scratch = Path(temps.enter_context(tempfile.TemporaryDirectory(prefix="sdk-test-", dir=TARGET)))
    icc = check_icc(args.icc, binary, cli, scratch)
    sdk = scratch / "SDK stage"
    cmake = sdk / "lib/cmake/EXReader"
    cmake.mkdir(parents=True)
    (sdk / "bin").mkdir()
    shutil.copyfile(binary, sdk / "bin/exreader.dll")
    shutil.copyfile(cli, sdk / "bin/exreader.exe")
    if args.with_python:
        shutil.copyfile(helper, sdk / "bin/exreader-outline.dll")
        shutil.copyfile(ROOT / "bindings/assets/NotoSans-Regular.ttf", sdk / "bin/NotoSans-Regular.ttf")
    shutil.copyfile(ROOT / "LICENSE", sdk / "LICENSE")
    shutil.copyfile(RUST / "docs/windows-sdk.md", sdk / "README.md")
    for file in sorted(headers.rglob("*")):
        if file.is_file() and file.suffix in {".h", ".modulemap"}:
            dest = sdk / "include" / file.relative_to(headers)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(file, dest)
    client = sdk / "examples/client"
    client.mkdir(parents=True)
    for name in ("CMakeLists.txt", "main.c"):
        shutil.copyfile(HERE / "client" / name, client / name)
    # A renamed Cargo .dll.lib still records exreader_abi.dll. Generate the
    # MSVC import records from named exports under the installed filename.
    def_file = scratch / "exreader.def"
    def_file.write_text("LIBRARY exreader.dll\nEXPORTS\n" + "\n".join(sorted(actual)) + "\n", "ascii")
    run("lib.exe", "/nologo", "/machine:x64", "/def:exreader.def", "/out:exreader.lib", cwd=scratch)
    shutil.copyfile(scratch / "exreader.lib", sdk / "lib/exreader.lib")
    config = (HERE / "EXReaderConfig.cmake").read_text("utf-8")
    (cmake / "EXReaderConfig.cmake").write_text(
        f'set(EXReader_VERSION "{version}")\nset(EXReader_ABI_VERSION {abi})\n'
        f'set(EXReader_ICC {"ON" if icc else "OFF"})\n' + config, "utf-8")
    run("cmake", f"-DOUTPUT={cmake.as_posix()}/EXReaderConfigVersion.cmake",
        f"-DSDK_VERSION={version}", "-P", HERE / "version.cmake")
    verify_clients(sdk, scratch)
    collect(RUST, sdk, args.with_python, icc)
    metadata = dict(sdk=version, abi=abi, implementation="Rust", target="x86_64-pc-windows-msvc",
                    exports=len(actual), runtime="bin/exreader.dll", import_library="lib/exreader.lib",
                    icc=icc, python_helper=args.with_python, cargo_lock_sha256=sha(RUST / "Cargo.lock"))
    (sdk / "sdk.json").write_text(json.dumps(metadata, indent=2) + "\n", "utf-8")
    files = sorted(f for f in sdk.rglob("*") if f.is_file())
    for file in files:
        check_paths(file)
    (sdk / "SHA256SUMS").write_text(
        "".join(f"{sha(f)}  {f.relative_to(sdk).as_posix()}\n" for f in files), "utf-8", newline="\n")
    shutil.copytree(sdk, out)
    with zipfile.ZipFile(archive, "x", compression=zipfile.ZIP_DEFLATED) as bundle:
        for file in sorted(f for f in out.rglob("*") if f.is_file()):
            bundle.write(file, file.relative_to(out.parent).as_posix())
    with Path(str(archive) + ".sha256").open("x", encoding="ascii", newline="\n") as digest:
        digest.write(f"{sha(archive)}  {archive.name}\n")
    print(f"{archive} verified: {len(actual)} exports, C and C++ clients passed.")


if __name__ == "__main__":
    main()
