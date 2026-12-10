# EXReader performance and memory audit

Yinuo Xu · 10 December 2026 · SDK 3.42.0 · Windows x64 · local branch `codex/audit-perf-20261210`

The final SDK reduced median latency 5.55× for ASCII boundary analysis, 2.19× for mixed-script analysis, 4.23× for loading a media-dense EPUB chapter, and 62.25× for a batch of narrow selections on an ordered fixed page. Borrowing a 16 MiB PDF content stream saved 15.79 MiB of peak process memory and reduced median render time from 14.91 to 5.24 ms. All 595 final Release tests passed, and every pixel in the 120-page PDF comparison matched. The broader workloads and their tail latencies are reported below.

## Changes and decisions

| Commit | Change | Evidence and trade-off |
|---|---|---|
| `e93e34fbb8ef09edafb5bf30bd8bc34dea35d448` | Recorded the baseline, ranked ten opportunities, and added an SDK benchmark for text analysis, EPUB chapter loading and fixed-page selection. | The benchmark measures calls through the public ABI, retains per-sample times and verifies output. |
| `111996e623154c89e1f1934dc1367a1d335fa337` | Generated ASCII grapheme/line property tables and per-block search bounds for six Unicode tables. | The tables add 3,340 bytes of read-only payload per complete set. ASCII takes direct lookups. Other BMP characters search the ranges that can overlap their 256-codepoint block. Supplementary characters use the original ranges. There are no new runtime allocations. |
| `a3ad15af398ec3b5229113ae78cf38bd85c68fd4` | Borrowed single PDF content streams for the duration of painting or text extraction. | A direct stream or singleton array eliminates one full allocation and copy per request. The 64 MiB check runs before the borrow. Multi-stream arrays concatenate exactly, including tokens split between members. Callers release only the owned buffer. Failed operations release the reader, and public bitmaps and text snapshots keep their own storage. |
| `76e2fd4c489b1952b050f8ca4a853aeb82184a21` | Used the EPUB media directory's existing element order for projection and export. | Lookup falls from O(M) to O(log M) per visited node for M media items, with zero additional index storage. Export checks a text node against its parent's recorded placeholder. Hidden entries, genuine fallback text and elements beyond the directory cap have dedicated tests. |
| `43c50f9f2780987faf9c5149c963a679b5d13e6d` | Recorded whether fixed-text region starts **and** ends are monotone during existing validation. | Ordered selection costs O(log N + K) for K candidates, including empty regions inside the window. Arbitrary provider order keeps the linear path. Both paths preserve provider order, duplicates, UTF-8 boundaries and cancellation. |
| `2819ee3c1a67a3e00b293ab7be1770d1bbc45d02` | Restored the original snapshot footprint. | The first selection implementation increased the x64 header from 40 to 48 bytes and rejected a formerly valid 128 MiB snapshot. Computing the retained byte count from existing dimensions frees space for the flag. The new limit test creates one million regions, accepts exactly 134,217,728 retained bytes and rejects the next byte. |
| `2467d40c2960bd115e2958387ec9fcefe79d6202` | Added the balanced benchmark replay driver. | One command regenerates the large-content fixture and runs the same SDK, PDF and paging benchmarks against two binaries in A–B–B–A order. |

The production baseline is `3f8ebda6a073f5181c218307aefaffabbaa642b3`. The final evidence commit contains this report, the updated backlog and the sample data. Its exact ID is available from `git log -1 --format=%H -- FINAL_REPORT.md`.

### Alternatives examined before implementation

The following are single trial medians in milliseconds, measured by relinking baseline objects with the variant under test. Run-to-run drift was large enough to change the ordering of nearby results. The balanced results below provide the before/after comparison.

| Unicode design | ASCII analysis | Mixed-script analysis |
|---|---:|---:|
| Baseline range search, repeat | 46.62 | 22.58 |
| Reject a scalar below the first range | 42.01 | 31.67 |
| Bound each BMP search to a block | 33.50 | 18.68 |
| Direct ASCII tables | 12.47 | 26.78 |
| ASCII tables plus BMP bounds | 11.34 | 14.09 |

