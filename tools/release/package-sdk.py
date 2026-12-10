# SPDX-License-Identifier: MIT
"""Build and ZIP a relocatable Release SDK with a standalone C quickstart."""

import os
from pathlib import Path
import shutil
import stat
import zipfile

from sdk_build import ASSETS, ROOT, VERSION, arguments, artifact_output, platform_name, staged_sdk


def add_quickstart(stage):
    for name in ("bin", "cmake", "examples"):
        (stage / name).mkdir(exist_ok=True)
    for name in ("EXReaderConfig.cmake", "EXReaderConfigVersion.cmake"):
        (stage / "cmake" / name).write_text(
            f'include("${{CMAKE_CURRENT_LIST_DIR}}/../lib/cmake/EXReader/{name}")\n', encoding="ascii")
    for source in (ROOT / "examples/quickstart_3lines.c", ROOT / "examples/entry.h",
                   ROOT / "bindings/python/tests/bookmarks.pdf", ROOT / "tests/fixtures/layout.epub",
                   ASSETS / "NotoSans-Regular.ttf", ASSETS / "NotoSans-OFL.txt"):
        shutil.copy2(source, stage / "examples")
    shutil.copy2(Path(__file__).with_name("SDK_QUICKSTART.md"), stage / "README.md")
    (stage / "VERSION").write_text(VERSION + "\n", encoding="ascii")


def zip_sdk(stage, output):
    # The installed Unix link names share one real library file.
    with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(stage.rglob("*")):
            name = path.relative_to(stage).as_posix()
            if path.is_symlink():
                entry = zipfile.ZipInfo(name)
                entry.create_system = 3
                entry.external_attr = (stat.S_IFLNK | 0o777) << 16
                archive.writestr(entry, os.readlink(path))
            else:
                archive.write(path, name)


def main():
    args = arguments(__doc__).parse_args()
    with staged_sdk(args) as stage:
        add_quickstart(stage)
        archive = args.output_dir / f"exreader-sdk-{platform_name()}.zip"
        with artifact_output(args.output_dir) as output:
            zip_sdk(stage, output / archive.name)
    print(f"{archive} ({archive.stat().st_size:,} bytes)")


if __name__ == "__main__":
    main()
