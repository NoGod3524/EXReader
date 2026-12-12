# EXReader vs PDF.js 6.5.438

**472 distinct PDFs · 644 pages · 3 additional tiles · `3866600fb`**

235 generated documents, 4 showcase documents and 233 repository color fixtures. [Category scores](../../tools/hell_corpus/baseline.summary.json) · [Per-document measurements and failures](../../tools/hell_corpus/baseline.json)

## Five-dimensional scorecard

**PDF.js alone completed 45 documents.** Of these, 30 were expected EXReader rejections and 12 were damaged files. The other three were the two tiling patterns and a form nested 48 levels deep.

**PDF.js had the lowest overall median** on the 425 common cases. On the 218 comparable generated PDFs, median open + render times were **1.94 ms Native, 2.57 ms WASM and 8.17 ms PDF.js**. The 203 comparable color fixtures accounted for 91.2% of summed Native time, 91.4% of WASM time and 17.1% of PDF.js time.

All 472 documents count toward success. The timing columns use the 425 documents with complete, same-size output and repeat timings from all three engines.

| Engine | Opened | Rendered all | Open ms | Render ms | Combined ms | PDF.js / engine | Relative MAD | Stress peak MiB¹ |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 460/472 (97.5%) | 425/472 (90.0%) | 0.088 | 11.607 | 11.709 | 0.41× | 2.6% | 33.7 |
| WASM | 460/472 (97.5%) | 425/472 (90.0%) | 0.091 | 7.998 | 8.065 | 0.59× | 3.7% | 75.6 |
| PDF.js | 470/472 (99.6%) | 470/472 (99.6%) | 0.688 | 4.064 | 4.763 | 1.00× | 13.4% | 95.0 |

| vs PDF.js | Visual pairs | SSIM | MAE | Exact RGB | Identical rasters | Exact text² | Similarity² | Including empty |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 425 | 0.9812 | 3.33 | 67.8% | 63 | 114/122 (93.4%) | 98.4% | 449/457 (98.2%) |
| WASM | 425 | 0.9812 | 3.33 | 67.8% | 63 | 114/122 (93.4%) | 98.4% | 449/457 (98.2%) |

¹ Median peak process RSS on 16 completed stress documents. ² The primary text scores exclude pairs where both sides returned only empty text. One-sided omissions count as differences.

Native and WASM agreed on **425/425** complete raster sets and **457/457** normalized text sets. An identical raster set means every pixel matched on every target. Of the 63 Native matches against PDF.js, 31 were entirely white in both engines.

**76 documents had SSIM ≥ 0.99 and zero exact RGB pixels** between Native and PDF.js. A high luminance score can conceal a color shift across the entire page.

## Top Remaining Gaps for Fortresses 1–4

Each ID works with `--only`. Differences need attribution. PDF.js can also return incomplete content. The synthetic text examples and gray levels below are checked against the recorded output hashes.

