# EXReader vs PDF.js 6.5.438

**472 distinct PDFs · 644 pages · 3 additional tiles · `be93a0ca6`**

235 generated documents, 4 showcase documents and 233 repository color fixtures. [Category scores](../../tools/hell_corpus/baseline.summary.json) · [Per-document measurements and failures](../../tools/hell_corpus/baseline.json)

## Five-dimensional scorecard

**PDF.js alone completed 31 documents.** Of these, 30 were expected EXReader rejections and 1 were damaged files.

**Native had the lowest overall median** on the 439 common cases. On the 232 comparable generated PDFs, median open + render times were **1.77 ms Native, 2.43 ms WASM and 7.38 ms PDF.js**. The 203 comparable color fixtures accounted for 61.9% of summed Native time, 59.7% of WASM time and 21.0% of PDF.js time.

All 472 documents count toward success. The timing columns use the 439 documents with complete, same-size output and repeat timings from all three engines.

| Engine | Opened | Rendered all | Open ms | Render ms | Combined ms | PDF.js / engine | Relative MAD | Stress peak MiB¹ |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 471/472 (99.8%) | 440/472 (93.2%) | 0.089 | 4.277 | 4.351 | 1.18× | 4.6% | 33.4 |
| WASM | 471/472 (99.8%) | 440/472 (93.2%) | 0.116 | 5.705 | 6.006 | 0.86× | 6.3% | 78.6 |
| PDF.js | 470/472 (99.6%) | 470/472 (99.6%) | 0.697 | 4.439 | 5.152 | 1.00× | 12.5% | 94.9 |

| vs PDF.js | Visual pairs | SSIM | MAE | Exact RGB | Identical rasters | Exact text² | Similarity² | Including empty |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 439 | 0.9855 | 3.03 | 69.6% | 63 | 129/133 (97.0%) | 98.9% | 465/469 (99.1%) |
| WASM | 439 | 0.9855 | 3.03 | 69.6% | 63 | 129/133 (97.0%) | 98.9% | 465/469 (99.1%) |

¹ Median peak process RSS on 17 completed stress documents. ² The primary text scores exclude pairs where both sides returned only empty text. One-sided omissions count as differences.

Native and WASM agreed on **440/440** complete raster sets and **470/470** normalized text sets. An identical raster set means every pixel matched on every target. Of the 63 Native matches against PDF.js, 31 were entirely white in both engines.

**76 documents had SSIM ≥ 0.99 and zero exact RGB pixels** between Native and PDF.js. A high luminance score can conceal a color shift across the entire page.

## Top Remaining Gaps for Fortresses 1–4

Each ID works with `--only`. Differences need attribution. PDF.js can also return incomplete content. The synthetic text examples and gray levels below are checked against the recorded output hashes.

