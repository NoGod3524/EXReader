# SPDX-License-Identifier: MIT
"""Record the locked native dependency graph and redistribute upstream notices."""
import hashlib
import json
import re
import shutil
import subprocess
import tomllib
from pathlib import Path


def collect(rust, out, python):
    target = "x86_64-pc-windows-msvc"
    args = ["--offline", "--locked", "--manifest-path", str(rust / "Cargo.toml")]
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", *args, "--format-version", "1", "--filter-platform", target]))
    roots = ["-p", "exreader-abi", "-p", "exreader-cli"]
    if python:
        roots += ["-p", "exreader-outline"]
    tree = subprocess.check_output(["cargo", "tree", *args, *roots, "--target", target,
                                    "--prefix", "none", "--edges", "normal,build"], encoding="utf-8")
    needed = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    packages = {p["name"]: p for p in meta["packages"] if p["source"]}
    checksums = {(p["name"], p["version"]): p["checksum"] for p in
                 tomllib.loads((rust / "Cargo.lock").read_text("utf-8"))["package"] if "checksum" in p}
    dest = out / "licenses"
    dest.mkdir()
    for source in [rust.parent / "bindings/assets/NotoSans-OFL.txt",
                   rust.parent / "licenses/sqlite-public-domain.txt",
                   rust / "crates/exreader-reflow/data/hyph-en-us.LICENSE.txt"]:
        shutil.copyfile(source, dest / source.name)
    notices = [
        "EXReader • MIT • see LICENSE",
        "Embedded Noto Sans Regular, SQLite and US English hyphenation pattern notices are in licenses/.",
        "Below are locked Cargo dependencies for the Windows default build, including build tools.",
        "Source links identify the crates.io release archives. Unmodified MPL-2.0 sources are also in sources/.",
        "The Rust standard library is available at https://github.com/rust-lang/rust (MIT OR Apache-2.0).",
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
        if not files:
            # Some published crates omit the repository-level license file.
            if name == "alloc-stdlib":
                source = Path(packages["alloc-no-stdlib"]["manifest_path"]).parent / "LICENSE"
            elif license_id == "MPL-2.0":
                source = Path(packages["cssparser"]["manifest_path"]).parent / "LICENSE"
            elif name in {"harfrust", "unicode-casefold"}:
                text = (rust.parent / "LICENSE").read_text("utf-8")
                body = text[text.index("Permission is hereby granted"):]
                title = "HarfRust contributors" if name == "harfrust" else "Chris Wong and contributors"
                (dest / (package + ".txt")).write_text(f"{title} — MIT License\n\n{body}", "utf-8")
                source = None
            else:
                raise ValueError(f"Missing license text for {package}")
            if source:
                shutil.copyfile(source, dest / (package + ".txt"))
            files.append(package + ".txt")
        if license_id == "MPL-2.0":
            archive = folder.parents[2] / "cache" / folder.parent.name / (package + ".crate")
            if hashlib.sha256(archive.read_bytes()).hexdigest() != checksum:
                raise ValueError(f"Source checksum mismatch for {package}")
            (out / "sources").mkdir(exist_ok=True)
            shutil.copyfile(archive, out / "sources" / archive.name)
        notices += ["", f"{package}   {license_id}", url, p["repository"] or "",
                    ", ".join(p["authors"]), " ".join("licenses/" + f for f in files)]
        manifest.append(dict(name=name, version=version, license=license_id,
                             source=url, sha256=checksum, notices=files))
    if needed:
        raise ValueError(f"Unresolved dependency identities: {needed}")
    (out / "THIRD_PARTY_NOTICES.txt").write_text("\n".join(notices) + "\n", "utf-8")
    (out / "dependencies.json").write_text(json.dumps(manifest, indent=2) + "\n", "utf-8")