The range guard still walks the large line-breaking table for common ASCII. The combined design reduced both measured workloads and permitted an exhaustive comparison against the pinned tables. A larger direct table for the full codespace would add storage for many unused entries.

For EPUB, filtering by tag alone measured 20.70 ms on the media fixture. It still has quadratic work when many elements are media and leaves reverse export lookup linear. The binary search uses the order the parser already maintains. A direct per-node directory would add up to 2 MiB per document at the 262,144-node cap with 64-bit entries.

For fixed text, a bounded **linear** prefix walk measured 1.64 ms per selection batch, compared with 9.74 ms on the repeated baseline. The binary prefix search removes that walk. A separately sorted interval index for arbitrary provider order would add construction, retained storage and output-order restoration.

For PDF, the alternatives were exact concatenation on every call, a retained concatenation cache, and an operation-scoped borrow. A retained cache duplicates decoded data across requests and needs eviction accounting. The borrow reuses the parser's existing ownership boundary. Multi-member input keeps exact concatenation because a stream boundary can fall inside an operand.

## Repository architecture and bottlenecks

The baseline contains 5,899 tracked files, including 195 under `src`, 21 under `include`, 3,775 under `tests`, 354 tools, 282 example files, 187 application files and 95 integration files under `extras`. The default SDK compiles 134 engine objects across 12 layers. The compiled-symbol and include checks found zero inverse dependencies among 1,702 symbol references and 1,323 source/header edges. [Layer inventory](tools/layers.json) · [Build graph](cmake/modules.cmake)

| Area | What limits throughput, memory or correctness |
|---|---|
| Build, ABI and consumers | CMake 3.24+, C11, Ninja, pinned third-party archives and per-layer static libraries feed the aggregate compatibility DLL. The seven core layers are base, graphics, text, doc, formats, layout and render. PDF, PDF editing, audio, library and text indexing add five. The installed SDK verifies its source snapshot and exported symbols. Bindings and platform hosts consume this ABI. |
| Reflow input and document model | Input flows from a bounded source through format detection, archive/member and XML parsing, then into immutable nodes, resources, chapters and projected UTF-8 offsets. EPUB publication loading can open one part at a time. ZIP directory validation, Expat entity handling and size checks bound work on malformed inputs. The common in-memory limits are 128 MiB of input, 64 MiB of text and 262,144 nodes. Media projection was paying for every media item at many unrelated nodes. |
| Text, layout and pagination | Grapheme and line break decisions feed shaping, bidi runs, inline layout, line breaking, floats, tables, and eager or incremental pagination. The Unicode lookups recur for individual scalars. Bidi scratch requests three index arrays and three byte arrays, totaling 27 bytes per scalar on x64 where the general bidi path is needed. Pager checkpoints and counted chapter/page caches retain bounded state across turns. |
| Fixed documents and PDF | The fixed API dispatches to page-tree discovery, lazy object/stream resolution, content operators, text snapshots and a drawing sink. The parser limits both decoded bytes and decode work. Operation-end cleanup releases transient streams, with a separate retention budget for eligible resources. The baseline concatenated even a single resolved stream. Fixed-page selection scanned immutable geometry twice per query. |
| Raster, images and allocation | Reflow pictures use four-tap premultiplied sampling and source-over. PDF affine images also have specialized sampling and SSE2 paths. Mask/group layers use bounded scratch. The PDF image cache defaults to 128 entries and 64 MiB, and the raster scratch pool retains at most 16 idle buffers totaling 64 MiB. The stb wrapper tracks up to 128 MiB of thread-local allocation and moves decoded bytes to remove its private prefix. Fixed bitmaps check dimensions and byte budgets before allocating. |
| Caches, concurrency and errors | Page/chapter caches combine count and byte limits. Shared image stores use reference counting. Fixed-document callbacks guard re-entry and require serialized use of a handle. Independent documents can render concurrently. The library uses SQLite transactions and connection mutexes for source access, the FTS5 index tracks active queries, and audio output uses platform queues with atomic completion state where needed. Changed paths preserve cleared outputs on failure and use existing cancellation and release conventions. |
| Applications, bindings and tests | The reader modules handle navigation, sessions, search, import/export, thumbnails, revision and sync state. Examples include Windows, GTK, Android and Apple hosts. Extras cover platform import, credentials, OCR, OPDS and WebDAV. The repository has native CTest, fixture/conformance suites, deterministic fuzz drivers, installed-SDK consumers, and separate paging, PDF, typography, search and memory benchmarks. Runtime measurements below exercise the native reader paths on Windows. |