| Fortress | Reproduction ID | Observed result and next check |
|:---|:---|:---|
| 1 · Recovery | `recovery-damaged/flate-tail-6` | Of 1 damaged files that PDF.js rendered and Native missed, 0 failed to open and 1 failed during rendering. Check cross-reference reconstruction first. |
| 1 · Revision choice | `recovery-damaged/incremental-torn` | 1 recovered records differ in text. Check which content stream was used. |
| 1 · Partial recovery | `recovery-damaged/flate-tail-6` | PDF.js returned a bitmap but extracted only 12 of the control’s 25 characters. Render success can hide lost content. |
| 2 · Font rendering | `fonts-multilingual/base14-times-bolditalic` | Native SSIM 0.8941, MAE 8.70, 94.1% exact pixels. Check glyph widths and baseline alignment at small sizes. |
| 2 · Glyph fallback | `fonts-multilingual/base14-zapfdingbats` | Hollow boxes among separated symbols — Native 0/12, WASM 0/12, PDF.js 0/12. Check glyph coverage independently of Unicode extraction. |
| 2 · Text | `fonts-multilingual/base14-zapfdingbats` | 12 edits, 7.7% similarity. EXReader extracted dingbats. PDF.js returned the underlying codes as `ABCDEF abcdef`. |
| 2 · Ligatures | `fonts-multilingual/differences` | EXReader kept `ﬁﬂ` while PDF.js produced `fifl`. NFC preserves this difference. |
| 3 · Paint | `color-blending/blend-colordodge` | Native SSIM 0.8809, MAE 6.70, 64.7% exact pixels. Check the source pixels before compositing. |
| 3 · Color difference | `real-samples/groupgray` | Peak color-fixture MAE 73.00 with SSIM 0.7203. Uniform gray levels were 127 Native, 127 WASM and 54 PDF.js. The [group test](../../tests/test_pdf_groupcs.c#L222-L226) expects 124–134. |
| 3 · Color cost | `real-samples/shading-mesh7-cmyk` | Largest relative Native slowdown among color fixtures. Native 344.0 ms, WASM 405.1 ms, PDF.js 6.3 ms. Profile group compositing. |
| 3 · Appearances | `annotations/stamp-no-ap` | Native SSIM 0.8964, MAE 7.78, 93.1% exact pixels. Removing `/Annots` changed 17,335 pixels in Native and 0 in PDF.js. |
| 4 · Whole document | `real-samples/atlas` | Largest WASM minus Native time on stress and showcase files. WASM 79.69 ms, Native 75.14 ms, PDF.js 129.35 ms. Use as a full-load control for range tests. |
| 4 · Working set | `real-samples/shs` | Highest heavy-set WASM peak 109.6 MiB. Native used 37.3 MiB and PDF.js 194.6 MiB. |

## Coverage and fidelity by category

O/R gives open and complete-render rates. Render W/T/G counts PDFs completed by EXReader alone, both readers and PDF.js alone. Joint failures appear under Neither. Generated combines the first nine categories. The ↳ rows are subsets of real-samples.

| Category | PDFs | Pages | PDF.js O/R | Native O/R | WASM O/R | Render W/T/G | Neither |
|:---|---:|---:|---:|---:|---:|---:|---:|
| **All** | 472 | 644 | 99.6% / 99.6% | 99.8% / 93.2% | 99.8% / 93.2% | 1/439/31 | 1 |
| **Generated** | 235 | 356 | 99.1% / 99.1% | 99.6% / 99.1% | 99.6% / 99.1% | 1/232/1 | 1 |
| layout-typography | 29 | 29 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/29/0 | 0 |
| images-compression | 34 | 34 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/34/0 | 0 |
| color-blending | 30 | 30 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/30/0 | 0 |
| vectors-shadings | 28 | 28 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/28/0 | 0 |
| fonts-multilingual | 28 | 28 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/28/0 | 0 |
| forms-navigation | 26 | 45 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/26/0 | 0 |
| annotations | 22 | 22 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/22/0 | 0 |
| recovery-damaged | 21 | 21 | 90.5% / 90.5% | 95.2% / 90.5% | 95.2% / 90.5% | 1/18/1 | 1 |
| stress-scale | 17 | 119 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/17/0 | 0 |
| real-samples | 237 | 288 | 100.0% / 100.0% | 100.0% / 87.3% | 100.0% / 87.3% | 0/207/30 | 0 |
| ↳ Showcase | 4 | 55 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/4/0 | 0 |
| ↳ Color fixtures | 233 | 233 | 100.0% / 100.0% | 100.0% / 87.1% | 100.0% / 87.1% | 0/203/30 | 0 |
| ↳ Expected rejections | 30 | 30 | 100.0% / 100.0% | 100.0% / 0.0% | 100.0% / 0.0% | 0/0/30 | 0 |

Shared values apply to both EXReader engines. Where the measurements differ, paired values show Native then WASM. A dash means there were no eligible pairs.

| Category | Pairs | SSIM ↑ | MAE ↓ | Exact RGB ↑ | Exact raster sets | Exact text² | Similarity² |
|:---|---:|---:|---:|---:|---:|---:|---:|
| **All** | 439 | 0.9855 | 3.03 | 69.6% | 63 | 129/133 (97.0%) | 98.9% |
| **Generated** | 232 | 0.9791 | 1.82 | 86.7% | 3 | 126/129 (97.7%) | 98.8% |
| layout-typography | 29 | 0.9813 | 1.51 | 96.6% | 0 | 29/29 (100.0%) | 100.0% |
| images-compression | 34 | 0.9891 | 0.87 | 95.7% | 0 | — | — |
| color-blending | 30 | 0.9653 | 3.45 | 54.4% | 0 | — | — |
| vectors-shadings | 28 | 0.9966 | 0.49 | 63.9% | 0 | — | — |
| fonts-multilingual | 28 | 0.9649 | 2.92 | 97.4% | 0 | 26/28 (92.9%) | 95.1% |
| forms-navigation | 26 | 0.9825 | 1.63 | 97.1% | 0 | 26/26 (100.0%) | 100.0% |
| annotations | 22 | 0.9822 | 1.56 | 97.1% | 0 | 22/22 (100.0%) | 100.0% |
| recovery-damaged | 18 | 0.9650 | 2.19 | 97.1% | 0 | 17/18 (94.4%) | 99.3% |
| stress-scale | 17 | 0.9803 | 2.06 | 88.6% | 3 | 6/6 (100.0%) | 100.0% |
| real-samples | 207 | 0.9926 | 4.37 | 50.5% | 60 | 3/4 (75.0%) | 99.9% |
| ↳ Showcase | 4 | 0.9835 | 1.27 | 91.5% | 0 | 3/4 (75.0%) | 99.9% |
| ↳ Color fixtures | 203 | 0.9928 | 4.43 | 49.7% | 60 | — | — |
| ↳ Expected rejections | 0 | — | — | — | 0 | — | — |

Text and pixels measure agreement with PDF.js. They cannot determine which reader is correct.

## Median open + render time and win/tie/gap breakdown

Each cell in ms covers a whole document. The ratio divides the two medians on paired documents. W/T/G counts individual speed wins, ties and gaps. An engine wins when its counterpart takes over 1.10× as long. A ratio inside the symmetric band is a tie. Failed or unequal-size renders have no speed vote. A fast result can still have poor visual fidelity.

| Category | Timed | PDF.js ms | Native ms | × | N W/T/G | WASM ms | × | W W/T/G |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| **All** | 439 | 5.15 | 4.35 | 1.18× | 246/26/167 | 6.01 | 0.86× | 232/27/180 |
| **Generated** | 232 | 7.38 | 1.77 | 4.17× | 203/8/21 | 2.43 | 3.04× | 196/7/29 |
| layout-typography | 29 | 9.34 | 1.68 | 5.57× | 29/0/0 | 2.78 | 3.36× | 29/0/0 |
| images-compression | 34 | 3.40 | 1.90 | 1.79× | 26/5/3 | 2.31 | 1.47× | 22/5/7 |
| color-blending | 30 | 4.59 | 2.06 | 2.23× | 27/0/3 | 2.73 | 1.68× | 27/0/3 |
| vectors-shadings | 28 | 4.15 | 29.39 | 0.14× | 10/3/15 | 23.43 | 0.18× | 7/2/19 |
| fonts-multilingual | 28 | 8.05 | 1.30 | 6.18× | 28/0/0 | 1.91 | 4.22× | 28/0/0 |
| forms-navigation | 26 | 15.36 | 1.94 | 7.92× | 26/0/0 | 2.88 | 5.34× | 26/0/0 |
| annotations | 22 | 10.56 | 1.14 | 9.24× | 22/0/0 | 2.06 | 5.13× | 22/0/0 |
| recovery-damaged | 18 | 11.04 | 1.51 | 7.29× | 18/0/0 | 2.27 | 4.86× | 18/0/0 |
| stress-scale | 17 | 35.13 | 10.88 | 3.23× | 17/0/0 | 12.66 | 2.78× | 17/0/0 |
| real-samples | 207 | 3.28 | 15.57 | 0.21× | 43/18/146 | 11.14 | 0.29× | 36/20/151 |
| ↳ Showcase | 4 | 381.68 | 75.50 | 5.06× | 4/0/0 | 74.64 | 5.11× | 4/0/0 |
| ↳ Color fixtures | 203 | 3.23 | 15.27 | 0.21× | 39/18/146 | 11.14 | 0.29× | 32/20/151 |
| ↳ Expected rejections | 0 | — | — | — | 0/0/0 | — | — | 0/0/0 |

Of the timing wins, **17/246 Native** and **16/232 WASM** also matched PDF.js exactly on every RGB pixel and every normalized text page, including empty pages.

### Cost of the slow cases

Each column uses the same complete triples. P95 is the nearest-rank 95th percentile of per-document medians in milliseconds. The sums estimate one pass in seconds by adding those medians. These exclude process startup, verification and failed documents.

| Cohort | PDFs | Native p95 | WASM p95 | PDF.js p95 | Native sum s | WASM sum s | PDF.js sum s |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All | 439 | 38.4 | 32.0 | 28.1 | 5.58 | 5.27 | 5.70 |
| Generated | 232 | 48.9 | 32.9 | 29.6 | 1.65 | 1.66 | 2.88 |
| Showcase | 4 | 311.5 | 300.3 | 834.1 | 0.47 | 0.46 | 1.62 |
| Color fixtures | 203 | 31.7 | 29.2 | 12.0 | 3.46 | 3.14 | 1.20 |
| ↳ `native-*` | 71 | 34.8 | 29.2 | 8.9 | 1.27 | 1.09 | 0.39 |
| ↳ `native-mesh*` | 36 | 11.0 | 11.3 | 9.1 | 0.30 | 0.31 | 0.28 |

The 36 `native-mesh*` fixtures alone consumed **5.4%** of summed Native time. Their medians were 7.69 ms Native, 7.96 ms WASM and 7.78 ms PDF.js. Both ↳ rows are subsets of Color fixtures.

## Peak process RSS on heavy documents

MiB, median / maximum of first-pass process high-water marks on complete triples. The numbers include the Python or Node host, engine, input, page caches and RGBA readback. They describe the cost of these configurations, including the runtime overhead.

| Cohort | PDFs | Native | WASM | PDF.js |
|:---|---:|---:|---:|---:|
| All | 439 | 29.5 / 43.4 | 62.1 / 109.6 | 79.3 / 282.9 |
| Stress | 17 | 33.4 / 43.4 | 78.6 / 91.1 | 94.9 / 265.7 |
| Many pages | 3 | 29.7 / 29.9 | 85.5 / 91.1 | 219.5 / 265.7 |
| High-DPI tiles | 3 | 36.5 / 36.7 | 80.9 / 81.7 | 95.2 / 95.5 |
| Showcase | 4 | 32.5 / 37.3 | 79.1 / 109.6 | 159.3 / 282.9 |

<details><summary>Category medians and memory wins, ties and gaps</summary>

Peak RSS in MiB for same-size completed pairs. A reader wins when its counterpart uses over 1.10× the memory. The PDF.js column uses the corresponding comparison set.

| Category | Pairs | PDF.js | Native | N W/T/G | WASM | W W/T/G |
|:---|---:|---:|---:|---:|---:|---:|
| All | 439 | 79.3 | 29.5 | 439/0/0 | 62.1 | 428/11/0 |
| Generated | 232 | 83.0 | 29.5 | 232/0/0 | 62.1 | 230/2/0 |
| layout-typography | 29 | 85.6 | 29.3 | 29/0/0 | 62.8 | 29/0/0 |
| images-compression | 34 | 78.3 | 29.6 | 34/0/0 | 62.2 | 34/0/0 |
| color-blending | 30 | 78.4 | 29.4 | 30/0/0 | 65.4 | 29/1/0 |
| vectors-shadings | 28 | 77.6 | 29.5 | 28/0/0 | 61.2 | 28/0/0 |
| fonts-multilingual | 28 | 82.6 | 29.1 | 28/0/0 | 60.3 | 28/0/0 |
| forms-navigation | 26 | 88.2 | 29.6 | 26/0/0 | 62.2 | 26/0/0 |
| annotations | 22 | 84.8 | 28.9 | 22/0/0 | 60.8 | 22/0/0 |
| recovery-damaged | 18 | 85.0 | 29.8 | 18/0/0 | 60.4 | 18/0/0 |
| stress-scale | 17 | 94.9 | 33.4 | 17/0/0 | 78.6 | 16/1/0 |
| real-samples | 207 | 77.1 | 28.9 | 207/0/0 | 62.4 | 198/9/0 |

</details>

## Showcase documents

These files are shown separately because the small color controls outnumber them. The first text difference is a one-based page number.

| File | Pages | SSIM | Lowest SSIM page | First text diff | Similarity | Native ms | WASM ms | PDF.js ms |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| [atlas.pdf](../../showcase/samples/atlas.pdf) | 16 | 0.9811 | 3 | — | 100.00% | 75.14 | 79.69 | 129.35 |
| [shs.pdf](../../showcase/samples/shs.pdf) | 36 | 0.9694 | 6 | 9 | 99.54% | 311.54 | 300.33 | 634.01 |
| [stream.pdf](../../showcase/samples/stream.pdf) | 1 | 0.9969 | 1 | — | 100.00% | 75.86 | 69.58 | 834.13 |
| [field-notes.pdf](../../showcase/samples/interactive/field-notes.pdf) | 2 | 0.9866 | 2 | — | 100.00% | 8.44 | 9.81 | 21.87 |

## Failure accounting

The [shading oracle](../../tests/fixtures/pdf-color/shading-function-manifest.json) and [group tests](../../tests/test_pdf_groupcs.c) expect 28 format and 2 limit rejections. All 30 count in the raw totals above. A successful PDF.js call may paint a fallback or leave the page white.

Outside these negative controls, Native rendered 440/442, WASM 440/442 and PDF.js 440/442. Damaged documents remain in this count.

| Engine | No open | Open but incomplete | Text failed after open | Missing timings after render | PDFs with warnings | White targets |
|:---|---:|---:|---:|---:|---:|---:|
| Native | 1 | 31 | 1 | 0 | 0 | 33 |
| WASM | 1 | 31 | 1 | 0 | 0 | 33 |
| PDF.js | 2 | 0 | 0 | 0 | 39 | 35 |

PDF.js warned that missing OffscreenCanvas support in Node may affect 5 appearances. The affected cases were `text-no-ap`, `multiline-no-ap`, `comb-no-ap`, `combo-no-ap`, `freetext-no-ap`.

Native returned white where PDF.js drew content on 2 documents including `shading-function-54`, `shading-function-55`.

PDF.js returned white where Native drew content on 4 documents including `shading-domain-7`, `shading-extent-28`, `shading-extent-34`, `shading-geometry-7`.

White targets include intentional empty or fully clipped scenes. The JSON retains worker errors, up to six distinct document warnings, target counts, per-document digests and the first text mismatch. The browser distribution’s one-time Node legacy-build advisory is omitted.

### Did the annotation or widget affect the page?

The untimed [controls](../../tools/hell_corpus/baseline.controls.json) reproduce each original raster, then remove just the page’s `/Annots` array with equal-length whitespace. Engine columns count documents where at least one pixel changed. A border alone can count. Unchanged pixels mean the annotation had no visible effect in this canvas pass. SSIM compares the original pages to PDF.js.

| Cases | Explicit `/AP` | PDFs | Native | WASM | PDF.js | Mean SSIM |
|:---|---:|---:|---:|---:|---:|---:|
| Annotations | Yes | 11 | 11 | 11 | 11 | 0.9912 |
| Annotations | No | 11 | 10 | 10 | 8 | 0.9732 |
| Form fields | Yes | 7 | 7 | 7 | 7 | 0.9931 |
| Form fields | No | 7 | 7 | 7 | 6 | 0.9642 |

## Method and replay

- The run used EXReader 3.42.0 at `be93a0ca661323ab3a60043a171b301232d0811c` on Windows-11-10.0.26300-SP0, Intel(R) Core(TM) Ultra 7 256V. Python 3.14.7 (zlib 1.3.1.zlib-ng), NumPy 2.5.2, Node v26.0.0 `--js-sum-precise`, PDF.js 6.5.438 and @napi-rs/canvas 1.0.13. CMake 4.4.2, Ninja Release, GNU 16.2.0 (`-O3 -DNDEBUG`), AVIF OFF.
- Every page is rendered on white at 640 px wide after cropping and rotation, with 320 px for color fixtures, 960 px for dense operations and 1440 px for CAD. The three tile cases add a 1024 × 768 device-space crop at 288, 576 or 864 dpi. Opening requires at least one page. Complete rendering requires the expected page count and all outputs on the capture pass.
- The bundled WASM reader and native C ABI use the same Liberation Sans fallback. PDF.js uses the checked-in browser distribution in headless Node, local standard fonts, CMaps and codecs with system fonts disabled. Annotations use the canvas display pass. DOM overlays, clicking, form edits, outline semantics, range requests and cancellation are outside these scores.
- Visual metrics require matching dimensions on every target. SSIM uses 8 × 8 non-overlapping BT.601 luma windows, replicated edges, population moments and constants 2.55² and 7.65². MAE is the mean absolute RGB channel error on 0–255. SSIM and MAE average targets per document. Exact RGB counts pixels matching in all three channels across its targets. Each document has one vote in the final means.
- Normalize each page to Unicode NFC, collapse whitespace and trim. Keep case, punctuation and page boundaries. Exact match requires every page. Similarity is 1 minus summed code-point Levenshtein distances divided by summed longer-page lengths. Text is scored independently of rendering.
- One fresh process per engine and document, six rotating execution orders, 180 s timeout per process. First pass captures pixels, process peak RSS before extraction and page text. Each of 7 timed trials reopens the in-memory input and renders all targets. Trials include page retrieval, lazy resource loads, canvas setup and RGBA readback. They exclude runtime initialization, input and output file transfers, text extraction, hashing and teardown. A changed target hash on any repeat disqualifies the timing. Timing medians are per document, then across documents. The combined median uses paired sums. Relative MAD is the median across documents of each document’s median absolute deviation divided by its median combined time.
- Each triplet waited for CPU use ≤25% over 0.5 s. Median pre-run load was 10.9%. Median system load during the triplets was 25.8% including the benchmark, with 5 above 50%. The win/tie/gap band is descriptive. Scheduling noise can exceed it even after waiting for a quiet start.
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

UTC 2026-12-12T21:23:12+00:00 to 2026-12-12T21:36:20+00:00.

```text
Results   7fa347070da71fc0a794e3d239b2c3fc4e79f4b31727fcdc6de7b954a3b2e2c4
Controls  a80a35949e8f41854c31d0cb721b31e8b26bcb43e1c7c55b0c7d0d6f006f19ae
Outcomes  84dfbb87d9d0cedbc8a491bdfaad57a8c265fb2aa41a8fac61a1da381bbb6e17
Manifest  21da9e13e32b92771eb55300ebbdac3648d051d8a50b92120a41ad03c05081ed
Native    909645a4aac333002379f138072a826f7ce43ffeafd73e670019c88a008e1e64
WASM      eccfa879f188a3edc00b4fd3643f80a5d67e7c693e424983b61f5f45e67b14cf
PDF.js    459e1217df43ab22096ec9dcf85c4bd580fc958b40b4ed4e1a4ff5d561e8fec8
Node      2d0458fa3dc95948f2101fa9ea0840321e14c117379f422ee4cec8bd802d08b2
Runner    f746fb9d13af344647534f87900ace8871cbc2eb9fdbf44b60d2e0a718889bd1
```

</details>
