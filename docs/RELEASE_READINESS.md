# SDK release review

Yinuo Xu · 2026-12-14 · local evaluation only

**Hold public distribution.** VERSION is still 3.42.0. The [existing GitHub
release](https://github.com/NoGod3524/EXReader/releases/tag/v3.42.0) includes a
Windows SDK ZIP, a Windows wheel and InstantReader. Those files predate this
review. Do not overwrite them. Identify local packages by SHA-256. The
[tag workflow](../.github/workflows/release-packages.yml) uploads build artifacts
for Windows x64, macOS arm64 and manylinux x64. It does not publish to registries.

## Channel audit

| Channel | Current route | Gate before publication |
|---|---|---|
| GitHub Releases | CMake package, C/C++ quickstart and Windows artifacts | Independent platform verification, signed inventory, new approved version |
| PyPI | `exreader`, Python 3.10+ with platform wheel | Verify supported Python versions and macOS/Linux wheels |
| npm native | `exreader`, Node 20+ ESM and TypeScript, OS-specific tgz | Three tarballs cannot share one name and version on npm. Keep local until platform package names or a dispatch package are approved |
| npm web | `exreader-wasm`, private tarball with Worker modules, TypeScript and notices | Test browser bundlers, hosted Worker URLs and MIME handling |
| Maven Central | JNI source | Confirm coordinates, Android ABI set, AAR and signing |
| Swift Package Manager | Swift bridge | Verify supported Apple slices and package on Apple hosts |
| pub.dev | Local integration work | Device, package metadata and platform loader validation |
| vcpkg / Homebrew | [Overlay](../packaging/vcpkg/ports/exreader/portfile.cmake) and [formula](../packaging/homebrew/exreader.rb) pin 3f8ebda6 | Repin after approval, rehash dependencies and test on target hosts |

Anonymous GET checks on 2026-12-14 returned HTTP 404 for
[PyPI](https://pypi.org/pypi/exreader/json), [npm native](https://registry.npmjs.org/exreader),
[npm web](https://registry.npmjs.org/exreader-wasm), [pub.dev](https://pub.dev/api/packages/exreader),
[Homebrew core](https://formulae.brew.sh/api/formula/exreader.json) and one
[possible Maven coordinate](https://repo.maven.apache.org/maven2/io/github/nogod3524/exreader/maven-metadata.xml).
Name availability, ownership and alternative coordinates remain NOT VERIFIED.

## Local consumer results

[Windows record](../tools/release_candidate/windows.json) · Windows x64, GCC
16.2.0, Python 3.14.7, Node 24.19.0. The prebuilt 15,540,061-byte ZIP passed
a standalone C PDF page count check and a CMake C++ EPUB render at 720 × 1040.
The wheel passed strict Twine metadata checks and 11 binding tests. The npm
package passed five tests including cancellation, document reuse, malformed
input and CJK paths. Independent offline consumers of both packages rendered
PDF and EPUB. Both npm and direct tar extraction paths worked.

| Local package | Compressed bytes | Measured stages through first PDF output |
|---|---:|---|
| Python | 9,869,455 | venv 0.38 s + install 3.54 s + text and PNG process 1.22 s |
| Node native | 5,564,160 | npm install 4.60 s + text and PNG process 0.73 s |
| Windows SDK | 15,540,061 | unzip 0.70 s + compile 1.98 s + page count process 0.45 s |

One observation per stage on a shared development machine under concurrent
test load. These sums exclude downloads and time between commands. The C
probe stops at page count. Fresh project tests still share the host OS.
The wrapper input was 2626f9179. The benchmark started at 48c7c4fc6 after
unrelated corpus commits. No SDK or wrapper changes intervened. The packaged
native DLL matched the Release build across all three formats. The binary
and header audit covered 532 declarations and 396 frozen names. Consumer
upgrades from historical binaries and every struct layout are NOT VERIFIED.

### Node bridge audit

Each call reopens the file in an asynchronous subprocess. Rendering also
writes and reads a temporary PNG. A request can now abort its child without
closing another request's document. The bridge owns native resources until
process exit. Returned buffers belong to the caller. No background service
or implicit cache was introduced.

[Comparison](../tools/release_candidate/node-cost.mjs) uses the same
newly built native executable for both JS wrappers, a warm-up pair (round
zero), then six alternating pairs on bookmarks.pdf. Times are wall-clock
medians in milliseconds. PNG and search digests matched in every round.

| Operation | c82d84150 JS | Candidate JS |
|---|---:|---:|
| Open | 44.14 | 47.85 |
| Two serial renders | 107.61 | 128.59 |
| Two concurrent renders | 70.39 | 77.59 |
| Three searches | 147.80 | 149.21 |

All four candidate medians were slower. Six trials on a loaded host cannot
isolate a cancellation cost. Concurrent renders reduced wall time with two
child processes. A persistent backend and native batch API need separate
memory, cancellation and stale-file tests on larger documents before
adoption. Long-running Node handle retention is NOT VERIFIED.

[Web record](../tools/release_candidate/web.json) · Windows x64, Node 24.19.0,
npm 11.17.0. A fresh offline npm install from a 1,324,284-byte tarball took
1,880.77 ms. A separate Node process loaded the engine, opened a two-page PDF,
rendered page zero at 300 × 200, checked text, hashed RGBA and exited in
183.60 ms. TypeScript 5.9.3 strict NodeNext resolution passed separately.
This measures a single local install and smoke run. Downloads, type-checking and
browser presentation are excluded. The tested module is the checked-in WASM
from main, byte-for-byte verified after installation. A new Emscripten build
and attribution of its compiler version are NOT VERIFIED.

The first smoke run without a fallback failed on unembedded fonts. Its
uncaught exception also produced a Windows Node/libuv assertion during
shutdown. The [quickstart](../tools/release_candidate/WEB.md) now passes the
same licensed Noto Sans font used by native bindings. Users supply that file.
Failure-path shutdown across Node versions remains NOT VERIFIED.

## Integration examples

Install by local path in a clean project, using the platform-matched filenames
from the output directory. Do not use bare registry names.

```sh
python -m pip install --no-index --no-deps ./exreader-3.42.0-py3-none-win_amd64.whl
npm install --offline ./win-x64/exreader-3.42.0.tgz ./web/exreader-wasm-3.42.0.tgz
```

```python
import exreader
with exreader.open("book.pdf") as doc:
    print(doc.page_count, doc.metadata, doc.toc, doc.search("keyword"))
    doc[0].render().save("page.png")
```

```js
import { openDocument } from 'exreader';
const doc = await openDocument('book.pdf');
console.log(doc.pageCount, await doc.extractText(), await doc.search('keyword'));
const png = await doc.renderPagePng(0, { signal: AbortSignal.timeout(5000) });
```

Python exposes EPUB chapter text. The Node native wrapper targets page
count, render, text and search. Metadata, links, outline and chapter access
are not uniform across bindings. The Web package supports PDF only.

## Local reproduction

Run from a clean checkout on Windows x64 with PowerShell 7.4+, MinGW GCC,
Ninja, CMake, Python 3.14 and Node 24. Use a short ASCII build path.
Use an ASCII source checkout for Ninja on Windows. For the measurements the
native input was a clean git archive of c82d84150. Bindings use the reviewed
branch. The full Release build enables AVIF, unlike the tag workflow's
`sdk-fast` preset.

```powershell
$out = 'C:/EXR/rc'
python -m venv "$out/venv"
$py = "$out/venv/Scripts/python.exe"
& $py -m pip install build==1.6.1 setuptools==84.2.1 psutil==7.2.2 pytest==9.2.0 twine==7.0.0
cmake -S . -B C:/EXR/native -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_BUILD_DX_BINDINGS=ON
cmake --build C:/EXR/native --parallel 4
pwsh -NoProfile -File ./tools/release_candidate/windows.ps1 -Build C:/EXR/native -Output $out -Python $py -NativeCommit c82d84150
npm install --prefix "$out/ts" --ignore-scripts typescript@5.9.3
node tools/release_candidate/web.mjs "$out/dist/web" "$out/ts/node_modules/typescript/bin/tsc"
& $py tools/generate_package_sbom.py --output-dir "$out/inventory" --timestamp 2026-12-14T05:39:00Z
```

## Review and upgrade policy

Use [VERSION](../VERSION) and [public declarations](API.md) for the SDK.
The version in [historical guidance](VERSIONING.md) and counts in the
[ABI snapshot](ABI.md) lag the current tree. The proposed release policy
reserves patch for compatible fixes, minor for compatible features and major
for breaking changes. Deprecate in documentation with a replacement and
migration example before removal. Preserve frozen symbols through the ABI
epoch and review layouts, calling conventions and behavior separately.
Record changes in [CHANGELOG](../CHANGELOG.md) only after version approval.

Draft release note for this work: Node supports per-call AbortSignal and
reports bridge errors with a code, an operation and a cause. A private Web
tarball supports offline Node evaluation. No C ABI change is proposed.

Retain MIT, [third-party notices](../THIRD_PARTY_NOTICES.md), enabled
dependency licenses and the font's OFL. The web tarball includes the
showcase's notices.zip with Emscripten runtime terms. The generated
CycloneDX and SPDX files describe the repository inventory. Reconcile
them against each final platform artifact and sign its checksum manifest
before distribution. Approval, signing and publication are BLOCKED.

Repository inventory hashes for the c82d84150 SDK input and timestamp above:

```text
8ff5f294bd3f240b596405b5059d4e78a4b1e0410f054fe355d9716febbc1130  sbom.cdx.json
f511b0565b2b4ef4a9605b440821bc1bef71a3560260c6f265abbd150736a174  sbom.spdx.json
```