## Measurements

The host ran Windows 11 Home build 26300 on an Intel Core Ultra 7 256V with eight logical processors and 16,693,911,552 bytes of OS-visible RAM. The Release toolchain was WinLibs GCC 16.2.0 x86_64 UCRT POSIX SEH, Ninja 1.13.2, CMake 4.4.2 and Python 3.14.7. Release used `-O3 -DNDEBUG` with the repository's per-file `-O2` settings for style and PDF writing. The default PDF, JPX, image codecs, ICC, PDF crypto, LCP, MP3, library, FTS5, Office formats and export were enabled. AAC, JNI, AVIF SIMD and LTO were off. All audit outputs stayed in this checkout.

### Initial baseline and per-change verification

Before editing production code, the clean baseline configured in 271.23 s, built 1,186 Ninja actions in 293.42 s, and passed all 594 tests in 296.60 s. The DLL and paging executable were then copied into `build/frozen`. Every implementation increment rebuilt the default Release configuration before its test suite and workload capture.

| Operation | Initial baseline p50 / p95 ms | Repeat of frozen baseline p50 / p95 ms | Increment p50 / p95 ms | Relevant CTest |
|---|---:|---:|---:|---:|
| ASCII boundaries | 201.55 / 243.44 | 46.62 / 73.57 | 21.53 / 28.39 | 212/212 |
| Mixed-script boundaries | 91.02 / 137.57 | 22.58 / 24.73 | 22.65 / 25.30 | same 212 |
| PDF single content stream | 59.02 / 111.22 | 9.89 / 12.67 | 18.10 / 25.07 | 100/100 |
| EPUB chapter with 4,096 media items | 191.02 / 230.97 | 42.40 / 81.64 | 23.16 / 35.28 | 58/58 |
| 128 selections in 32,768 regions | 66.98 / 90.95 | 9.74 / 19.95 | 0.338 / 0.387 | 90/90 |
| Same batch after the snapshot capacity correction | 66.98 / 90.95 | 30.41 / 54.92 | 0.343 / 0.519 | 90/90 |

The initial timing followed the full baseline build and test run. The repeat used identical binaries. A further baseline capture adjacent to the selection increment measured 30.41 / 54.92 ms. These differences motivated an interleaved final comparison. The controlled PDF's initial, repeated-baseline and increment process peaks were 57.71, 57.78 and 41.58 MiB. Its content is 16,777,232 bytes, so borrowing removes a 16,777,233-byte allocation including the terminator.

### Balanced comparison

The final run used the frozen baseline (A) and the clean final Release build (B), in A1, B1, B2, A2 order, pinned to logical CPU 2. All timed programs ran serially. CPU frequency, OS activity and disk cache were uncontrolled. The p50 is the median of the pooled samples for each build and p95 is nearest-rank. Memory is the median of per-process peak working sets, including any Python host, fixture storage and allocator high-water effects. These measurements describe this machine and corpus. [Per-round samples, output hashes and process peaks](docs/validation/audit-perf-20261210.json)

