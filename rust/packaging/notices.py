# SPDX-License-Identifier: MIT
"""Record the locked native dependency graph and redistribute upstream notices."""
import hashlib
import json
import re
import shutil
import subprocess
import tomllib
from pathlib import Path


def littlecms(folder):
    """License and version of the LittleCMS source vendored in lcms2-sys."""
    text = (folder / "vendor/include/lcms2.h").read_text("utf-8-sig", errors="replace")
    # The license sits between two dashed rules. The release number follows the second.
    block = re.match(r"//-{3,}[ \t]*\n((?://.*\n)*?)//-{3,}[ \t]*\n", text)
    notice = "\n".join(line[2:].strip() for line in block[1].splitlines()).strip() if block else ""
    version = re.search(r"^\s*#define\s+LCMS_VERSION\s+(\d+)\b", text, re.M)
    if not version or any(part not in notice for part in [
            "Marti Maria", "Permission is hereby granted", "WITHOUT WARRANTY OF ANY KIND"]):
        raise ValueError("Missing LittleCMS license in the lcms2-sys source")
    return notice + "\n", littlecms_version(int(version[1]))


def littlecms_version(number):
    """Decode LCMS_VERSION, which holds major * 1000 + minor * 10 + patch."""
    major, rest = divmod(number, 1000)
    minor, patch = divmod(rest, 10)
    return f"{major}.{minor}" + (f".{patch}" if patch else "")


def collect(rust, out, python, icc=True):
    target = "x86_64-pc-windows-msvc"
    args = ["--offline", "--locked", "--manifest-path", str(rust / "Cargo.toml")]
    # The same feature selection as the documented release builds.
    if not icc:
        args.append("--no-default-features")
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", *args, "--format-version", "1", "--filter-platform", target]))
    roots = ["-p", "exreader-abi", "-p", "exreader-cli"]
    if python:
        roots += ["-p", "exreader-outline"]
    tree = subprocess.check_output(["cargo", "tree", *args, *roots, "--target", target,
                                    "--prefix", "none", "--edges", "normal,build"], encoding="utf-8")
    needed = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    wrappers = {"lcms2", "lcms2-sys"}
    if wrappers & {name for name, _ in needed} != (wrappers if icc else set()):
        raise ValueError("The locked dependency graph does not match the ICC setting")
    packages = {p["name"]: p for p in meta["packages"] if p["source"]}
    checksums = {(p["name"], p["version"]): p["checksum"] for p in
                 tomllib.loads((rust / "Cargo.lock").read_text("utf-8"))["package"] if "checksum" in p}
    dest = out / "licenses"
    dest.mkdir()
    sources = [rust.parent / "bindings/assets/NotoSans-OFL.txt",
               rust.parent / "licenses/sqlite-public-domain.txt",
               rust / "crates/exreader-reflow/data/hyph-en-us.LICENSE.txt"]
    if icc:
        sources.append(rust.parent / "licenses/default-cmyk-profile.txt")
    for source in sources:
        shutil.copyfile(source, dest / source.name)
    notices = [
        "EXReader • MIT • see LICENSE",
        "Embedded Noto Sans Regular, SQLite and US English hyphenation pattern notices are in licenses/.",
        "Below are locked Cargo dependencies for the Windows default build, including build tools.",
        "Source links identify the crates.io release archives. Unmodified MPL-2.0 sources are also in sources/.",
        "The Rust standard library is available at https://github.com/rust-lang/rust (MIT OR Apache-2.0).",
    ]
    if not icc:
        notices[2] = notices[2].replace("default build", "build without ICC")
    else:
        notices += [
            "ICC conversion statically links LittleCMS from the lcms2-sys crate. That archive is also in sources/.",
            "The embedded default CMYK profile is public domain. See licenses/default-cmyk-profile.txt.",
        ]
    manifest = []
    for p in sorted(meta["packages"], key=lambda x: (x["name"], x["version"])):
        name, version = p["name"], p["version"]
        key = (name, "v" + version)
        if key not in needed:
            continue
        needed.remove(key)
        if not p["source"]:
            continue
        folder = Path(p["manifest_path"]).parent
        package = name + "-" + version
        license_id = p["license"] or p["license_file"]
        checksum = checksums[name, version]
        url = f"https://static.crates.io/crates/{name}/{package}.crate"
        files = []
        for path in sorted(folder.rglob("*")):
            if not path.is_file() or not re.match(
                    r"^(licen[sc]e|copying|copyright|notice|unlicense|attribution)(?:$|[-_.])", path.name, re.I):
                continue
            relative = Path(package) / path.relative_to(folder)
            (dest / relative).parent.mkdir(exist_ok=True, parents=True)
            shutil.copyfile(path, dest / relative)
            files.append(relative.as_posix())
        if not any(Path(file).parent == Path(package) for file in files):
            # Some published crates omit the repository-level license file.
            # A nested license covers only the files bundled beside it.
            if name == "alloc-stdlib":
                source = Path(packages["alloc-no-stdlib"]["manifest_path"]).parent / "LICENSE"
            elif license_id == "MPL-2.0":
                source = Path(packages["cssparser"]["manifest_path"]).parent / "LICENSE"
            elif name in {"harfrust", "unicode-casefold"} or (
                    name in wrappers and license_id == "MIT" and p["authors"]):
                text = (rust.parent / "LICENSE").read_text("utf-8")
                body = text[text.index("Permission is hereby granted"):]
                title = {"harfrust": "HarfRust contributors — MIT License",
                         "unicode-casefold": "Chris Wong and contributors — MIT License"}.get(name)
                if not title:
                    title = "\n".join([
                        f"{name} {version} Rust wrapper",
                        "License in the crate metadata: MIT",
                        "Authors in the crate metadata: " + ", ".join(p["authors"]),
                        "The published crate has no license file for the wrapper.",
                        "The standard MIT License text follows. Bundled code has its own notices."])
                (dest / (package + ".txt")).write_text(f"{title}\n\n{body}", "utf-8")
                source = None
            else:
                raise ValueError(f"Missing license text for {package}")
            if source:
                shutil.copyfile(source, dest / (package + ".txt"))
            files.append(package + ".txt")
        bundled = {}
        if name == "lcms2-sys":
            notice, release = littlecms(folder)
            (dest / "LittleCMS.txt").write_text(notice, "utf-8")
            files.append("LittleCMS.txt")
            bundled = dict(bundled=dict(name="LittleCMS", version=release, license="MIT"))
        if license_id == "MPL-2.0" or name == "lcms2-sys":
            archive = folder.parents[2] / "cache" / folder.parent.name / (package + ".crate")
            if hashlib.sha256(archive.read_bytes()).hexdigest() != checksum:
                raise ValueError(f"Source checksum mismatch for {package}")
            (out / "sources").mkdir(exist_ok=True)
            shutil.copyfile(archive, out / "sources" / archive.name)
        notices += ["", f"{package}   {license_id}", url, p["repository"] or "",
                    ", ".join(p["authors"]), " ".join("licenses/" + f for f in files)]
        manifest.append(dict(name=name, version=version, license=license_id,
                             source=url, sha256=checksum, notices=files, **bundled))
    if needed:
        raise ValueError(f"Unresolved dependency identities: {needed}")
    (out / "THIRD_PARTY_NOTICES.txt").write_text("\n".join(notices) + "\n", "utf-8")
    (out / "dependencies.json").write_text(json.dumps(manifest, indent=2) + "\n", "utf-8")
