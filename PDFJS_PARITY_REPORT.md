# EXReader and PDF.js parity report

Measured on 2026-12-11. Base revision `f5fdd714c8d7cb7c3481c405a3eee854952169ed`. Branch `codex/surpass-pdfjs-4-pillars`.

**Status: partial.** The native reader opened and rendered all 40 first pages in this test set. The shipped WebAssembly module still has the original feature set. Two text comparisons, multiple raster differences, broader JBIG2 coverage and sanitizer and browser verification remain open.

## Measured compatibility

The corpus comprises 32 generated documents, five checked-in color/CCITT fixtures and the three showcase samples. Every run compared page zero at 320 pixels target width, including crop and rotation. PDF.js 6.5.438 ran with its bundled fonts, system fonts disabled and @napi-rs/canvas 1.0.13 under Node v24.19.0. The EXReader engines used the bundled Liberation Sans regular fallback. The two native runs used the same reference raster and text snapshots.

| Measurement | Native base | Native changed | Shipped WASM |
| --- | ---: | ---: | ---: |
| Comparable first pages | 34/40 | 40/40 | 34/40 |
| Unequal RGB pixels | 482,510 | 482,510 | 482,510 |
| Total comparable pixels | 2,395,840 | 2,779,840 | 2,395,840 |
| Mean page SSIM | 0.9921447633692869 | 0.9933230488638939 | 0.992827790000487 |
| Equal normalized text on comparable pages | 32/34 | 38/40 | 32/34 |

An unequal pixel means a difference in any RGB channel. The SSIM calculation uses 8×8 non-overlapping luminance windows, replicated borders, population moments and constants 2.55² and 7.65². Each comparable page has equal weight. Text comparison uses NFC and collapsed whitespace followed by SHA-256. Empty pages count as matches. This metric cannot establish reading order, glyph location or language coverage.

Six formerly rejected files contributed 384,000 pixels. The new pages cover preambles with physical and header-relative offsets, a missing EOF marker, a partial marker, startxref shifted by two bytes and a JBIG2 MMR generic region. **The higher average SSIM reflects the changed set of pages.** The absolute count of unequal pixels stayed constant.

| First-page diagnostic at baseline | Unequal RGB pixels | Mean absolute RGB error, 0–255 | Text counts, PDF.js / EXReader |
| --- | ---: | ---: | ---: |
| atlas | 28,195 | 15.981 | 131 / 127 |
| shs | 9,420 | 2.982 | 536 / 536 |
| stream | 1,441 | 0.823 | 69 / 68 |
| cmyk-fill | 102,400 | 25.333 | 0 / 0 |
| shading-axial | 51,200 | 0.167 | 0 / 0 |

The 16 isolated blend fixtures include ten cases with 28,800 unequal pixels each and mean absolute channel error of 0.15 or 0.30. All five inline grayscale /Decode fixtures at 1, 2, 4, 8 and 16 bits matched. No rendering thresholds were relaxed. There is no general visual-equivalence claim for real PDFs.

### Decoder and parser scope

- The reader accepts a valid header in the first 1,024 bytes and a missing or truncated EOF marker after a complete final startxref. A unique nearby classic xref within 16 bytes can repair a shifted pointer. Strict edit parsing remains separate. No whole-file object scan or fallback to an older revision was introduced.
- The JBIG2 subset accepts sequential, page-associated segments with a single full-page MMR immediate generic region. It reuses Group 4 decoding, checks both declared dimensions and segment lengths, and charges the image against the stream and work budgets. It rejects global dictionaries, symbol and text regions, arithmetic coding, halftone and refinement regions. Those formats still need implementation and independent fixtures.
- Existing tests cover many font, image, mask, mesh and hybrid xref cases. This run did not compare all shadings, groups, patterns, CJK fallback encodings or malformed operators against PDF.js. The CMYK difference merits a separate profile and rendering-intent comparison.

## Reader and forms

- The native tile test compared 172 tiles and 10,752 RGBA pixels against full renders at 2×, 4× and 8× for rotations 0°, 90°, 180° and 270°. Every byte matched. An 11×7 tile rendered at a scale where the full 32,768-pixel-wide bitmap returned EXR_LIMIT. The canvas is tile-sized. Page interpretation and source image decoding can still consume additional memory.
- Word quads merge contiguous glyphs using skew-aware baseline geometry and retain UTF-8 byte ranges. Tests exercise a ligature range, reversed advance and vertical CJK glyphs. Provider order remains unchanged. There is no general multi-column sort, Unicode word segmentation or BiDi reconstruction.
- Link tests resolve a direct GoTo and a named destination, retain HTTPS and omit a JavaScript target. Navigation tests read one outline, one tagged Figure with alt text and reject recursive structure. Structure snapshots expose tree order and page references. MCID-to-text mapping, page-label number trees, complete annotation painting and a geometric accessibility fallback remain incomplete.
- The native AcroForm run completed 10,451 checks over a generated 36-field, 39-widget, two-page form and its variants. The new opt-in writer supports explicit CR, LF and CRLF rows and comb cells with MaxLen 1–4096. Tests reopened both saved outputs and checked the emitted text runs. Automatic line wrapping, bidirectional form appearance shaping, action execution, editable combos, pushbutton edits and cross-viewer identity were not verified or implemented.

