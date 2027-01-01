# EXReader and PDF.js parity report

Measured on 2026-12-12 UTC on `fix/pdfjs-parity-zero-diff`. The comparison starts at `f9ec4f5a532eacf902a9b61d7b4d953c23f1e08c`.

**Both engines matched PDF.js text on all 40 first pages.** The native Release DLL and the rebuilt WebAssembly module produced identical RGBA bytes and normalized text hashes on every page. Compared with PDF.js, 34 pages were pixel-exact. Unequal RGB pixels fell by 366,485 (75.95%). Six pages retain raster differences, with 35 of 40 pages scoring at least 0.999 SSIM.

## First-page comparison

| Measurement | Native before | Native after | WASM before | WASM after |
| --- | ---: | ---: | ---: | ---: |
| Opened, rendered and comparable | 40/40 | 40/40 | 40/40 | 40/40 |
| Normalized text matches | 38/40 | 40/40 | 38/40 | 40/40 |
| Matches on pages with text | 2/4 | 4/4 | 2/4 | 4/4 |
| Pixel-exact pages | 23/40 | 34/40 | 23/40 | 34/40 |
| Unequal RGB pixels | 482,510 | 116,025 | 482,510 | 116,025 |
| Total pixels | 2,779,840 | 2,779,840 | 2,779,840 | 2,779,840 |
| Mean page SSIM | 0.9933230488638939 | 0.9974606958394481 | 0.9933230488638939 | 0.9974606958394481 |

The unchanged [runner](../../tools/pdf_parity.py) compares the first page at 320 pixels target width after crop and rotation. It covers 32 generated PDFs, five color and CCITT fixtures, and three showcase samples. The baseline and final runs had identical input hashes, PDF.js text hashes and reference raster bytes. The reference used PDF.js 6.5.438 from `showcase/pdfjs.zip` with `useSystemFonts: false`, Node v24.19.0 and @napi-rs/canvas 1.0.13 on Windows x64. Both EXReader engines received the bundled Liberation Sans Regular fallback.

Text comparison applies NFC, collapses whitespace and compares SHA-256 hashes. The 36 pages with no extracted text count as matches. An unequal pixel has at least one different RGB component. SSIM uses non-overlapping 8×8 luminance windows, replicated borders, population moments and constants 2.55² and 7.65². Every page has equal weight.

## What changed

- **Text.** The content reader compares explicit positioning changes in the previous text matrix, including the pen advance and spacing. Nested Forms use independent pen state. The reader preserves authored glyph mappings, gives inferred spaces and newlines their own UTF-8 gaps, and keeps those gaps in the selectable browser layer. The normalized lengths for `atlas` and `stream` went from 127 to 131 and 68 to 69 respectively. All four nonempty first pages now match by hash.
- **Blending.** DeviceGray and DeviceRGB operands round half-byte ties to even before blending. Opaque byte Exclusion uses a symmetric fixed-point product. The number of pixel-exact blend fixtures rose from 6/16 to 16/16, eliminating 288,000 mismatched pixels. A separate sweep checked all 65,536 opaque Exclusion channel pairs against the canvas.
- **Shading.** Shallow axial ramps use an ordered 8×8 threshold pattern anchored to the page, including tiled and cached rendering. `shading-axial` went from 51,200 unequal pixels and 0.9995671639813587 SSIM to zero and 1.0.
- **Strokes and text painting.** Thin display rules use device-space hairlines. Upright opaque fallback text uses light hinting, subpixel positioning and sRGB coverage. The reader matches a supplied family before synthesizing missing styles. Width fitting applies only to a glyph with its own PDF `/Widths` entry. The reader preserves PDF pen positions and uses only the caller’s fallback font set for unembedded fonts.

## Remaining differences

The table gives per-page SSIM to 12 decimal places and mean absolute channel error (MAE) on the 0–255 scale. Native and WASM results coincide.

| First page | Unequal before | Unequal after | SSIM before | SSIM after | MAE before | MAE after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| rotate | 528 | 528 | 0.999972966222 | 0.999972966222 | 0.014235 | 0.014235 |
| text | 1,326 | 1,199 | 0.989298050703 | 0.997693165271 | 1.135266 | 0.619625 |
| atlas | 28,195 | 2,806 | 0.881645334209 | 0.995313802144 | 15.981340 | 0.603324 |
| shs | 9,420 | 8,144 | 0.945512956458 | 0.981264890897 | 2.982051 | 1.620143 |
| stream | 1,441 | 948 | 0.991698241559 | 0.998943318685 | 0.822865 | 0.191340 |
| cmyk-fill | 102,400 | 102,400 | 0.925239690359 | 0.925239690359 | 25.333333 | 25.333333 |