| Workload | Samples per build | Baseline p50 / p95 ms | Final p50 / p95 ms | Baseline / final peak MiB |
|---|---:|---:|---:|---:|
| ASCII boundaries, ~1 MiB | 42 | 65.77 / 73.81 | 11.86 / 13.64 | 27.07 / 27.04 |
| Mixed-script boundaries, ~1 MiB | 42 | 31.77 / 34.02 | 14.49 / 16.13 | 27.14 / 27.10 |
| EPUB load, 4,096 media / 16,384 paragraphs | 42 | 52.82 / 56.46 | 12.48 / 13.66 | 32.74 / 32.72 |
| 128 selections, 32,768 regions | 42 | 12.46 / 15.89 | 0.200 / 0.225 | 29.56 / 29.66 |
| 16 MiB single-stream PDF, 128 px | 42 | 14.91 / 22.24 | 5.24 / 11.51 | 57.52 / 41.73 |
| 120-page mixed PDF, 600 px | 1,200 | 1.51 / 12.93 | 1.56 / 13.22 | 76.86 / 76.73 |
| Flat PDF repaint, scale 2 | 72 | 8.85 / 11.48 | 7.55 / 8.95 | 26.94 / 26.97 |
| Grouped PDF repaint, scale 2 | 72 | 6.26 / 8.73 | 6.17 / 15.22 | 25.03 / 25.11 |
| EPUB turns, 16 KiB chapter | 80 | 1.22 / 1.88 | 1.14 / 1.43 | 9.41 / 9.34 |
| EPUB turns, 256 KiB chapter | 80 | 1.52 / 1.86 | 1.28 / 1.75 | 9.89 / 9.82 |
| EPUB turns, 16 chapters × 32 KiB | 80 | 1.36 / 1.60 | 1.26 / 1.72 | 9.64 / 9.57 |

The text benchmark hashes the complete boundary array. The EPUB benchmark verifies the media count and hashes projected text. The selection batch makes 128 calls through the public API, with eight returned regions per call. It validates each count and first byte offset, and hashes the named fields of the last result outside the timer. The frozen and final binaries yielded identical results on every measured round. The controlled PDF and the mixed deck compared 16,384 and 32,859,000 active pixels respectively, with zero differing pixels and zero maximum channel error.

Median time to the first visible EPUB page fell from 4.73 to 3.92 ms on the short chapter, from 9.69 to 8.31 ms on the long chapter and from 4.83 to 4.58 ms on the many-chapter book. The many-chapter page-turn p95 rose from 1.60 to 1.72 ms. The other two EPUB page-turn p95 values fell.

The mixed PDF deck's first comparison was 3.0% slower at p50. Grouped repaint p95 rose from 8.73 to 15.22 ms, with a 29.72 ms per-process tail in one candidate process. A longer B1, A1, A2, B2 repeat used nine deck rounds per capture and eight fresh group processes with 40 repaints each. At 2,160 deck samples per build, p50 / p95 were 1.593 / 12.87 ms for baseline and 1.458 / 11.80 ms for final. At 640 group repaints per build, they were 4.990 / 5.958 and 5.076 / 6.459 ms respectively. Deck timing changed direction across experiments. Grouped-paint p95 remained higher in the full-build comparison.

To isolate the PDF change, a final control DLL restored copying by removing the direct-stream early return in `exr_pdf_content`. It reused all other final objects, build flags and link order. Interleaving eight fresh processes per version with 80 group repaints per process gave p50 / p95 of 4.983 / 5.685 ms for copying and 4.956 / 5.766 ms for borrowing. All output hashes matched. The isolated p95 difference was 0.081 ms. The large-stream memory saving justifies the borrow, while grouped-paint tail latency warrants monitoring on a fixed-frequency runner.

## Regression and stress verification

| Verification | Pass | Fail | Skipped | Result |
|---|---:|---:|---:|---|
| Unmodified Release, full CTest | 594 | 0 | 0 | 296.60 s |
| Unicode / PDF / EPUB / selection / snapshot capacity increments | 212 / 100 / 58 / 90 / 90 | 0 | 0 | Full matching suites, including the new regressions |
| Final clean Release, full CTest | 595 | 0 | 0 | 129.40 s. Configuration took 103.80 s with cached dependency sources. All 1,186 Ninja actions took 165.29 s with zero compiler warnings. |
| MSVC AddressSanitizer | 12 | 0 | 0 | 7.56 s. Text, selection, media, PDF pages, operators, images, raster and public fixed-page rendering. |
| Installed C and C++ consumer suite | 7 | 0 | 0 | 10.97 s. Bounded TXT scans, views, library boundaries, shaping, layout and line breaking. |
| Windows reference host | 1 | 0 | 0 | The application and test driver compiled against the staged SDK. The hidden-window editor outline test passed in 0.31 s. |
| PDF stream-cache consumer | 352 checks per run | 0 | 0 | Passed on the frozen DLL, the final installed SDK and the AddressSanitizer build. |
| Additional seeded parser / font / layout / render fuzz runs | 4 drivers | 0 | 0 | 2,000 / 600 / 300 / 300 iterations. Respectively 147 / 138 / 51 / 3 mutations reached the selected pipeline's successful end. Other mutations exercised input rejection. |
| Exported ABI and layering | 497 exports | 0 differences | 0 | Identical exported names. Zero inverse symbol or include dependencies. |