## Build and robustness evidence

The Windows x64 Release build used GCC 16.2.0, Ninja and local dependency sources, EXR_BUILD_FUZZ=ON and EXR_ENABLE_IMAGE_AVIF=OFF. The pinned libaom tree was absent and dependency downloads could not resolve the remote host. Native presets were unchanged. Public export inspection found 497/497 previous names and five additions. The frozen ABI contract passed 396/396 and the SDK documentation checker matched 502/502 public functions to declarations and binary exports. The two component SBOM digests were regenerated.

The first 597-test run saw two documentation/manifest failures while headers were being edited plus a Windows packaging path-length error. The following 601-test pass ran with an intermediate DLL and failed packaging and the JBIG2 regression. The final rebuild included the decoder and used a short temporary path under build/. Both failures passed on the next run. At disconnection, 599/601 tests had reported, with the two presentation matrix tests pending. Both had passed in the preceding run. The final CTest exit code is unconfirmed. No clean full-suite or default-configuration claim is made.

The MinGW toolchain lacked libasan and libubsan. MSVC 19.44 configured the targeted AddressSanitizer build but failed with C1902 while compiling the dependency with /Zi. No successful instrumented run or leak result was obtained. The existing native CI has a Linux EXR_SANITIZE job and the reliability workflow has separate stress drivers. A focused workflow is provided for future verification. No CI result was observed.

## Web delivery and performance

| Shipped artifact | Bytes |
| --- | ---: |
| exreader.wasm, uncompressed | 1,277,064 |
| gzip level 9 | 536,016 |
| Brotli, Node defaults | 436,003 |
| exreader.js | 17,663 |

Original WASM SHA-256 `89f82db677b4961338a81c6b655f1a14cf84482748aab036e9f57a200bc6858b`. Emscripten was unavailable and its download failed. These sizes apply only to the checked-in binary. The new build configuration selects PDF editing, password support, JPX and ICC. Its output size and browser behavior are unknown. The C adapter ran against the native SDK including JSON snapshots, form edit/reopen, tile bounds and failed-open handling. Node direct and Worker tests passed using the existing module with `extended=false`. TypeScript 5.9.3 checked the declarations. Headless Chrome exited during Crashpad initialization before navigation.

| Single Node sample, atlas page 1, 640 × 440 | WASM | PDF.js |
| --- | ---: | ---: |
| Open, ms | 3.7771 | 54.4833 |
| First RGBA render, ms | 50.7169 | 76.0621 |
| Process high-water RSS, KiB | 65,276 | 90,556 |
| RSS after render, bytes | 60,895,232 | 92,766,208 |

Each value comes from one separate Node process. Engine imports and runtime initialization precede the timer. PDF.js first render includes page acquisition and canvas readback. The RSS measurement includes the runtime and loaded libraries. Other work was running on the host. These samples do not establish a speed or memory advantage. The five-pair benchmark was prepared but not completed.

## Reproduction

Run from the repository root. Supply the native library path for the current platform. A standard online build can use the original dependency pins. The measured Windows configuration disabled only the AVIF feature among the default image codecs.

~~~sh
cmake -S . -B build/sdk -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_BUILD_FUZZ=ON -DEXR_ENABLE_IMAGE_AVIF=OFF
cmake --build build/sdk --parallel 4
ctest --test-dir build/sdk --output-on-failure --parallel 4
python tools/check_sdk_docs.py --binary build/sdk/libexreader.dll
python tools/abi/check_exports.py --allow-extra build/sdk/libexreader.dll
npm install --prefix build @napi-rs/canvas@1.0.13 typescript@5.9.3 playwright-core@1.65.2
python -m pip install numpy
python tools/pdf_parity.py build/sdk/libexreader.dll --output after.json
node tests/test_wasm_reader.mjs
node tools/pdf_web_bench.mjs
~~~

Use a short writable TEMP and TMP under build/ on Windows. Preserve a copy of the base DLL under build/ to repeat the baseline with the same runner and --reuse-reference. The runner writes per-page hashes, geometry, timings, errors, SSIM and RGB differences under build/parity/. Use --strict to fail on any mismatch. Strict parity currently fails. Follow wasm/README.md for the paired module rebuild, then run `node tests/test_wasm_reader.mjs --require-extended` and `node tests/test_pdf_browser.mjs` with Chrome installed.