| Fortress | Reproduction ID | Observed result and next check |
|:---|:---|:---|
| 1 · Recovery | `recovery-damaged/xref-erased` | Of 12 damaged files that PDF.js rendered and Native missed, 10 failed to open and 2 failed during rendering. Check cross-reference reconstruction first. |
| 1 · Partial recovery | `recovery-damaged/flate-tail-6` | PDF.js returned a bitmap but extracted only 12 of the control’s 25 characters. Render success can hide lost content. |
| 2 · Font rendering | `stress-scale/text-2000` | Native SSIM 0.5859, MAE 21.38, 69.9% exact pixels. Check glyph widths and baseline alignment at small sizes. |
| 2 · Glyph fallback | `fonts-multilingual/base14-zapfdingbats` | Hollow boxes among separated symbols — Native 12/12, WASM 12/12, PDF.js 0/12. Check glyph coverage independently of Unicode extraction. |
| 2 · Text | `fonts-multilingual/base14-zapfdingbats` | 12 edits, 7.7% similarity. EXReader extracted dingbats. PDF.js returned the underlying codes as `ABCDEF abcdef`. |
| 2 · Ligatures | `fonts-multilingual/differences` | EXReader kept `ﬁﬂ` while PDF.js produced `fifl`. NFC preserves this difference. |
| 2 · Line breaks | `fonts-multilingual/type3-vector` | 5 Type 3 files differ by one edit. Here EXReader returned `EXREXR` and PDF.js returned `EXR EXR`. |
| 3 · Tiling | `vectors-shadings/pattern-colored`<br>`vectors-shadings/pattern-uncolored` | Native returned “Missing PDF text resource” and “Unsupported or invalid PDF color space”. Check Pattern resources and color selection. |
| 3 · Paint | `images-compression/flate-cmyk-2` | Native SSIM 0.7916, MAE 4.59, 19.7% exact pixels. Check the source pixels before compositing. |
| 3 · Color difference | `real-samples/groupgray` | Peak color-fixture MAE 73.00 with SSIM 0.7203. Uniform gray levels were 127 Native, 127 WASM and 54 PDF.js. The [group test](../../tests/test_pdf_groupcs.c#L222-L226) expects 124–134. |
| 3 · Color cost | `real-samples/native-mesh7-1-normal` | Largest relative Native slowdown among color fixtures. Native 479.0 ms, WASM 636.2 ms, PDF.js 4.7 ms. Profile group compositing. |
| 3 · Appearances | `annotations/circle-no-ap` | Native SSIM 0.9322, MAE 3.65, 96.8% exact pixels. Removing `/Annots` changed 0 pixels in Native and 6,840 in PDF.js. |
| 3 · Nested forms | `stress-scale/form-depth-48` | Native reported “PDF Form/Type3 stream depth exceeds 32”. PDF.js completed the page. |
| 4 · Whole document | `real-samples/shs` | Largest WASM minus Native time on stress and showcase files. WASM 354.57 ms, Native 326.64 ms, PDF.js 793.63 ms. Use as a full-load control for range tests. |
| 4 · Working set | `real-samples/shs` | Highest heavy-set WASM peak 111.3 MiB. Native used 37.1 MiB and PDF.js 197.7 MiB. |

## Coverage and fidelity by category

O/R gives open and complete-render rates. Render W/T/G counts PDFs completed by EXReader alone, both readers and PDF.js alone. Joint failures appear under Neither. Generated combines the first nine categories. The ↳ rows are subsets of real-samples.

| Category | PDFs | Pages | PDF.js O/R | Native O/R | WASM O/R | Render W/T/G | Neither |
|:---|---:|---:|---:|---:|---:|---:|---:|
| **All** | 472 | 644 | 99.6% / 99.6% | 97.5% / 90.0% | 97.5% / 90.0% | 0/425/45 | 2 |
| **Generated** | 235 | 356 | 99.1% / 99.1% | 94.9% / 92.8% | 94.9% / 92.8% | 0/218/15 | 2 |
| layout-typography | 29 | 29 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/29/0 | 0 |
| images-compression | 34 | 34 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/34/0 | 0 |
| color-blending | 30 | 30 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/30/0 | 0 |
| vectors-shadings | 28 | 28 | 100.0% / 100.0% | 100.0% / 92.9% | 100.0% / 92.9% | 0/26/2 | 0 |
| fonts-multilingual | 28 | 28 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/28/0 | 0 |
| forms-navigation | 26 | 45 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/26/0 | 0 |
| annotations | 22 | 22 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/22/0 | 0 |
| recovery-damaged | 21 | 21 | 90.5% / 90.5% | 42.9% / 33.3% | 42.9% / 33.3% | 0/7/12 | 2 |
| stress-scale | 17 | 119 | 100.0% / 100.0% | 100.0% / 94.1% | 100.0% / 94.1% | 0/16/1 | 0 |
| real-samples | 237 | 288 | 100.0% / 100.0% | 100.0% / 87.3% | 100.0% / 87.3% | 0/207/30 | 0 |
| ↳ Showcase | 4 | 55 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/4/0 | 0 |
| ↳ Color fixtures | 233 | 233 | 100.0% / 100.0% | 100.0% / 87.1% | 100.0% / 87.1% | 0/203/30 | 0 |
| ↳ Expected rejections | 30 | 30 | 100.0% / 100.0% | 100.0% / 0.0% | 100.0% / 0.0% | 0/0/30 | 0 |

Shared values apply to both EXReader engines. Where the measurements differ, paired values show Native then WASM. A dash means there were no eligible pairs.

| Category | Pairs | SSIM ↑ | MAE ↓ | Exact RGB ↑ | Exact raster sets | Exact text² | Similarity² |
|:---|---:|---:|---:|---:|---:|---:|---:|
| **All** | 425 | 0.9812 | 3.33 | 67.8% | 63 | 114/122 (93.4%) | 98.4% |
| **Generated** | 218 | 0.9706 | 2.33 | 84.1% | 3 | 111/118 (94.1%) | 98.3% |
| layout-typography | 29 | 0.9741 | 1.64 | 96.6% | 0 | 29/29 (100.0%) | 100.0% |
| images-compression | 34 | 0.9788 | 1.95 | 85.6% | 0 | — | — |
| color-blending | 30 | 0.9653 | 3.45 | 54.4% | 0 | — | — |
| vectors-shadings | 26 | 0.9966 | 0.44 | 62.0% | 0 | — | — |
| fonts-multilingual | 28 | 0.9512 | 4.14 | 96.8% | 0 | 21/28 (75.0%) | 93.0% |
| forms-navigation | 26 | 0.9820 | 1.67 | 93.9% | 0 | 26/26 (100.0%) | 100.0% |
| annotations | 22 | 0.9722 | 1.97 | 97.2% | 0 | 22/22 (100.0%) | 100.0% |
| recovery-damaged | 7 | 0.9572 | 2.41 | 97.0% | 0 | 7/7 (100.0%) | 100.0% |
| stress-scale | 16 | 0.9335 | 3.72 | 88.5% | 3 | 6/6 (100.0%) | 100.0% |
| real-samples | 207 | 0.9925 | 4.38 | 50.5% | 60 | 3/4 (75.0%) | 99.9% |
| ↳ Showcase | 4 | 0.9761 | 1.56 | 91.4% | 0 | 3/4 (75.0%) | 99.9% |
| ↳ Color fixtures | 203 | 0.9928 | 4.43 | 49.7% | 60 | — | — |
| ↳ Expected rejections | 0 | — | — | — | 0 | — | — |

Text and pixels measure agreement with PDF.js. They cannot determine which reader is correct.

## Median open + render time and win/tie/gap breakdown

Each cell in ms covers a whole document. The ratio divides the two medians on paired documents. W/T/G counts individual speed wins, ties and gaps. An engine wins when its counterpart takes over 1.10× as long. A ratio inside the symmetric band is a tie. Failed or unequal-size renders have no speed vote. A fast result can still have poor visual fidelity.

| Category | Timed | PDF.js ms | Native ms | × | N W/T/G | WASM ms | × | W W/T/G |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| **All** | 425 | 4.76 | 11.71 | 0.41× | 192/7/226 | 8.06 | 0.59× | 190/2/233 |
| **Generated** | 218 | 8.17 | 1.94 | 4.20× | 170/5/43 | 2.57 | 3.18× | 168/2/48 |
| layout-typography | 29 | 14.11 | 1.79 | 7.90× | 29/0/0 | 2.39 | 5.91× | 29/0/0 |
| images-compression | 34 | 3.88 | 1.97 | 1.97× | 29/3/2 | 2.47 | 1.57× | 28/1/5 |
| color-blending | 30 | 5.08 | 22.31 | 0.23× | 4/2/24 | 18.89 | 0.27× | 4/0/26 |
| vectors-shadings | 26 | 4.15 | 44.32 | 0.09× | 9/0/17 | 26.75 | 0.16× | 8/1/17 |
| fonts-multilingual | 28 | 8.26 | 1.34 | 6.17× | 28/0/0 | 1.70 | 4.85× | 28/0/0 |
| forms-navigation | 26 | 16.93 | 1.95 | 8.67× | 26/0/0 | 2.72 | 6.22× | 26/0/0 |
| annotations | 22 | 11.92 | 1.36 | 8.79× | 22/0/0 | 1.99 | 5.98× | 22/0/0 |
| recovery-damaged | 7 | 11.83 | 1.60 | 7.42× | 7/0/0 | 2.22 | 5.33× | 7/0/0 |
| stress-scale | 16 | 41.35 | 12.61 | 3.28× | 16/0/0 | 13.14 | 3.15× | 16/0/0 |
| real-samples | 207 | 3.09 | 23.22 | 0.13× | 22/2/183 | 24.48 | 0.13× | 22/0/185 |
| ↳ Showcase | 4 | 477.63 | 79.96 | 5.97× | 4/0/0 | 76.26 | 6.26× | 4/0/0 |
| ↳ Color fixtures | 203 | 3.04 | 22.96 | 0.13× | 18/2/183 | 23.68 | 0.13× | 18/0/185 |
| ↳ Expected rejections | 0 | — | — | — | 0/0/0 | — | — | 0/0/0 |

Of the timing wins, **15/192 Native** and **15/190 WASM** also matched PDF.js exactly on every RGB pixel and every normalized text page, including empty pages.

### Cost of the slow cases

Each column uses the same complete triples. P95 is the nearest-rank 95th percentile of per-document medians in milliseconds. The sums estimate one pass in seconds by adding those medians. These exclude process startup, verification and failed documents.

| Cohort | PDFs | Native p95 | WASM p95 | PDF.js p95 | Native sum s | WASM sum s | PDF.js sum s |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All | 425 | 580.4 | 583.2 | 28.7 | 30.48 | 30.68 | 5.98 |
| Generated | 218 | 48.3 | 33.0 | 32.6 | 2.18 | 2.11 | 3.07 |
| Showcase | 4 | 326.6 | 354.6 | 903.7 | 0.49 | 0.52 | 1.88 |
| Color fixtures | 203 | 614.1 | 619.3 | 9.7 | 27.80 | 28.05 | 1.02 |
| ↳ `native-*` | 71 | 637.4 | 645.3 | 8.9 | 23.97 | 24.26 | 0.39 |
| ↳ `native-mesh*` | 36 | 642.5 | 648.9 | 9.7 | 19.04 | 19.34 | 0.27 |

The 36 `native-mesh*` fixtures alone consumed **62.5%** of summed Native time. Their medians were 596.50 ms Native, 607.53 ms WASM and 7.74 ms PDF.js. Both ↳ rows are subsets of Color fixtures.

## Peak process RSS on heavy documents

MiB, median / maximum of first-pass process high-water marks on complete triples. The numbers include the Python or Node host, engine, input, page caches and RGBA readback. They describe the cost of these configurations, including the runtime overhead.

| Cohort | PDFs | Native | WASM | PDF.js |
|:---|---:|---:|---:|---:|
| All | 425 | 29.7 / 47.0 | 60.8 / 111.3 | 79.2 / 274.2 |
| Stress | 16 | 33.7 / 43.6 | 75.6 / 101.3 | 95.0 / 265.0 |
| Many pages | 3 | 30.1 / 30.1 | 94.3 / 101.3 | 218.0 / 265.0 |
| High-DPI tiles | 3 | 36.7 / 36.8 | 77.4 / 77.5 | 95.6 / 95.8 |
| Showcase | 4 | 32.7 / 37.1 | 76.1 / 111.3 | 160.9 / 274.2 |

<details><summary>Category medians and memory wins, ties and gaps</summary>

Peak RSS in MiB for same-size completed pairs. A reader wins when its counterpart uses over 1.10× the memory. The PDF.js column uses the corresponding comparison set.

| Category | Pairs | PDF.js | Native | N W/T/G | WASM | W W/T/G |
|:---|---:|---:|---:|---:|---:|---:|
| All | 425 | 79.2 | 29.7 | 425/0/0 | 60.8 | 393/32/0 |
| Generated | 218 | 82.7 | 29.6 | 218/0/0 | 60.8 | 218/0/0 |
| layout-typography | 29 | 86.2 | 29.7 | 29/0/0 | 61.9 | 29/0/0 |
| images-compression | 34 | 78.5 | 29.9 | 34/0/0 | 60.9 | 34/0/0 |
| color-blending | 30 | 78.6 | 29.6 | 30/0/0 | 63.6 | 30/0/0 |
| vectors-shadings | 26 | 77.8 | 29.8 | 26/0/0 | 60.7 | 26/0/0 |
| fonts-multilingual | 28 | 82.8 | 29.3 | 28/0/0 | 58.9 | 28/0/0 |
| forms-navigation | 26 | 88.9 | 29.3 | 26/0/0 | 59.9 | 26/0/0 |
| annotations | 22 | 85.1 | 29.0 | 22/0/0 | 58.7 | 22/0/0 |
| recovery-damaged | 7 | 85.1 | 29.9 | 7/0/0 | 58.7 | 7/0/0 |
| stress-scale | 16 | 95.0 | 33.7 | 16/0/0 | 75.6 | 16/0/0 |
| real-samples | 207 | 77.2 | 30.2 | 207/0/0 | 60.9 | 175/32/0 |

</details>

## Showcase documents

These files are shown separately because the small color controls outnumber them. The first text difference is a one-based page number.

| File | Pages | SSIM | Lowest SSIM page | First text diff | Similarity | Native ms | WASM ms | PDF.js ms |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| [atlas.pdf](../../showcase/samples/atlas.pdf) | 16 | 0.9813 | 13 | — | 100.00% | 79.50 | 78.55 | 161.63 |
| [shs.pdf](../../showcase/samples/shs.pdf) | 36 | 0.9392 | 5 | 6 | 99.52% | 326.64 | 354.57 | 793.63 |
| [stream.pdf](../../showcase/samples/stream.pdf) | 1 | 0.9973 | 1 | — | 100.00% | 80.41 | 73.97 | 903.72 |
| [field-notes.pdf](../../showcase/samples/interactive/field-notes.pdf) | 2 | 0.9868 | 2 | — | 100.00% | 8.07 | 8.54 | 24.69 |

## Failure accounting

The [shading oracle](../../tests/fixtures/pdf-color/shading-function-manifest.json) and [group tests](../../tests/test_pdf_groupcs.c) expect 28 format and 2 limit rejections. All 30 count in the raw totals above. A successful PDF.js call may paint a fallback or leave the page white.

Outside these negative controls, Native rendered 425/442, WASM 425/442 and PDF.js 440/442. Damaged documents remain in this count.

| Engine | No open | Open but incomplete | Text failed after open | Missing timings after render | PDFs with warnings | White targets |
|:---|---:|---:|---:|---:|---:|---:|
| Native | 12 | 35 | 3 | 0 | 0 | 33 |
| WASM | 12 | 35 | 3 | 0 | 0 | 33 |
| PDF.js | 2 | 0 | 0 | 0 | 39 | 35 |

PDF.js warned that missing OffscreenCanvas support in Node may affect 5 appearances. The affected cases were `text-no-ap`, `multiline-no-ap`, `comb-no-ap`, `combo-no-ap`, `freetext-no-ap`.

Native returned white where PDF.js drew content on 2 documents including `shading-function-54`, `shading-function-55`.

PDF.js returned white where Native drew content on 4 documents including `shading-domain-7`, `shading-extent-28`, `shading-extent-34`, `shading-geometry-7`.

White targets include intentional empty or fully clipped scenes. The JSON retains worker errors, up to six distinct document warnings, target counts, per-document digests and the first text mismatch. The browser distribution’s one-time Node legacy-build advisory is omitted.

### Did the annotation or widget affect the page?

The untimed [controls](../../tools/hell_corpus/baseline.controls.json) reproduce each original raster, then remove just the page’s `/Annots` array with equal-length whitespace. Engine columns count documents where at least one pixel changed. A border alone can count. Unchanged pixels mean the annotation had no visible effect in this canvas pass. SSIM compares the original pages to PDF.js.

| Cases | Explicit `/AP` | PDFs | Native | WASM | PDF.js | Mean SSIM |
|:---|---:|---:|---:|---:|---:|---:|
| Annotations | Yes | 11 | 11 | 11 | 11 | 0.9812 |
| Annotations | No | 11 | 0 | 0 | 8 | 0.9632 |
| Form fields | Yes | 7 | 7 | 7 | 7 | 0.9944 |
| Form fields | No | 7 | 0 | 0 | 6 | 0.9568 |

## Method and replay

- The run used EXReader 3.42.0 at `3866600fb669fcba1d109460a869fb2810de92f7` on Windows-11-10.0.26300-SP0, Intel(R) Core(TM) Ultra 7 256V. Python 3.14.7 (zlib 1.3.1.zlib-ng), NumPy 2.5.2, Node v26.0.0 `--js-sum-precise`, PDF.js 6.5.438 and @napi-rs/canvas 1.0.13. CMake 4.4.2, Ninja Release, GNU 16.2.0 (`-O3 -DNDEBUG`), AVIF OFF.
- Every page is rendered on white at 640 px wide after cropping and rotation, with 320 px for color fixtures, 960 px for dense operations and 1440 px for CAD. The three tile cases add a 1024 × 768 device-space crop at 288, 576 or 864 dpi. Opening requires at least one page. Complete rendering requires the expected page count and all outputs on the capture pass.
- The bundled WASM reader and native C ABI use the same Liberation Sans fallback. PDF.js uses the checked-in browser distribution in headless Node, local standard fonts, CMaps and codecs with system fonts disabled. Annotations use the canvas display pass. DOM overlays, clicking, form edits, outline semantics, range requests and cancellation are outside these scores.
- Visual metrics require matching dimensions on every target. SSIM uses 8 × 8 non-overlapping BT.601 luma windows, replicated edges, population moments and constants 2.55² and 7.65². MAE is the mean absolute RGB channel error on 0–255. SSIM and MAE average targets per document. Exact RGB counts pixels matching in all three channels across its targets. Each document has one vote in the final means.
- Normalize each page to Unicode NFC, collapse whitespace and trim. Keep case, punctuation and page boundaries. Exact match requires every page. Similarity is 1 minus summed code-point Levenshtein distances divided by summed longer-page lengths. Text is scored independently of rendering.
- One fresh process per engine and document, six rotating execution orders, 360 s timeout per process. First pass captures pixels, process peak RSS before extraction and page text. Each of 7 timed trials reopens the in-memory input and renders all targets. Trials include page retrieval, lazy resource loads, canvas setup and RGBA readback. They exclude runtime initialization, input and output file transfers, text extraction, hashing and teardown. A changed target hash on any repeat disqualifies the timing. Timing medians are per document, then across documents. The combined median uses paired sums. Relative MAD is the median across documents of each document’s median absolute deviation divided by its median combined time.
- Each triplet waited for CPU use ≤25% over 0.5 s. Median pre-run load was 14.6%. Median system load during the triplets was 30.3% including the benchmark, with 20 above 50%. The win/tie/gap band is descriptive. Scheduling noise can exceed it even after waiting for a quiet start.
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
python tools/hell_corpus/run_benchmark.py --rounds 7 --idle-percent 25 --timeout 360
python tools/hell_corpus/probe_content.py build/f5/results.json
python tools/hell_corpus/report.py build/f5/results.json --out build/f5/scorecard.md --summary build/f5/summary.json
```

Use `--only category/name` for a single case or `--only category` for a slice. Starting another run replaces the work directory’s checkpoint. `--resume` requires matching inputs, code and settings. The report automatically reads the adjacent `.controls.json` file when present. Regenerate it after changing the measurements.

Add `--check-repeat tools/hell_corpus/baseline.json` to the report command to compare a fresh run with the published input hashes, render plans, success flags, raster and text digests, and quality metrics. Timing, RSS and diagnostic strings are excluded from this comparison.

<details><summary>Run identity and SHA-256</summary>

UTC 2026-12-12T08:21:25+00:00 to 2026-12-12T08:51:43+00:00.

```text
Results   a9f57cb642e11459e0640d9f76e721faa5ffaf4a453935a3bbba892a44a69aba
Controls  ece1f979bb6e19e9f4263a20c648b9627c4671512e2b72fef37c069c671f0f07
Outcomes  24c56b744a2f65ff2775f4fe3b302b45f4936778bd5091f7d343a0f030b3c7cb
Manifest  21da9e13e32b92771eb55300ebbdac3648d051d8a50b92120a41ad03c05081ed
Native    a3eb714f03a529bb4c60d73fae120cc26f46e73e51d8484a5d2f7f5f2f110962
WASM      d9d72c973cb43f650fd069a125c9c45f8e8b5c65155a25d97f64e632d2330cfa
PDF.js    459e1217df43ab22096ec9dcf85c4bd580fc958b40b4ed4e1a4ff5d561e8fec8
Node      2d0458fa3dc95948f2101fa9ea0840321e14c117379f422ee4cec8bd802d08b2
Runner    b8afd385ee54f847d60af3b7312e51d0e1f9528777d39b6d1c4a0bc7fce30043
```

</details>