The final DLL grew from 9,328,640 to 9,334,784 bytes on disk. The staged manifest ties its SHA-256 to the last production commit, `2819ee3c1a67a3e00b293ab7be1770d1bbc45d02`. The installer rejected the earlier incremental tree's obsolete provenance snapshot, and a fresh configure, build and install generated the matching manifest. Build times include differences in dependency caching and host load.

The exhaustive text check walks each original property range and compares all six lookup tables across 1,114,112 codepoints, then exercises the public boundary algorithm against 766 grapheme and 19,338 line-break conformance cases. The generator reproduced the 119,733-byte Unicode 17.0.0 header byte for byte.

PDF tests cover direct and singleton streams, split operands, empty content, invalid content types, page-tree limits and ownership on failure. The new public-API test verifies page colors on random reads in a 10,000-page document, rejection of a 10,001-page tree, and 256 complete renders on four independently opened handles. A separate consumer draws and extracts from 24 pages with large compressed content, performs 96 random operations, checks retained results and cancellation, and verifies the 64 MiB limit. Baseline and final deck captures also compare every active RGBA pixel.

The EPUB tests check projected text and source XHTML independently, including visible labels, hidden media, original fallback text, ordinary paragraphs and all 4,096 directory entries. Fixed-text selection compares 512 queries with a full-scan oracle across monotone, partially ordered and shuffled input, including duplicates, gaps, overlaps and empty ranges. The million-region test additionally exercises the actual allocation budget.

The per-increment commands used `cmake --build build/r --parallel 7` followed by `ctest --test-dir build/r -j 4 --output-on-failure -R '<expression>'`. Each row above reports one suite invocation. Counts overlap between increments.

| Increment | CTest expression |
|---|---|
| Unicode | `text\|bidi\|grapheme\|line\|layout\|shap\|indic\|font\|hyphen\|table\|vertical\|pager\|chapter\|benchmark\|fuzz\|cache\|normalize\|case\|rtl\|position` |
| PDF | `pdf\|fixed\|raster\|canvas\|blend\|image\|cache\|fuzz\|layer\|mesh\|group\|mask` |
| EPUB | `epub\|media\|publication\|export\|convert\|chapter\|document\|fuzz\|toc\|nav\|xml` |
| Selection and its capacity correction | `fixed\|pdf\|select\|anchor\|search\|position\|fuzz` |

## Reproduction

Start at the repository root in PowerShell. The original baseline was built at the baseline revision, before the implementation commits. To replay both binaries on the same checkout, extract that revision under the ignored build directory and use the current tree for the candidate.

```powershell
New-Item -ItemType Directory -Force build/base-src,build/tmp,build/audit-logs | Out-Null
$env:TEMP = (Resolve-Path build/tmp).Path
$env:TMP = $env:TEMP
$env:TMPDIR = $env:TEMP
git archive -o build/base.tar 3f8ebda6a073f5181c218307aefaffabbaa642b3
cmake -E chdir build/base-src cmake -E tar xf ../base.tar
python -c "import pathlib,ssl; p=pathlib.Path('build/audit-logs/roots.pem'); p.write_text(''.join(map(ssl.DER_cert_to_PEM_cert,ssl.create_default_context().get_ca_certs(binary_form=True))),encoding='ascii')"
$env:CMAKE_TLS_CAINFO = (Resolve-Path build/audit-logs/roots.pem).Path
$flags = @('-G','Ninja','-DCMAKE_BUILD_TYPE=Release','-DCMAKE_C_COMPILER=gcc','-DCMAKE_CXX_COMPILER=g++','-DEXR_BUILD_FUZZ=ON',"-DCMAKE_TLS_CAINFO=$env:CMAKE_TLS_CAINFO")
cmake -S build/base-src -B build/base @flags
cmake --build build/base --parallel 7
ctest --test-dir build/base -j 4 --output-on-failure
cmake -S . -B build/verified @flags
cmake --build build/verified --parallel 7
ctest --test-dir build/verified -j 4 --output-on-failure
python tools/benchmark_reading_audit.py --baseline build/base/libexreader.dll build/base/exreader-benchmark.exe --candidate build/verified/libexreader.dll build/verified/exreader-benchmark.exe --output build/replay --cpu 2
python tools/benchmark_pdf_rect.py compare --before build/replay/A1/deck --after build/replay/B1/deck --output build/replay/deck-diff
python tools/benchmark_pdf_rect.py compare --before build/replay/A1/stream --after build/replay/B1/stream --output build/replay/stream-diff
python tools/check_layers.py build/verified
python tools/generate_unicode.py --download --check
```

