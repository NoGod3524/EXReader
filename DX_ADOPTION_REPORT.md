# EXReader 30-second integration

The package layer ships the native reader as a Python wheel, an npm tarball,
and a C/C++ SDK ZIP. Python and Node consumers install their platform artifact
offline with their existing runtime. C consumers can compile against the
extracted headers and library with their existing compiler.

## Python

Use pip 22.3 or later to install the wheel into a fresh venv. [pip `--python` documentation](https://pip.pypa.io/en/stable/topics/python-option/)

```powershell
python -m venv --without-pip .venv
python -m pip --python .venv install --no-index --no-deps dist/exreader-3.42.0-py3-none-win_amd64.whl
```

Run this example with `.venv\Scripts\python.exe` on Windows.

```python
import exreader
with exreader.open("book.pdf") as doc:
    print(doc.page_count, doc[0].text(), len(doc[0].render().png()))
```

Use `doc.metadata`, `doc.toc` and `doc.search("keyword")` on PDF and EPUB.
PDF rendering accepts `dpi=150`. A rendered `Pixmap` exposes packed RGBA
bytes, dimensions, PNG bytes and `save(path)`. EPUB page numbers depend on the
viewport, which defaults to 720 × 1040 pixels. `doc.chapters[i].text()` reads
the whole chapter without paginating it. The binding loads one chapter layout
at a time and retains page counts as it discovers them. EPUB metadata exposes
the title. Bookmarks in PDF use a private companion compiled from the existing
PDF parser, so the main DLL keeps its 497 exports.

## Node.js and TypeScript

Install the Windows tarball from the repository with
`npm install --offline dist/win-x64/exreader-3.42.0.tgz`.
You can also extract the same tarball into a fresh consumer project in one pass.

```powershell
New-Item -ItemType Directory -Force node_modules/exreader | Out-Null
tar -xf 'C:\path\to\exreader-3.42.0.tgz' --strip-components=1 -C node_modules/exreader
```

```js
import { openDocument } from 'exreader';
const doc = await openDocument('book.pdf');
console.log(doc.pageCount, await doc.extractText(), (await doc.renderPagePng()).length);
```

`renderPagePng` returns a `Buffer`. The ESM package includes declarations for
its document methods and the standalone `renderPagePng`, `extractText` and
`search` functions. Each operation opens the document in a short-lived native
process. Keep the file available and unchanged while using the document object.

Both bindings return page-local UTF-8 byte offsets for literal,
case-sensitive, non-overlapping search results. The default result limit is
1,000. Both bundle Noto Sans Regular and accept an explicit fallback font, such
as a CJK font for an EPUB without embedded glyphs. [Bundled font and license](bindings/assets/README.md)

## C and C++

Extract `dist/exreader-sdk-win-x64.zip`. The complete quickstart opens a PDF,
prints its page count and frees the document with three API calls.

```c
exr_fixed_open(path, NULL, &doc, &error);
exr_fixed_pages(doc, &page_count);
exr_fixed_free(doc);
```

Run the sample in the extracted directory from an x64 Native Tools Command Prompt.

```bat
cl /nologo /std:c11 /Iinclude examples\quickstart_3lines.c lib\exreader.lib shell32.lib /Febin\quickstart.exe
bin\quickstart.exe examples\bookmarks.pdf
```

The ZIP includes headers, the native library, a CMake config, samples and
licenses. For CMake, point `CMAKE_PREFIX_PATH` at the extracted directory or
`EXReader_DIR` at its `cmake` directory, then link `EXReader::exreader`.
The bundled README gives equivalent Linux and macOS commands. [SDK quickstart](tools/release/SDK_QUICKSTART.md)

## Build and verify the packages

The legacy reading presets enable AVIF. Its libaom dependency uses Perl for
RTCD generation and an assembler for optional x86 SIMD. `sdk-fast` disables
AVIF decoding and keeps the full shared-library API, PDF crypto, JPX, ICC,
WebP and TIFF. It uses the platform's CMake generator and builds the Release
SDK and private binding helpers. It is a producer preset. Installing an
existing wheel or npm tarball requires neither CMake nor a C compiler.

Run these commands at the repository root with CMake 3.24 or later, the native
compiler, Python and Node available. Use the x64 developer prompt for the last
command on Windows.

```powershell
python -m pip install build 'setuptools>=77' pytest psutil twine
python tools/release/package-sdk.py
python bindings/python/build_wheel.py --reuse-build
python bindings/node/build_package.py --reuse-build --test
python -m pip install --no-index --no-deps (Get-ChildItem dist/exreader-*.whl).FullName
python -m pytest -q -s bindings/python/tests
python tools/release/verify-dx.py
```

The wheel builder can build the native SDK directly by omitting
`--reuse-build`. `verify-dx.py` starts fresh consumers and prints nanosecond
wall times and exact artifact sizes as JSON. It tests PDF and EPUB on each
integration path.

The WinLibs CMake on the test host needed an explicit trust bundle for
dependency downloads. The local Release build used `--build-dir build/s`
and the Windows trusted roots exported to `build/dx-roots.pem` as
`CMAKE_TLS_CAINFO`. Pass `--build-dir build/s --reuse-build` to each package
builder to regenerate the artifacts from that local build.

## Measured Windows integration time

The clock started with the package file on disk and the language runtime or
C compiler already installed. Each run used a fresh consumer directory,
with an empty npm cache for the npm route. Python and Node ran both sample
documents with the compiler and SDK build paths removed from `PATH`. Timings
are wall-clock seconds from `perf_counter_ns()`. The host was Windows 11 x64
build 26300, using MSVC 19.44.35229, CMake 4.4.2, Python 3.14.7, Node 24.19.0
and npm 11.17.0. Native regression builds ran during the captures.

| Path | Setup (s) | PDF run (s) | EPUB run (s) | Setup and first document (s) |
|---|---:|---:|---:|---:|
| Python, fresh venv with existing pip | 14.2519731 | 0.7975192 | 0.8200255 | **15.0494923** |
| Node, direct tarball extraction | 0.4710733 | 1.4529505 | 1.3593934 | **1.9240238** |
| Node, offline `npm install` | 38.9281169 | 1.5173112 | 1.7825477 | 40.4454281 |
| C, ZIP extraction and direct compile | 6.2859291 | 0.8259497 | — | **7.1118788** |
| C++, ZIP extraction and CMake build | 25.6022566 | — | 0.3932397 | **25.9954963** |

Python setup took 0.8902108 s to create the venv and 13.3617623 s to install
the wheel offline. The C SDK took 1.9938955 s to unzip and 4.2920336 s to
compile the quickstart. The C++ consumer used the extracted CMake config and
took 19.3194016 s to configure and 4.2889595 s to build. Its run rendered a
720 × 1040 PNG from the EPUB.

An earlier C quickstart capture took 2.5730922 s to compile and 0.3021681 s to
run, or 4.9630447 s including extraction. In that capture, a venv with pip
bootstrapped inside it took 34.0581732 s to create. Its install and first PDF
run took another 10.5607247 s. The same capture's offline npm path took
36.1068895 s through its first PDF run. Direct tarball extraction and the
existing pip each met the 30-second target on a fresh consumer. A clean full
native source build on the same host took 571.3368314 s to configure and
923.0673728 s to compile, including the existing test targets.

## Local artifacts and checks

The artifacts are in `dist/` in the Windows x64 worktree.

| Artifact | Bytes |
|---|---:|
| `exreader-3.42.0-py3-none-win_amd64.whl` | 4,673,676 |
| `win-x64/exreader-3.42.0.tgz` | 3,657,859 |
| `exreader-sdk-win-x64.zip` | 10,940,882 |
| `exreader.dll` | 6,088,192 |
| `exreader-outline.dll` | 2,035,712 |
| `exreader-node.exe` | 171,520 |
| `exreader.lib` | 115,962 |

- Installed-wheel pytest passed 11 tests on Python 3.14.7, including PDF
  bookmarks and metadata, EPUB pagination and chapter text, CJK, PNG pixel
  round-trips, corrupt files, Unicode paths and concurrent page access. The
  200-cycle test matched 1,000 native allocations and releases and measured
  zero OS handle growth. Private-memory deltas at the 50-cycle checkpoints
  were 598,016, 270,336, 942,080 and 172,032 bytes after warmup.
- `npm test` passed all four native tests on Windows Node 24.19.0. A fresh
  TypeScript consumer passed `tsc --strict --noEmit` and executed against the
  installed tarball. The final npm packaging command reproduced the same
  tarball byte for byte.
- The packaged PE DLL and the AVIF-enabled native DLL export identical sets
  of 497 symbols. The no-Perl SDK cache has AVIF disabled and no Perl
  executable entry. The only PE dependencies of the reader and bookmark DLLs
  are Windows system libraries. The Node bridge loads the bundled reader and
  Windows system libraries. All three archives carry the same reader DLL,
  with SHA-256 `4d98f782168aa0ca09b143968049120b0103b85e70f96e9163e72c56ece32ac9`.
- The full MinGW-w64 GCC 16.2.0 Release build passed all 595 existing CTest
  tests in 276.31 s, including the original SDK release smoke test. The
  `reading-core` and `reading-library` presets both configured and built.
- The tag workflow passed actionlint. The vcpkg manifest passed its JSON
  Schema check and the portfile exercised its CMake configuration and
  relocation logic. The Homebrew formula passed Ruby syntax checking. Both
  recipes' public source pin and all 12 dependency archive checksums were
  verified against the downloaded files.

Windows is the verified native distribution in this worktree. Linux and
macOS builds and package-manager installs are pending on their target hosts.

## Release preparation

- **GitHub Releases**. Review the source and choose the release tag. The
  tag workflow builds Windows x64, Linux x64 and macOS arm64 artifacts and
  tests the installed packages. It stages workflow artifacts for review.
  After native runs pass, attach the ZIPs, wheels, npm tarballs and SHA-256
  checksums to a release. [Tag workflow](.github/workflows/release-packages.yml)
- **PyPI**. Confirm the project name and run `twine check` on the final
  platform wheels. The Linux job uses `auditwheel` in the manylinux 2.28
  image. Verify the wheel set on TestPyPI before configuring Trusted
  Publishing for the final project. [PyPA manylinux](https://github.com/pypa/manylinux)
- **npm**. The offline tarballs share a package name and version across
  platforms. Choose one multi-platform package or publish platform packages
  with a common ESM entry point before the first registry release.
- **vcpkg and Homebrew**. The overlay and formula pin the public 3.42.0 source
  commit `3f8ebda6a073f5181c218307aefaffabbaa642b3`. Update the source ref and
  checksums to the accepted release, run the vcpkg triplet and Homebrew
  install tests, and submit the recipes. The pinned dependencies are staged
  by the package managers before CMake runs. [vcpkg maintainer guide](https://learn.microsoft.com/en-us/vcpkg/contributing/maintainer-guide) · [Homebrew formula cookbook](https://docs.brew.sh/Formula-Cookbook)