**Why the 40-page mean is below 0.999.** The untagged `0 1 1 0 k` swatch alone accounts for 88.26% of the remaining unequal pixels. EXReader follows the [SDK color contract](../SDK_COMPATIBILITY.md) and uses the [bundled Argyll profile](../../src/profiles/README.md) with relative colorimetric intent and black point compensation. Its RGB output is (231, 0, 17). The reference runner supplies no `iccUrl`, so PDF.js uses its DeviceCMYK approximation and outputs (255, 46, 23). The new native swatch test checks all four rendering intents and graphics-state restoration. Independent LittleCMS conversions confirmed the SDK result.

With this swatch fixed at 0.9252396903585912 SSIM, even a perfect score on the other 39 pages would give a mean of **0.9981309922589648**. As a diagnostic, those same 39 pages went from 380,110 to 13,625 unequal pixels out of 2,677,440 and from 0.9950687760050555 to **0.9993125164928034** mean SSIM. The headline results include all 40 pages.

On `rotate`, all 528 differences lie on fractional rectangle edges. At pixel (30, 25), the blue rectangle starts 25.6 pixels from the top. The [area calculation](../../src/vector.c) covers 40% of the pixel and gives RGB (153, 173, 255). The reference canvas gives (127, 152, 255), consistent with 50% coverage. EXReader retains the exact intersection area.

Font substitution accounts for much of the remaining text error. On this host, the canvas drew Helvetica like Arial. In a separate same-font diagnostic, supplying Arial to the native reader made `text` and `stream` pixel-exact. No host font or filename lookup was added to the reader.

## Wider checks

A separate pass rendered all 53 pages of the three showcase samples at the same target width. Each page improved in SSIM. Native and WASM matched each other on every raster and normalized string at both revisions. The first pages overlap the main comparison.

| Sample | Pages | Text before | Text after | Mean SSIM before | Mean SSIM after |
| --- | ---: | ---: | ---: | ---: | ---: |
| atlas | 16 | 0/16 | 16/16 | 0.8828856542129064 | 0.9953818965781601 |
| shs | 36 | 4/36 | 11/36 | 0.9138450978288288 | 0.9662523924129642 |
| stream | 1 | 0/1 | 1/1 | 0.9916982415593292 | 0.9989433186852482 |
| All | 53 | 4/53 | 28/53 | 0.9059677779396919 | 0.9756630149208023 |

The other 25 `shs` pages differ only in whitespace. Checking the glyph byte ranges located 227 mapped spaces that PDF.js omits and six gaps where PDF.js adds whitespace. EXReader keeps the explicit mappings.

A tile comparison split nine page selections into 3×3 grids at target widths 320 and 503. It covered `text`, `rotate`, `shading-axial`, `atlas`, `stream` and `shs` pages 1, 5, 15 and 25. All 162 tiles (3,476,497 pixels) matched the corresponding full renders byte for byte.

## Build and verification

The native build used Ninja Release, GCC 16.2.0, `EXR_BUILD_FUZZ=ON`, `EXR_ENABLE_ICC=ON`, `EXR_ENABLE_IMAGE_AVIF=OFF` and local dependency sources. The native and Emscripten builds used short Windows `TEMP` and `TMP` paths under `build/lane2/tmp`.

| Check | Result |
| --- | --- |
| Full Release CTest, four workers | 602/602 passed twice, in 143.76 s and 149.99 s, including `sdk-release` |
| MSVC 19.44 AddressSanitizer, PDF/reader/fixed/fuzz/image/font selection | 85/85 passed in 61.45 s |
| MSVC Release with ICC disabled | 3/3 targeted tests passed (`native-fixed-pdf`, `native-pdf-intent`, `native-pdf-parity`) |
| SDK documentation and binary | 502/502 public functions, 20 public headers |
| Frozen ABI | 396/396 present, 502 exports in total |
| Version consistency | SDK 3.42.0, ABI 1 |
| CI hygiene | Zero new violations across packaging, failfast, diagnostic and negative |
| Node direct and Worker readers | Both passed `--require-extended` |
| Headless Chrome 158 | Render, DOM range and browser selection with UTF-8 gaps, links, Worker and showcase passed |
| TypeScript 5.9.3 and quickstart | Strict NodeNext declarations and page example passed |

The [native parity test](../../tests/test_pdf_parity.c) builds PDFs in memory. It covers inferred byte gaps, selection and search, nested Forms, text rise, tracking, all 16 blend modes, gradients, hairlines, clipping, tiles and fallback styles. The [intent test](../../tests/test_pdf_intent.c) covers direct CMYK colors as well as ICCBased colors.