The audit's clean candidate configuration reused the fourteen pinned source directories already downloaded into `build/r/_deps` by appending one `-DFETCHCONTENT_SOURCE_DIR_<NAME>=<absolute path>` for each `*-src` directory. Both configurations used independent object directories. In the original balanced command the baseline arguments pointed to `build/frozen` and `--output` was `build/audit-logs/paired`.

The replay driver runs these public-entry benchmarks for each binary. The options below also reproduce a single capture. Here `$dll`, `$pager` and `$out` identify that build's library, paging executable and output directory. The replay driver generates the 16 MiB PDF as `content.pdf` in its output root.

```powershell
foreach ($case in 'ascii','mixed','media','selection') {
  python tools/benchmark_reading_paths.py $dll $case --runs 21
}
python tools/benchmark_pdf_blend.py $dll tests/fixtures/pdf-blend "$out/blend" --case flat --case groups --scale 2 --runs 3 --repaints 12
python tools/benchmark_pdf_rect.py capture --library $dll --input build/replay/content.pdf --expect-pages 1 --widths 128 --runs 21 --output "$out/stream"
python tools/run_benchmarks.py $pager tests/fixtures/fonts/primary.ttf "$out/reflow" --paging --runs 5 --short-bytes 16384 --long-bytes 262144 --parts 16 --part-bytes 32768 --max-pages 8
python tools/benchmark_pdf_rect.py capture --library $dll --input tests/fixtures/pdf-large/real-mixed-120.pdf --expect-pages 120 --widths 600 --runs 5 --output "$out/deck"
```

The extended PDF repeat used the same commands with `--case groups --scale 2 --runs 8 --repaints 40` and a 600 px deck with `--runs 9`, in B–A–A–B order. For the isolated group check, the control removed only the `if(at==first && next==EXR_PDF_NONE)` early-return block in `src/pdf_pages.c`. The local experiment replayed that single object's compile and DLL link commands from `ninja -C build/verified -t compdb -x`, writing its outputs under `build/prototypes/pdf-copy`. With C for copy and B for the final library, the process order was `CBBCBCCBCBBCBCCB`. Each process ran `python tools/benchmark_pdf_blend.py $dll tests/fixtures/pdf-blend $out --case groups --scale 2 --runs 1 --repaints 80` under the same CPU mask.

For installed-package checks, the audit staged the DLL, headers and CMake exports under the worktree. The standalone stream consumer uses that SDK's public headers and import library. Its historical CMake project requests SDK 3.41.0 exactly, so the audit compiled its original C source against 3.42.0.

```powershell
$sdk = Join-Path (Resolve-Path build).Path sdk
cmake --install build/verified --prefix $sdk
$env:PATH = "$sdk/bin" + [IO.Path]::PathSeparator + $env:PATH
cmake -S tests/bounded_txt_scan -B build/installed -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=gcc -DCMAKE_CXX_COMPILER=g++ "-DCMAKE_PREFIX_PATH=$sdk"
cmake --build build/installed --parallel 2
ctest --test-dir build/installed --output-on-failure
cmake -S examples/windows -B build/host -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=gcc -DCMAKE_CXX_COMPILER=g++ "-DEXR_SDK=$sdk"
cmake --build build/host --parallel 2 --target EXReader check_shell_docedit_outline
ctest --test-dir build/host -L headless --output-on-failure
python tests/pdf_stream_cache/generate.py build/audit-input/pressure
gcc -O3 -std=c11 -Wall -Wextra -Wpedantic -Werror "-I$sdk/include" tests/pdf_stream_cache/consumer.c "-L$sdk/lib" -lexreader -o build/verified/audit-stream.exe
build/verified/audit-stream.exe build/audit-input/pressure candidate
```

