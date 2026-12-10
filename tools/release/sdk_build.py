# SPDX-License-Identifier: MIT
"""Shared build and staging steps for the SDK, Python wheel and npm tarball."""

import argparse
from contextlib import contextmanager
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
VERSION = (ROOT / "VERSION").read_text(encoding="ascii").strip()
ASSETS = ROOT / "bindings/assets"

sys.path.insert(0, str(ROOT / "tools/abi"))
from check_exports import inspect_bytes


def arguments(description):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--build-dir", type=Path, default=ROOT / "build/sdk-fast")
    parser.add_argument("--output-dir", type=Path, default=ROOT / "dist")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--cmake-arg", action="append", default=[], help="Pass a configure argument, e.g. --cmake-arg=-DFOO=ON")
    parser.add_argument("--reuse-build", action="store_true", help="Stage an existing sdk-fast Release build")
    return parser


def platform_name():
    machine = platform.machine().lower()
    if sys.platform == "win32" and machine in ("amd64", "x86_64"):
        return "win-x64"
    if sys.platform == "darwin" and machine == "arm64":
        return "macos-arm64"
    if sys.platform == "linux" and machine == "x86_64":
        return "linux-x64"
    raise RuntimeError(f"No SDK packaging target for {sys.platform}/{machine}")


def shared_library(stage, stem):
    if sys.platform == "win32":
        names, directory = (f"{stem}.dll", f"lib{stem}.dll"), "bin"
    else:
        suffix = "dylib" if sys.platform == "darwin" else "so"
        names, directory = (f"lib{stem}.{suffix}",), "lib"
    for name in names:
        candidate = stage / directory / name
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(f"Missing {stem} in {stage / directory}")


def shared_soname(stage):
    library = shared_library(stage, "exreader")
    header = (stage / "include/exr/version.h").read_text(encoding="ascii")
    abi = re.search(r"^#define EXR_ABI_VERSION (\d+)u", header, re.MULTILINE)[1]
    if sys.platform == "darwin":
        return f"libexreader.{abi}.dylib"
    if sys.platform == "linux":
        return f"libexreader.so.{abi}"
    return library.name


def copy_runtime_assets(stage, destination):
    notices = destination / "licenses"
    shutil.copytree(stage / "share/exreader/licenses", notices)
    shutil.copy2(stage / "THIRD_PARTY_NOTICES.md", notices)
    shutil.copy2(ASSETS / "NotoSans-OFL.txt", notices)
    shutil.copy2(ASSETS / "NotoSans-Regular.ttf", destination)


@contextmanager
def artifact_output(directory):
    directory.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".exreader-", dir=directory) as work:
        staging = Path(work)
        yield staging
        (artifact,) = staging.iterdir()
        artifact.replace(directory / artifact.name)


@contextmanager
def staged_sdk(args, *, bindings=False):
    args.build_dir = args.build_dir.resolve()
    args.output_dir = args.output_dir.resolve()
    target = platform_name()
    if not args.reuse_build:
        subprocess.run(["cmake", "--preset", "sdk-fast", "-B", str(args.build_dir), *args.cmake_arg],
                       check=True, cwd=ROOT)
        subprocess.run(["cmake", "--build", str(args.build_dir), "--config", "Release", "--parallel", str(args.jobs)],
                       check=True, cwd=ROOT)
    with tempfile.TemporaryDirectory(prefix="dx-", dir=args.build_dir) as work:
        stage = Path(work) / "sdk"
        install = ["cmake", "--install", str(args.build_dir), "--config", "Release", "--prefix", str(stage)]
        subprocess.run(install, check=True, cwd=ROOT)
        version_header = (stage / "include/exr/version.h").read_text(encoding="ascii")
        if f'#define EXR_SDK_VERSION "{VERSION}"' not in version_header.splitlines():
            raise RuntimeError("The installed SDK version differs from VERSION. Rebuild before packaging.")
        library = shared_library(stage, "exreader")
        architecture = {"win-x64": ("PE", "0x8664"), "linux-x64": ("ELF", "0x3e"),
                        "macos-arm64": ("Mach-O", "0x100000c")}[target]
        images = inspect_bytes(library.read_bytes())
        expected = set((args.build_dir / "public-symbols.txt").read_text(encoding="ascii").split())
        if (len(images) != 1 or (images[0]["format"], images[0]["machine"]) != architecture
                or set(images[0]["symbols"]) != expected or len(expected) < 497):
            raise RuntimeError(f"Expected the complete EXReader ABI on {target}: {library}")
        if bindings:
            subprocess.run([*install, "--component", "DXBindings"], check=True, cwd=ROOT)
        yield stage
