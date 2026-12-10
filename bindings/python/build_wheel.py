# SPDX-License-Identifier: MIT
"""Build a platform-specific, dependency-free Python wheel with the Release SDK."""

from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "tools/release"))
from sdk_build import VERSION, arguments, artifact_output, copy_runtime_assets, shared_library, staged_sdk


def main():
    args = arguments(__doc__).parse_args()
    with staged_sdk(args, bindings=True) as stage:
        source = stage.parent / "python"
        shutil.copytree(HERE / "exreader", source / "exreader", ignore=shutil.ignore_patterns("__pycache__"))
        for name in ("pyproject.toml", "setup.py", "README.md"):
            shutil.copy2(HERE / name, source)
        shutil.copy2(stage / "LICENSE", source)
        (source / "VERSION").write_text(VERSION + "\n", encoding="ascii")
        native = source / "exreader/_native"
        native.mkdir()
        for name in ("exreader", "exreader-outline"):
            shutil.copy2(shared_library(stage, name), native)
        copy_runtime_assets(stage, native)
        with artifact_output(args.output_dir) as output:
            subprocess.run([sys.executable, "-m", "build", "--wheel", "--no-isolation",
                            "--outdir", str(output), str(source)], check=True)


if __name__ == "__main__":
    main()