The second compiler was MSVC 19.44.35229 x64. In a Visual Studio x64 developer PowerShell, configure AddressSanitizer with the following switches. The audit pointed `FETCHCONTENT_SOURCE_DIR_{FREETYPE,EXPAT,MINIZ,SQLITE,STB}` at the five already verified sources. Install-time ABI checks and final timing used the full GCC configuration.

```powershell
$off = 'IMAGE_AVIF','IMAGE_TIFF','IMAGE_WEBP','ICC','LCP','PDF_CRYPTO','PDF_JPX','MP3' | ForEach-Object { "-DEXR_ENABLE_$($_)=OFF" }
cmake -S . -B build/msan -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_COMPILER=cl -DCMAKE_CXX_COMPILER=cl '-DCMAKE_C_FLAGS=/fsanitize=address' '-DCMAKE_CXX_FLAGS=/fsanitize=address' @off
$targets = 'pdf-pages','fixed-text','text','media-epub','fixed-pdf','pdf-graphics','pdf-text','pdf-image','pdf-raster' | ForEach-Object { "exreader-$_-test" }
cmake --build build/msan --parallel 4 --target @targets
ctest --test-dir build/msan --output-on-failure -R '^native-(text|fixed-text|fixed-pdf|pdf-(pages|graphics|text|image|raster)|media-epub-.*)$'
cl /nologo /std:c11 /O2 /Z7 /fsanitize=address /Iinclude tests/pdf_stream_cache/consumer.c build/msan/exreader.lib /Fe:build/msan/audit-pressure.exe /Fo:build/msan/audit-pressure.obj
build/msan/audit-pressure.exe build/audit-input/pressure candidate
```

The extra deterministic stress runs use a second seed and the repository's parser, font, layout and render drivers.

```powershell
$f = 'tests/fixtures'
$b = 'build/verified'
& "$b/exreader-fuzz.exe" --seed 20261210 --iterations 2000 --save build/audit-logs/fuzz-parse.bin "$f/pdf-blend/nonisolated.pdf" "$f/layout.epub" "$f/comic.cbz" "$f/sample.txt"
& "$b/exreader-fuzz-font.exe" --seed 20261210 --iterations 600 --save build/audit-logs/fuzz-font.bin "$f/fonts/primary.ttf" "$f/fonts/pdf-cubic.otf" "$f/fonts/variable.ttf" "$f/shaping/shaping.ttf"
& "$b/exreader-fuzz-layout.exe" --seed 20261210 --iterations 300 --font "$f/fonts/primary.ttf" --save build/audit-logs/fuzz-layout.bin "$f/sample.txt" "$f/layout.epub"
& "$b/exreader-fuzz-render.exe" --seed 20261210 --iterations 300 --font "$f/fonts/primary.ttf" --save build/audit-logs/fuzz-render.bin "$f/comic.cbz" "$f/pdf-color/shading-axial.pdf" "$f/layout.epub"
```

## Remaining work

Next in rank is reflow image painting. Measure native-scale and fractionally scaled photos, transparent edges and grayscale output before specializing the four-tap path. Next, measure bidirectional paragraph scratch after the simple-layout bypass, followed by SMIL target resolution on heavily annotated books. Fixed-page hit testing remains a full geometric scan and needs a rotated and degenerate-quad corpus before indexing. The current small cache arrays and grayscale conversion rank below those opportunities. The backlog records the risks, alternatives and effort for each. [Ranked backlog](AUDIT_BACKLOG.md)

Apple, Android and GTK host behavior, device audio, long-lived allocator fragmentation and desktop frame presentation require separate platform runs. The memory table reports native-operation process peaks. Allocation accounting covers one eliminated allocation per single-stream PDF request and zero new heap allocations for the Unicode and media indexes.
