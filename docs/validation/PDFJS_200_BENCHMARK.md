# EXReader vs PDF.js 6.5.438

**472 distinct PDFs · 644 pages · 3 additional tiles · `d6cf777df`**

235 generated documents, 4 showcase documents and 233 repository color fixtures. [Category scores](../../tools/hell_corpus/baseline.summary.json) · [Per-document measurements and failures](../../tools/hell_corpus/baseline.json)

## Five-dimensional scorecard

**PDF.js alone completed 32 documents.** Of these, 30 were expected EXReader rejections and 1 were damaged files. Another 1 fell outside those groups.

**PDF.js had the lowest overall median** on the 438 common cases. On the 231 comparable generated PDFs, median open + render times were **1.49 ms Native, 2.45 ms WASM and 5.51 ms PDF.js**. The 203 comparable color fixtures accounted for 93.0% of summed Native time, 93.0% of WASM time and 25.8% of PDF.js time.

All 472 documents count toward success. The timing columns use the 438 documents with complete, same-size output and repeat timings from all three engines.

| Engine | Opened | Rendered all | Open ms | Render ms | Combined ms | PDF.js / engine | Relative MAD | Stress peak MiB¹ |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 471/472 (99.8%) | 439/472 (93.0%) | 0.078 | 13.055 | 13.125 | 0.30× | 3.0% | 33.4 |
| WASM | 471/472 (99.8%) | 439/472 (93.0%) | 0.100 | 13.832 | 13.998 | 0.28× | 3.9% | 90.7 |
| PDF.js | 470/472 (99.6%) | 470/472 (99.6%) | 0.487 | 3.376 | 3.879 | 1.00× | 14.6% | 95.1 |

| vs PDF.js | Visual pairs | SSIM | MAE | Exact RGB | Identical rasters | Exact text² | Similarity² | Including empty |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 438 | 0.9806 | 3.32 | 68.7% | 63 | 124/133 (93.2%) | 98.4% | 459/468 (98.1%) |
| WASM | 438 | 0.9806 | 3.32 | 68.7% | 63 | 124/133 (93.2%) | 98.4% | 459/468 (98.1%) |

¹ Median peak process RSS on 16 completed stress documents. ² The primary text scores exclude pairs where both sides returned only empty text. One-sided omissions count as differences.

Native and WASM agreed on **439/439** complete raster sets and **469/469** normalized text sets. An identical raster set means every pixel matched on every target. Of the 63 Native matches against PDF.js, 31 were entirely white in both engines.

**76 documents had SSIM ≥ 0.99 and zero exact RGB pixels** between Native and PDF.js. A high luminance score can conceal a color shift across the entire page.

## Top Remaining Gaps for Fortresses 1–4

Each ID works with `--only`. Differences need attribution. PDF.js can also return incomplete content. The synthetic text examples and gray levels below are checked against the recorded output hashes.

