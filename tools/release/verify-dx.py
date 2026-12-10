# SPDX-License-Identifier: MIT
"""Time and check installs from the wheel, npm tarball and SDK ZIP in fresh consumers."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
from time import perf_counter_ns
import zipfile

from sdk_build import ROOT, VERSION, platform_name


PYTHON = '''import exreader
with exreader.open("book.pdf") as doc:
    print(doc.page_count, doc[0].text(), len(doc[0].render().png()))
'''
NODE = '''import { openDocument } from 'exreader';
const doc = await openDocument(process.argv[2]);
console.log(doc.pageCount, await doc.extractText(), (await doc.renderPagePng()).length);
'''
CMAKE = '''cmake_minimum_required(VERSION 3.24)
project(EXReaderConsumer LANGUAGES CXX)
find_package(EXReader ${EXREADER_VERSION} EXACT CONFIG REQUIRED)
add_executable(consumer main.cpp)
target_link_libraries(consumer PRIVATE EXReader::exreader)
if(WIN32)
  add_custom_command(TARGET consumer POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy_if_different
    $<TARGET_FILE:EXReader::exreader> $<TARGET_FILE_DIR:consumer>)
endif()
'''
CPP = '''#include <exreader.h>
#include <cstdio>
#include <cstring>

int main(int argc, char **argv) {
  if (argc != 4) return 2;
  exr_publication *book = nullptr;
  exr_font *font = nullptr;
  exr_session *session = nullptr;
  const exr_document *chapter = nullptr;
  const exr_layout *layout = nullptr;
  exr_error error{};
  exr_bitmap image{};
  exr_status status = exr_publication_open(argv[1], &book, &error);
  if (!status) status = exr_font_open(argv[2], &font, &error);
  if (!status) status = exr_session_create(book, font, nullptr, 1, &session, &error);
  if (!status) status = exr_session_get(session, 0, &chapter, &layout, &error);
  const char *text = chapter ? exr_document_text(chapter, nullptr) : nullptr;
  if (!status && (!text || !std::strstr(text, "Native C layout"))) status = EXR_FORMAT;
  if (!status) status = exr_render_page_color(layout, font, 0, &image, &error);
  if (!status) status = exr_bitmap_write_png(&image, argv[3], &error);
  if (status) std::fprintf(stderr, "%s\\n", error.message);
  else std::printf("EXReader %s, EPUB %u x %u\\n", exr_version(), image.width, image.height);
  exr_bitmap_free(&image);
  exr_session_free(session);
  exr_font_free(font);
  exr_publication_free(book);
  return status ? 1 : 0;
}
'''


def measure(timings, name, action):
    before = perf_counter_ns()
    result = action()
    timings[name] = perf_counter_ns() - before
    return result


def command(timings, name, arguments, cwd, env=None):
    def run():
        result = subprocess.run(arguments, cwd=cwd, env=env, capture_output=True, text=True, encoding="utf-8", errors="replace")
        if result.returncode:
            raise RuntimeError(f"{name} failed ({result.returncode})\n{result.stdout}{result.stderr}")
        return result.stdout
    return measure(timings, name, run)


def consumer_env(work, *, node=None):
    env = os.environ.copy()
    for name in ("PYTHONPATH", "PYTHONHOME", "EXREADER_NODE_NATIVE_DIR", "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"):
        env.pop(name, None)
    if sys.platform == "win32":
        windows = Path(os.environ["SystemRoot"])
        path = [str(windows / "System32"), str(windows)]
    else:
        path = ["/usr/bin", "/bin"]
    if node:
        path.insert(0, str(Path(node).parent))
    env.update(PATH=os.pathsep.join(path), TEMP=str(work), TMP=str(work), TMPDIR=str(work),
               NPM_CONFIG_CACHE=str(work / "npm-cache"), NPM_CONFIG_UPDATE_NOTIFIER="false", PYTHONUTF8="1")
    return env


def python_consumer(work, wheel, timings):
    env = consumer_env(work)
    command(timings, "python_fresh_venv", [sys.executable, "-m", "venv", "--without-pip", "venv"], work, env)
    interpreter = work / "venv" / ("Scripts/python.exe" if sys.platform == "win32" else "bin/python")
    command(timings, "python_offline_install", [sys.executable, "-m", "pip", "--python", str(interpreter),
            "install", "--no-index", "--no-deps", "--no-cache-dir", "--disable-pip-version-check", str(wheel)],
            work, env)
    for extension, expected in (("pdf", "Hello DX keyword keyword"), ("epub", "Native C layout")):
        script = f"quickstart_{extension}.py"
        (work / script).write_text(PYTHON.replace("book.pdf", f"book.{extension}"), encoding="utf-8")
        result = command(timings, f"python_{extension}_run", [str(interpreter), script], work, env)
        if expected not in result or int(result.split()[-1]) < 100:
            raise RuntimeError(f"Unexpected Python {extension} output: {result}")


def node_consumer(work, package, timings):
    npm = shutil.which("npm.cmd" if sys.platform == "win32" else "npm")
    node = shutil.which("node")
    if not npm or not node:
        raise RuntimeError("Node and npm are required for consumer verification")
    env = consumer_env(work, node=node)
    (work / "package.json").write_text('{"name":"exreader-consumer","private":true,"type":"module"}\n', encoding="utf-8")
    (work / "quickstart.mjs").write_text(NODE, encoding="utf-8")
    command(timings, "node_offline_install", [npm, "install", "--offline", "--ignore-scripts", "--no-audit",
            "--no-fund", "--package-lock=false", str(package)], work, env)
    direct = work / "direct"
    destination = direct / "node_modules/exreader"
    destination.mkdir(parents=True)
    (direct / "quickstart.mjs").write_text(NODE, encoding="utf-8")
    command(timings, "node_tar_install", ["tar", "-xf", str(package), "--strip-components=1",
            "-C", str(destination)], direct, env)
    for method, directory in (("npm", work), ("tar", direct)):
        for extension, expected in (("pdf", "Hello DX keyword keyword"), ("epub", "Native C layout")):
            result = command(timings, f"node_{method}_{extension}_run",
                             [node, "quickstart.mjs", str(work / f"book.{extension}")], directory, env)
            if expected not in result or int(result.split()[-1]) < 100:
                raise RuntimeError(f"Unexpected Node {extension} output: {result}")


def c_consumers(work, sdk, timings):
    env = consumer_env(work)
    unpacked = work / "sdk"
    if sys.platform == "win32":
        with zipfile.ZipFile(sdk) as archive:
            measure(timings, "sdk_unzip", lambda: archive.extractall(unpacked))
        executable = unpacked / "bin/quickstart.exe"
        if (unpacked / "lib/exreader.lib").exists():
            compile_command = ["cl", "/nologo", "/std:c11", "/Iinclude", "examples/quickstart_3lines.c",
                               "lib/exreader.lib", "shell32.lib", f"/Fe{executable}"]
        else:
            compile_command = ["gcc", "-std=c11", "-Iinclude", "examples/quickstart_3lines.c", "-Llib",
                               "-lexreader", "-lshell32", "-o", str(executable)]
    else:
        command(timings, "sdk_unzip", ["unzip", "-q", str(sdk), "-d", str(unpacked)], work)
        executable = unpacked / "quickstart"
        loader = "@loader_path" if sys.platform == "darwin" else "$ORIGIN"
        compile_command = ["cc", "-std=c11", "-Iinclude", "examples/quickstart_3lines.c", "-Llib",
                           "-lexreader", f"-Wl,-rpath,{loader}/lib", "-o", str(executable)]
    command(timings, "c_compile", compile_command, unpacked)
    result = command(timings, "c_pdf_run", [str(executable), "examples/bookmarks.pdf"], unpacked, env)
    if result.strip() != "2 pages":
        raise RuntimeError(f"Unexpected C output: {result}")

    (work / "CMakeLists.txt").write_text(CMAKE, encoding="utf-8")
    (work / "main.cpp").write_text(CPP, encoding="utf-8")
    command(timings, "cpp_configure", ["cmake", "-S", ".", "-B", "build", "-DCMAKE_BUILD_TYPE=Release",
            f"-DEXREADER_VERSION={VERSION}",
            f"-DEXReader_DIR={unpacked / 'cmake'}"], work)
    command(timings, "cpp_build", ["cmake", "--build", "build", "--config", "Release", "--parallel", "2"], work)
    name = "consumer.exe" if sys.platform == "win32" else "consumer"
    executable = next((work / "build").rglob(name))
    result = command(timings, "cpp_epub_run", [str(executable), "book.epub", str(unpacked / "examples/NotoSans-Regular.ttf"),
            "cpp.png"], work, env)
    if "EPUB 720 x 1040" not in result or not (work / "cpp.png").read_bytes().startswith(b"\x89PNG\r\n\x1a\n"):
        raise RuntimeError(f"Unexpected C++ output: {result}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dist", type=Path, default=ROOT / "dist")
    parser.add_argument("--work-dir", type=Path, default=ROOT / "build/dx-consumers")
    args = parser.parse_args()
    dist, work_dir = args.dist.resolve(), args.work_dir.resolve()
    target = platform_name()
    wheels = sorted(dist.glob("exreader-*.whl"))
    if len(wheels) != 1:
        parser.error(f"Expected exactly one wheel in {dist}")
    wheel = wheels[0]
    package = dist / target / f"exreader-{VERSION}.tgz"
    sdk = dist / f"exreader-sdk-{target}.zip"
    work_dir.mkdir(parents=True, exist_ok=True)
    timings = {}
    # Windows may refuse to remove paths containing npm's long cache keys.
    with tempfile.TemporaryDirectory(prefix="consumer-", dir=work_dir, ignore_cleanup_errors=True) as temporary:
        work = Path(temporary)
        shutil.copyfile(ROOT / "bindings/python/tests/bookmarks.pdf", work / "book.pdf")
        shutil.copyfile(ROOT / "tests/fixtures/layout.epub", work / "book.epub")
        python_consumer(work, wheel, timings)
        node_consumer(work, package, timings)
        c_consumers(work, sdk, timings)
    with zipfile.ZipFile(wheel) as archive:
        native = {Path(item.filename).name: item.file_size for item in archive.infolist()
                  if Path(item.filename).suffix in (".dll", ".so", ".dylib")}
    with tarfile.open(package) as archive:
        native.update({Path(item.name).name: item.size for item in archive
                       if Path(item.name).name.startswith("exreader-node")})
    print(json.dumps({"platform": target, "wall_time_ns": timings,
                      "artifact_bytes": {path.name: path.stat().st_size for path in (wheel, package, sdk)},
                      "native_binary_bytes": native}, indent=2))


if __name__ == "__main__":
    main()
