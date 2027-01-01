# EXReader bindings and native packages

Run the examples from the repository root. For the full API, see the [integration guide](../docs/INTEGRATION.md).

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
the title. PDF bookmarks use a companion library built from the PDF parser.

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
as a CJK font for an EPUB without embedded glyphs. [Bundled font and license](assets/README.md)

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
The bundled README gives equivalent Linux and macOS commands. [SDK quickstart](../tools/release/SDK_QUICKSTART.md)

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
