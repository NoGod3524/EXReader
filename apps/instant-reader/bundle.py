#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Create a local portable Instant Reader zip using the verified SDK license files."""
import argparse
import subprocess
import tempfile
from pathlib import Path, PurePosixPath
from zipfile import ZIP_DEFLATED, ZipFile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", type=Path, default=Path("build/release"))
    parser.add_argument("--sdk", type=Path, help="SDK zip from the same build (defaults to the sdk-release output)")
    parser.add_argument("--output", type=Path, default=Path("build/InstantReader-portable.zip"))
    args = parser.parse_args()
    build = args.build.resolve()
    sdk = args.sdk
    if sdk is None:
        archives = list((build / "release-smoke").glob("*.zip"))
        if len(archives) != 1:
            parser.error("run the sdk-release CTest or pass its local SDK zip with --sdk")
        sdk = archives[0]

    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="instant-reader-", dir=args.output.parent.resolve()) as stage_dir:
        stage = Path(stage_dir)
        subprocess.run(["cmake", "--install", str(build), "--config", "Release", "--prefix", str(stage),
                        "--component", "instant-reader"], check=True)
        archive = stage / "InstantReader-portable.zip"
        files = ("InstantReader.exe", "Start-Instant-Reader.cmd", "LICENSE", "THIRD_PARTY_NOTICES.md")
        with ZipFile(sdk) as sdk_zip, ZipFile(archive, "w", compression=ZIP_DEFLATED) as bundle:
            for name in files:
                bundle.write(stage / "bin" / name, name)
            licenses = 0
            for entry in sdk_zip.infolist():
                relative = PurePosixPath(entry.filename).parts[1:]
                if (entry.is_dir() or "\\" in entry.filename or ".." in relative
                        or relative[:3] != ("share", "exreader", "licenses")):
                    continue
                bundle.writestr("/".join(relative), sdk_zip.read(entry))
                licenses += 1
            if not licenses:
                parser.error("the SDK zip contains no license files")
        archive.replace(args.output)
    print(args.output.resolve())


if __name__ == "__main__":
    main()
