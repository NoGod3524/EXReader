# SPDX-License-Identifier: MIT
"""Stage the native Node bridge and pack an offline-installable npm tarball."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "tools/release"))
from sdk_build import VERSION, arguments, artifact_output, copy_runtime_assets, platform_name, shared_library, shared_soname, staged_sdk


def main():
    parser = arguments(__doc__)
    parser.add_argument("--test", action="store_true", help="Run npm test against the staged native bridge")
    args = parser.parse_args()
    npm = "npm.cmd" if sys.platform == "win32" else "npm"
    with staged_sdk(args, bindings=True) as stage:
        package = stage.parent / "node"
        native = package / "native"
        shutil.copytree(HERE / "src", package / "src")
        for name in ("index.d.ts", "README.md"):
            shutil.copy2(HERE / name, package)
        shutil.copy2(stage / "LICENSE", package)
        manifest = json.loads((HERE / "package.json").read_text(encoding="utf-8"))
        if manifest["version"] != VERSION:
            raise ValueError("Update bindings/node/package.json to match VERSION")
        node_os = {"win-x64": "win32", "linux-x64": "linux", "macos-arm64": "darwin"}[platform_name()]
        manifest.update(os=[node_os], cpu=["arm64" if node_os == "darwin" else "x64"])
        (package / "package.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        native.mkdir()
        bridge = "exreader-node.exe" if node_os == "win32" else "exreader-node"
        shutil.copy2(stage / "bin" / bridge, native)
        shutil.copy2(shared_library(stage, "exreader"), native / shared_soname(stage))
        copy_runtime_assets(stage, native)
        if args.test:
            env = {**os.environ, "EXREADER_NODE_NATIVE_DIR": str(native)}
            subprocess.run([npm, "test"], check=True, cwd=HERE, env=env)
        with artifact_output(args.output_dir / platform_name()) as output:
            subprocess.run([npm, "pack", "--offline", "--ignore-scripts", "--pack-destination", str(output)],
                           check=True, cwd=package)


if __name__ == "__main__":
    main()