| Fortress | Reproduction ID | Observed result and next check |
|:---|:---|:---|
| 1 · Recovery | `recovery-damaged/flate-tail-6` | Of 1 damaged files that PDF.js rendered and Native missed, 0 failed to open and 1 failed during rendering. Check cross-reference reconstruction first. |
| 1 · Revision choice | `recovery-damaged/incremental-torn` | 1 recovered records differ in text. Check which content stream was used. |
| 1 · Partial recovery | `recovery-damaged/flate-tail-6` | PDF.js returned a bitmap but extracted only 12 of the control’s 25 characters. Render success can hide lost content. |
| 2 · Font rendering | `stress-scale/text-2000` | Native SSIM 0.5441, MAE 24.32, 69.0% exact pixels. Check glyph widths and baseline alignment at small sizes. |
| 2 · Glyph fallback | `fonts-multilingual/base14-zapfdingbats` | Hollow boxes among separated symbols — Native 12/12, WASM 12/12, PDF.js 0/12. Check glyph coverage independently of Unicode extraction. |
| 2 · Text | `fonts-multilingual/base14-zapfdingbats` | 12 edits, 7.7% similarity. EXReader extracted dingbats. PDF.js returned the underlying codes as `ABCDEF abcdef`. |
| 2 · Ligatures | `fonts-multilingual/differences` | EXReader kept `ﬁﬂ` while PDF.js produced `fifl`. NFC preserves this difference. |
| 2 · Line breaks | `fonts-multilingual/type3-vector` | 5 Type 3 files differ by one edit. Here EXReader returned `EXREXR` and PDF.js returned `EXR EXR`. |
| 3 · Paint | `images-compression/flate-cmyk-2` | Native SSIM 0.7916, MAE 4.59, 19.7% exact pixels. Check the source pixels before compositing. |
| 3 · Color difference | `real-samples/groupgray` | Peak color-fixture MAE 73.00 with SSIM 0.7203. Uniform gray levels were 127 Native, 127 WASM and 54 PDF.js. The [group test](../../tests/test_pdf_groupcs.c#L222-L226) expects 124–134. |
| 3 · Color cost | `real-samples/mixed-rgb-inherit` | Largest relative Native slowdown among color fixtures. Native 190.3 ms, WASM 270.3 ms, PDF.js 1.5 ms. Profile group compositing. |
| 3 · Appearances | `annotations/stamp-no-ap` | Native SSIM 0.8889, MAE 8.23, 92.9% exact pixels. Removing `/Annots` changed 17,335 pixels in Native and 0 in PDF.js. |
| 3 · Nested forms | `stress-scale/form-depth-48` | Native reported “PDF Form/Type3 stream depth exceeds 32”. PDF.js completed the page. |
| 4 · Whole document | `real-samples/shs` | Largest WASM minus Native time on stress and showcase files. WASM 371.39 ms, Native 261.06 ms, PDF.js 518.84 ms. Use as a full-load control for range tests. |
| 4 · Working set | `real-samples/shs` | Highest heavy-set WASM peak 108.4 MiB. Native used 37.3 MiB and PDF.js 198.0 MiB. |

## Coverage and fidelity by category

O/R gives open and complete-render rates. Render W/T/G counts PDFs completed by EXReader alone, both readers and PDF.js alone. Joint failures appear under Neither. Generated combines the first nine categories. The ↳ rows are subsets of real-samples.

| Category | PDFs | Pages | PDF.js O/R | Native O/R | WASM O/R | Render W/T/G | Neither |
|:---|---:|---:|---:|---:|---:|---:|---:|
| **All** | 472 | 644 | 99.6% / 99.6% | 99.8% / 93.0% | 99.8% / 93.0% | 1/438/32 | 1 |
| **Generated** | 235 | 356 | 99.1% / 99.1% | 99.6% / 98.7% | 99.6% / 98.7% | 1/231/2 | 1 |
| layout-typography | 29 | 29 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/29/0 | 0 |
| images-compression | 34 | 34 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/34/0 | 0 |
| color-blending | 30 | 30 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/30/0 | 0 |
| vectors-shadings | 28 | 28 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/28/0 | 0 |
| fonts-multilingual | 28 | 28 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/28/0 | 0 |
| forms-navigation | 26 | 45 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/26/0 | 0 |
| annotations | 22 | 22 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/22/0 | 0 |
| recovery-damaged | 21 | 21 | 90.5% / 90.5% | 95.2% / 90.5% | 95.2% / 90.5% | 1/18/1 | 1 |
| stress-scale | 17 | 119 | 100.0% / 100.0% | 100.0% / 94.1% | 100.0% / 94.1% | 0/16/1 | 0 |
| real-samples | 237 | 288 | 100.0% / 100.0% | 100.0% / 87.3% | 100.0% / 87.3% | 0/207/30 | 0 |
| ↳ Showcase | 4 | 55 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/4/0 | 0 |
| ↳ Color fixtures | 233 | 233 | 100.0% / 100.0% | 100.0% / 87.1% | 100.0% / 87.1% | 0/203/30 | 0 |
| ↳ Expected rejections | 30 | 30 | 100.0% / 100.0% | 100.0% / 0.0% | 100.0% / 0.0% | 0/0/30 | 0 |

Shared values apply to both EXReader engines. Where the measurements differ, paired values show Native then WASM. A dash means there were no eligible pairs.

| Category | Pairs | SSIM ↑ | MAE ↓ | Exact RGB ↑ | Exact raster sets | Exact text² | Similarity² |
|:---|---:|---:|---:|---:|---:|---:|---:|
| **All** | 438 | 0.9806 | 3.32 | 68.7% | 63 | 124/133 (93.2%) | 98.4% |
| **Generated** | 231 | 0.9699 | 2.38 | 85.1% | 3 | 121/129 (93.8%) | 98.4% |
| layout-typography | 29 | 0.9716 | 1.87 | 96.5% | 0 | 29/29 (100.0%) | 100.0% |
| images-compression | 34 | 0.9788 | 1.95 | 85.6% | 0 | — | — |
| color-blending | 30 | 0.9653 | 3.45 | 54.4% | 0 | — | — |
| vectors-shadings | 28 | 0.9966 | 0.49 | 63.9% | 0 | — | — |
| fonts-multilingual | 28 | 0.9534 | 3.96 | 96.9% | 0 | 21/28 (75.0%) | 93.0% |
| forms-navigation | 26 | 0.9823 | 1.64 | 97.1% | 0 | 26/26 (100.0%) | 100.0% |
| annotations | 22 | 0.9746 | 2.02 | 96.9% | 0 | 22/22 (100.0%) | 100.0% |
| recovery-damaged | 18 | 0.9560 | 2.68 | 96.8% | 0 | 17/18 (94.4%) | 99.3% |
| stress-scale | 16 | 0.9282 | 4.10 | 88.4% | 3 | 6/6 (100.0%) | 100.0% |
| real-samples | 207 | 0.9925 | 4.38 | 50.5% | 60 | 3/4 (75.0%) | 99.9% |
| ↳ Showcase | 4 | 0.9760 | 1.57 | 91.4% | 0 | 3/4 (75.0%) | 99.9% |
| ↳ Color fixtures | 203 | 0.9928 | 4.43 | 49.7% | 60 | — | — |
| ↳ Expected rejections | 0 | — | — | — | 0 | — | — |

Text and pixels measure agreement with PDF.js. They cannot determine which reader is correct.

## Median open + render time and win/tie/gap breakdown

Each cell in ms covers a whole document. The ratio divides the two medians on paired documents. W/T/G counts individual speed wins, ties and gaps. An engine wins when its counterpart takes over 1.10× as long. A ratio inside the symmetric band is a tie. Failed or unequal-size renders have no speed vote. A fast result can still have poor visual fidelity.

| Category | Timed | PDF.js ms | Native ms | × | N W/T/G | WASM ms | × | W W/T/G |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| **All** | 438 | 3.88 | 13.12 | 0.30× | 200/4/234 | 14.00 | 0.28× | 179/14/245 |
| **Generated** | 231 | 5.51 | 1.49 | 3.71× | 178/4/49 | 2.45 | 2.25× | 159/12/60 |
| layout-typography | 29 | 9.70 | 1.39 | 6.98× | 29/0/0 | 2.46 | 3.94× | 29/0/0 |
| images-compression | 34 | 2.66 | 1.50 | 1.77× | 28/1/5 | 2.37 | 1.12× | 12/10/12 |
| color-blending | 30 | 3.21 | 16.09 | 0.20× | 4/1/25 | 16.50 | 0.19× | 4/0/26 |
| vectors-shadings | 28 | 2.61 | 29.62 | 0.09× | 7/2/19 | 30.07 | 0.09× | 6/0/22 |
| fonts-multilingual | 28 | 5.03 | 0.96 | 5.24× | 28/0/0 | 1.74 | 2.89× | 28/0/0 |
| forms-navigation | 26 | 10.87 | 1.58 | 6.88× | 26/0/0 | 2.59 | 4.20× | 26/0/0 |
| annotations | 22 | 7.65 | 1.12 | 6.82× | 22/0/0 | 1.84 | 4.15× | 22/0/0 |
| recovery-damaged | 18 | 7.81 | 1.31 | 5.94× | 18/0/0 | 1.99 | 3.93× | 18/0/0 |
| stress-scale | 16 | 27.11 | 10.73 | 2.53× | 16/0/0 | 14.08 | 1.93× | 14/2/0 |
| real-samples | 207 | 3.12 | 36.52 | 0.09× | 22/0/185 | 39.97 | 0.08× | 20/2/185 |
| ↳ Showcase | 4 | 312.27 | 63.23 | 4.94× | 4/0/0 | 97.15 | 3.21× | 3/1/0 |
| ↳ Color fixtures | 203 | 3.11 | 35.48 | 0.09× | 18/0/185 | 38.87 | 0.08× | 17/1/185 |
| ↳ Expected rejections | 0 | — | — | — | 0/0/0 | — | — | 0/0/0 |

Of the timing wins, **15/200 Native** and **14/179 WASM** also matched PDF.js exactly on every RGB pixel and every normalized text page, including empty pages.

### Cost of the slow cases

Each column uses the same complete triples. P95 is the nearest-rank 95th percentile of per-document medians in milliseconds. The sums estimate one pass in seconds by adding those medians. These exclude process startup, verification and failed documents.

| Cohort | PDFs | Native p95 | WASM p95 | PDF.js p95 | Native sum s | WASM sum s | PDF.js sum s |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All | 438 | 480.9 | 704.6 | 20.8 | 29.00 | 37.52 | 4.47 |
| Generated | 231 | 30.2 | 32.3 | 22.4 | 1.64 | 2.04 | 2.10 |
| Showcase | 4 | 261.1 | 371.4 | 576.0 | 0.39 | 0.58 | 1.22 |
| Color fixtures | 203 | 619.3 | 802.8 | 12.0 | 26.97 | 34.89 | 1.15 |
| ↳ `native-*` | 71 | 647.5 | 822.8 | 8.6 | 22.17 | 29.16 | 0.32 |
| ↳ `native-mesh*` | 36 | 654.8 | 823.9 | 9.4 | 17.88 | 23.66 | 0.22 |

The 36 `native-mesh*` fixtures alone consumed **61.6%** of summed Native time. Their medians were 531.86 ms Native, 719.66 ms WASM and 5.93 ms PDF.js. Both ↳ rows are subsets of Color fixtures.

## Peak process RSS on heavy documents

MiB, median / maximum of first-pass process high-water marks on complete triples. The numbers include the Python or Node host, engine, input, page caches and RGBA readback. They describe the cost of these configurations, including the runtime overhead.

| Cohort | PDFs | Native | WASM | PDF.js |
|:---|---:|---:|---:|---:|
| All | 438 | 29.4 / 47.0 | 69.0 / 108.4 | 79.4 / 278.2 |
| Stress | 16 | 33.4 / 43.5 | 90.7 / 102.3 | 95.1 / 263.9 |
| Many pages | 3 | 29.6 / 30.0 | 98.5 / 99.0 | 218.9 / 263.9 |
| High-DPI tiles | 3 | 36.4 / 36.5 | 97.1 / 99.2 | 95.2 / 95.3 |
| Showcase | 4 | 32.2 / 37.3 | 94.1 / 108.4 | 153.5 / 278.2 |

<details><summary>Category medians and memory wins, ties and gaps</summary>

Peak RSS in MiB for same-size completed pairs. A reader wins when its counterpart uses over 1.10× the memory. The PDF.js column uses the corresponding comparison set.

| Category | Pairs | PDF.js | Native | N W/T/G | WASM | W W/T/G |
|:---|---:|---:|---:|---:|---:|---:|
| All | 438 | 79.4 | 29.4 | 438/0/0 | 69.0 | 319/119/0 |
| Generated | 231 | 83.1 | 29.4 | 231/0/0 | 68.7 | 205/26/0 |
| layout-typography | 29 | 86.1 | 29.3 | 29/0/0 | 69.9 | 29/0/0 |
| images-compression | 34 | 78.2 | 29.6 | 34/0/0 | 68.8 | 34/0/0 |
| color-blending | 30 | 78.6 | 29.4 | 30/0/0 | 71.7 | 11/19/0 |
| vectors-shadings | 28 | 77.7 | 29.5 | 28/0/0 | 68.8 | 28/0/0 |
| fonts-multilingual | 28 | 83.1 | 29.0 | 28/0/0 | 66.5 | 27/1/0 |
| forms-navigation | 26 | 88.8 | 29.4 | 26/0/0 | 68.9 | 26/0/0 |
| annotations | 22 | 84.8 | 29.0 | 22/0/0 | 67.2 | 22/0/0 |
| recovery-damaged | 18 | 85.0 | 29.8 | 18/0/0 | 66.6 | 18/0/0 |
| stress-scale | 16 | 95.1 | 33.4 | 16/0/0 | 90.7 | 10/6/0 |
| real-samples | 207 | 77.3 | 30.1 | 207/0/0 | 70.5 | 114/93/0 |

</details>

## Showcase documents

These files are shown separately because the small color controls outnumber them. The first text difference is a one-based page number.

| File | Pages | SSIM | Lowest SSIM page | First text diff | Similarity | Native ms | WASM ms | PDF.js ms |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| [atlas.pdf](../../showcase/samples/atlas.pdf) | 16 | 0.9811 | 3 | — | 100.00% | 61.55 | 80.79 | 105.70 |
| [shs.pdf](../../showcase/samples/shs.pdf) | 36 | 0.9395 | 5 | 6 | 99.52% | 261.06 | 371.39 | 518.84 |
| [stream.pdf](../../showcase/samples/stream.pdf) | 1 | 0.9969 | 1 | — | 100.00% | 64.91 | 113.50 | 576.00 |
| [field-notes.pdf](../../showcase/samples/interactive/field-notes.pdf) | 2 | 0.9866 | 2 | — | 100.00% | 5.76 | 16.32 | 15.55 |

## Failure accounting

The [shading oracle](../../tests/fixtures/pdf-color/shading-function-manifest.json) and [group tests](../../tests/test_pdf_groupcs.c) expect 28 format and 2 limit rejections. All 30 count in the raw totals above. A successful PDF.js call may paint a fallback or leave the page white.

Outside these negative controls, Native rendered 439/442, WASM 439/442 and PDF.js 440/442. Damaged documents remain in this count.

| Engine | No open | Open but incomplete | Text failed after open | Missing timings after render | PDFs with warnings | White targets |
|:---|---:|---:|---:|---:|---:|---:|
| Native | 1 | 32 | 2 | 0 | 0 | 33 |
| WASM | 1 | 32 | 2 | 0 | 0 | 33 |
| PDF.js | 2 | 0 | 0 | 0 | 39 | 35 |

PDF.js warned that missing OffscreenCanvas support in Node may affect 5 appearances. The affected cases were `text-no-ap`, `multiline-no-ap`, `comb-no-ap`, `combo-no-ap`, `freetext-no-ap`.

Native returned white where PDF.js drew content on 2 documents including `shading-function-54`, `shading-function-55`.

PDF.js returned white where Native drew content on 4 documents including `shading-domain-7`, `shading-extent-28`, `shading-extent-34`, `shading-geometry-7`.

White targets include intentional empty or fully clipped scenes. The JSON retains worker errors, up to six distinct document warnings, target counts, per-document digests and the first text mismatch. The browser distribution’s one-time Node legacy-build advisory is omitted.

### Did the annotation or widget affect the page?

The untimed [controls](../../tools/hell_corpus/baseline.controls.json) reproduce each original raster, then remove just the page’s `/Annots` array with equal-length whitespace. Engine columns count documents where at least one pixel changed. A border alone can count. Unchanged pixels mean the annotation had no visible effect in this canvas pass. SSIM compares the original pages to PDF.js.

| Cases | Explicit `/AP` | PDFs | Native | WASM | PDF.js | Mean SSIM |
|:---|---:|---:|---:|---:|---:|---:|
| Annotations | Yes | 11 | 11 | 11 | 11 | 0.9836 |
| Annotations | No | 11 | 10 | 10 | 8 | 0.9657 |
| Form fields | Yes | 7 | 7 | 7 | 7 | 0.9929 |
| Form fields | No | 7 | 7 | 7 | 6 | 0.9640 |

## Method and replay

- The run used EXReader 3.42.0 at `d6cf777df079ad89c90d46007d1aea1fda980412` on Windows-11-10.0.26300-SP0, Intel(R) Core(TM) Ultra 7 256V. Python 3.14.7 (zlib 1.3.1.zlib-ng), NumPy 2.5.2, Node v26.0.0 `--js-sum-precise`, PDF.js 6.5.438 and @napi-rs/canvas 1.0.13. CMake 4.4.2, Ninja Release, GNU 16.2.0 (`-O3 -DNDEBUG`), AVIF OFF.
- Every page is rendered on white at 640 px wide after cropping and rotation, with 320 px for color fixtures, 960 px for dense operations and 1440 px for CAD. The three tile cases add a 1024 × 768 device-space crop at 288, 576 or 864 dpi. Opening requires at least one page. Complete rendering requires the expected page count and all outputs on the capture pass.
- The bundled WASM reader and native C ABI use the same Liberation Sans fallback. PDF.js uses the checked-in browser distribution in headless Node, local standard fonts, CMaps and codecs with system fonts disabled. Annotations use the canvas display pass. DOM overlays, clicking, form edits, outline semantics, range requests and cancellation are outside these scores.
- Visual metrics require matching dimensions on every target. SSIM uses 8 × 8 non-overlapping BT.601 luma windows, replicated edges, population moments and constants 2.55² and 7.65². MAE is the mean absolute RGB channel error on 0–255. SSIM and MAE average targets per document. Exact RGB counts pixels matching in all three channels across its targets. Each document has one vote in the final means.
- Normalize each page to Unicode NFC, collapse whitespace and trim. Keep case, punctuation and page boundaries. Exact match requires every page. Similarity is 1 minus summed code-point Levenshtein distances divided by summed longer-page lengths. Text is scored independently of rendering.
- One fresh process per engine and document, six rotating execution orders, 180 s timeout per process. First pass captures pixels, process peak RSS before extraction and page text. Each of 7 timed trials reopens the in-memory input and renders all targets. Trials include page retrieval, lazy resource loads, canvas setup and RGBA readback. They exclude runtime initialization, input and output file transfers, text extraction, hashing and teardown. A changed target hash on any repeat disqualifies the timing. Timing medians are per document, then across documents. The combined median uses paired sums. Relative MAD is the median across documents of each document’s median absolute deviation divided by its median combined time.
- Each triplet waited for CPU use ≤25% over 0.5 s. Median pre-run load was 13.7%. Median system load during the triplets was 29.4% including the benchmark, with 8 above 50%. The win/tie/gap band is descriptive. Scheduling noise can exceed it even after waiting for a quiet start.
- The [generator](../../tools/hell_corpus/generate.py) uses original geometry, text and bitmaps, [MIT test fonts](../../tests/fixtures/fonts/README.md) and synthetic test codec payloads. The embedded CID cases use geometric stand-ins to measure mapping and advances. The Type 3 cases draw original glyphs. [Showcase provenance](../../showcase/samples/README.md) includes the original NIST publication with its notices. No external PDF collection or platform font is downloaded. The color inventory excludes files named bad, truncated, budget or degenerate and the type-99 freeform rejection case.
- The optional [content probes](../../tools/hell_corpus/probe_content.py) use the same workers and one verification repeat. On the two ZapfDingbats lines, split ink below RGB 128 at empty rows and columns. A hollow box has four fully inked edges and an empty central half in both dimensions.

### Reproduce from the repository root

Use the engine revision above with this suite present. Match Python and zlib for byte-identical compressed inputs. The self-tests use the standard library and additionally check pixel arithmetic when NumPy is installed. Replay the committed JSON offline with the final command by substituting `tools/hell_corpus/baseline.json` for the fresh results file.

```powershell
python tests/check_hell_corpus.py
New-Item -ItemType Directory -Force build/f5/tmp | Out-Null
$env:TEMP = $env:TMP = (Resolve-Path build/f5/tmp).Path
$env:SSL_CERT_FILE = "$env:APPDATA\Python\Python314\site-packages\certifi\cacert.pem"
$env:CURL_CA_BUNDLE = $env:SSL_CERT_FILE
cmake -S . -B build/f5 -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_ENABLE_IMAGE_AVIF=OFF -DEXR_BUILD_TESTS=OFF -DEXR_BUILD_INSTANT_READER=OFF
cmake --build build/f5 --target exreader --parallel 3
python -m pip install numpy==2.5.2
npm.cmd install --prefix build/f5/node --ignore-scripts --no-audit --no-fund --save-exact @napi-rs/canvas@1.0.13 node-win-x64@26.0.0
python tools/hell_corpus/generate.py
python tools/hell_corpus/run_benchmark.py --rounds 7 --idle-percent 25 --timeout 180
python tools/hell_corpus/probe_content.py build/f5/results.json
python tools/hell_corpus/report.py build/f5/results.json --out build/f5/scorecard.md --summary build/f5/summary.json
```

Use `--only category/name` for a single case or `--only category` for a slice. Starting another run replaces the work directory’s checkpoint. `--resume` requires matching inputs, code and settings. The report automatically reads the adjacent `.controls.json` file when present. Regenerate it after changing the measurements.

Add `--check-repeat tools/hell_corpus/baseline.json` to the report command to compare a fresh run with the published input hashes, render plans, success flags, raster and text digests, and quality metrics. Timing, RSS and diagnostic strings are excluded from this comparison.

<details><summary>Run identity and SHA-256</summary>

UTC 2026-12-12T09:17:46+00:00 to 2026-12-12T09:42:42+00:00.

```text
Results   65167e64cf6098ee0b471618490c13d3458df429a7cca8687c622ee45f536794
Controls  34eb01fd87fec84001fefe5f0821d4c67748688278af9e34aad55bf2801992b8
Outcomes  72577b8b5dc245c5ae5f64312e83a8d9524aec5b8a3fc2b26a86898447c13353
Manifest  21da9e13e32b92771eb55300ebbdac3648d051d8a50b92120a41ad03c05081ed
Native    b5853ab67b61e331127bf8c97dc2544bcc3163d8b76c7fa5acc0ed5b64350c95
WASM      4b1aa5f7fa19b3db0f54b5e6cf6d8dd83e811d762eb2dbe1484b1f59b7435143
PDF.js    459e1217df43ab22096ec9dcf85c4bd580fc958b40b4ed4e1a4ff5d561e8fec8
Node      2d0458fa3dc95948f2101fa9ea0840321e14c117379f422ee4cec8bd802d08b2
Runner    67aa63cd44821de1f88a54939eebcfa4957895fac5cc89d5bf633ad5f1c39775
```

</details>