### Web artifacts

Both artifacts were rebuilt with Emscripten 4.0.21 and compared with the files in `wasm/`. The generated loader was byte-identical to the existing file.

| Artifact | Before (bytes) | After (bytes) |
| --- | ---: | ---: |
| `exreader.wasm` | 2,234,743 | 2,246,380 |
| WASM gzip level 9 | 1,011,705 | 1,017,045 |
| WASM Brotli, Node defaults | 831,780 | 834,383 |
| `exreader.js` | 18,882 | 18,882 |

| SHA-256 | Digest |
| --- | --- |
| Native DLL before | `fc3357dbdb093ca35efe99073415258ca5602d13a93afa08ae408ea2c4c08567` |
| Native DLL after | `c8f4ba4bc69ad5551fa514f38496c64034517a9fb5c8d3cc8080bda5df24b436` |
| WASM before | `b2690a329c0be2e0da39a542baf9277db918ccab5777d640b9c774895b057c26` |
| WASM after | `9379229ccc8065496a6f3db62efc965364e82b245f84c919d3beaea23213eac2` |
| Loader, both revisions | `9782b8f467a33212715e2858e61a1ccfa355e8c0e18895a60856f9cfa19cee5c` |

### First-page performance

[The Node benchmark](../../tools/pdf_web_bench.mjs) ran five interleaved pairs per sample at 640 pixels target width. Each run used an isolated process. The medians exclude module initialization and include PDF.js page acquisition and canvas readback in render time. Peak RSS includes the Node runtime.

| Sample | Engine | Open (ms) | Render (ms) | Peak RSS (MiB) |
| --- | --- | ---: | ---: | ---: |
| atlas | EXReader WASM | 2.59 | 28.78 | 60.45 |
| atlas | PDF.js | 42.09 | 63.19 | 88.19 |
| shs | EXReader WASM | 6.40 | 36.93 | 72.71 |
| shs | PDF.js | 48.18 | 106.22 | 92.53 |
| stream | EXReader WASM | 3.52 | 115.99 | 72.20 |
| stream | PDF.js | 40.16 | 874.94 | 282.07 |

## Reproduction

Use separate checkouts for the base and changed revisions. From each root, prepare the native library and dependencies. On the base revision, run the comparison with the checked-in WASM pair and `--output before.json`. On the changed revision, rebuild the pair using the [WebAssembly build instructions](../../wasm/README.md) before the fresh comparison.

~~~powershell
New-Item -ItemType Directory -Force -Path build/lane2/tmp | Out-Null
$env:TEMP = (Resolve-Path -LiteralPath build/lane2/tmp).Path
$env:TMP = $env:TEMP
cmake -S . -B build/lane2 -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_BUILD_FUZZ=ON -DEXR_ENABLE_ICC=ON -DEXR_ENABLE_IMAGE_AVIF=OFF
cmake --build build/lane2 --parallel 4
npm install --prefix build @napi-rs/canvas@1.0.13 playwright-core@1.65.2 typescript@5.9.3
python -m pip install numpy pyyaml
~~~

Run the following in an activated Emscripten shell in the changed checkout. The browser test launches Chrome headlessly.

~~~powershell
emcmake cmake -S wasm -B build/lane2/web -G Ninja
cmake --build build/lane2/web --target exreader_web --parallel 3
cmake -E copy_if_different build/lane2/web/exreader.js wasm/exreader.js
cmake -E copy_if_different build/lane2/web/exreader.wasm wasm/exreader.wasm
python tools/pdf_parity.py build/lane2/libexreader.dll --output after.json
node tests/test_wasm_reader.mjs --require-extended
node tests/test_pdf_browser.mjs
node showcase/quickstart/pages.mjs
node tools/pdf_web_bench.mjs
node build/node_modules/typescript/bin/tsc --noEmit --strict --module NodeNext --target ES2022 wasm/pdf.d.mts wasm/pdf.d.ts
ctest --test-dir build/lane2 --output-on-failure --parallel 4
python tools/check_sdk_docs.py --binary build/lane2/libexreader.dll
python tools/abi/check_exports.py --allow-extra build/lane2/libexreader.dll
python tools/check_version_consistency.py
python tools/check_ci_hygiene.py
~~~

The runner writes JSON and rasters under `build/parity/`. `--reuse-reference` reuses the WASM snapshot too, so omit it after any web rebuild. `--strict` still fails on the six remaining raster differences. The comparison uses the original corpus and thresholds.
