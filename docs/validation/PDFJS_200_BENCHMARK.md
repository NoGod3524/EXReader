# EXReader vs PDF.js 6.5.438

**472 distinct PDFs · 644 pages · 3 additional tiles · `f9f6fdc11`**

235 generated documents, 4 showcase documents and 233 repository color fixtures. [Category scores](../../tools/hell_corpus/baseline.summary.json) · [Per-document measurements and failures](../../tools/hell_corpus/baseline.json)

## Five-dimensional scorecard

**Native had the lowest overall median** on the 440 common cases. On the 233 comparable generated PDFs, median open + render times were **1.31 ms Native, 1.97 ms WASM and 5.12 ms PDF.js**. The 203 comparable color fixtures accounted for 59.3% of summed Native time, 58.5% of WASM time and 21.7% of PDF.js time.

All 472 documents count toward success. The timing columns use the 440 documents with complete, same-size output and repeat timings from all three engines.

| Engine | Opened | Rendered all | Open ms | Render ms | Combined ms | PDF.js / engine | Relative MAD | Stress peak MiB¹ |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 472/472 (100.0%) | 442/472 (93.6%) | 0.066 | 1.972 | 2.027 | 1.96× | 4.5% | 33.4 |
| WASM | 472/472 (100.0%) | 442/472 (93.6%) | 0.086 | 2.805 | 2.936 | 1.35× | 8.6% | 79.8 |
| PDF.js | 470/472 (99.6%) | 470/472 (99.6%) | 0.447 | 3.388 | 3.972 | 1.00× | 14.9% | 95.1 |

| vs PDF.js | Visual pairs | SSIM | MAE | Exact RGB | Identical rasters | Exact text² | Similarity² | Including empty |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 440 | 0.9854 | 3.02 | 69.7% | 63 | 130/134 (97.0%) | 98.9% | 466/470 (99.1%) |
| WASM | 440 | 0.9854 | 3.02 | 69.7% | 63 | 130/134 (97.0%) | 98.9% | 466/470 (99.1%) |

¹ Median peak process RSS on 17 completed stress documents. ² The primary text scores exclude pairs where both sides returned only empty text. One-sided omissions count as differences.

Native and WASM agreed on **442/442** complete raster sets and **472/472** normalized text sets. An identical raster set means every pixel matched on every target. Of the 63 Native matches against PDF.js, 31 were entirely white in both engines.

**76 documents had SSIM ≥ 0.99 and zero exact RGB pixels** between Native and PDF.js. A high luminance score can conceal a color shift across the entire page.

## Top Remaining Gaps for Fortresses 1–4

Each ID works with `--only`. Differences need attribution. PDF.js can also return incomplete content. The synthetic text examples and gray levels below are checked against the recorded output hashes.

| Fortress | Reproduction ID | Observed result and next check |
|:---|:---|:---|
| 1 · Revision choice | `recovery-damaged/incremental-torn` | Text differs in 1 recovered file. Check which content stream was used. |
| 1 · Partial recovery | `recovery-damaged/flate-tail-6` | Native recovered 12 of 25 · WASM recovered 12 of 25 · PDF.js recovered 12 of 25. Counts compare extracted characters with the intact control. |
| 2 · Font rendering | `fonts-multilingual/base14-times-bolditalic` | Native SSIM 0.8941, MAE 8.70, 94.1% exact pixels. Check glyph widths and baseline alignment at small sizes. |
| 2 · Glyph fallback | `fonts-multilingual/base14-zapfdingbats` | Hollow boxes among separated symbols — Native 0/12, WASM 0/12, PDF.js 0/12. Check glyph coverage independently of Unicode extraction. |
| 2 · Text | `fonts-multilingual/base14-zapfdingbats` | 12 edits, 7.7% similarity. EXReader extracted dingbats. PDF.js returned the underlying codes as `ABCDEF abcdef`. |
| 2 · Ligatures | `fonts-multilingual/differences` | EXReader kept `ﬁﬂ` while PDF.js produced `fifl`. NFC preserves this difference. |
| 3 · Paint | `color-blending/blend-colordodge` | Native SSIM 0.8809, MAE 6.70, 64.7% exact pixels. Check the source pixels before compositing. |
| 3 · Color difference | `real-samples/groupgray` | Peak color-fixture MAE 73.00 with SSIM 0.7203. Uniform gray levels were 127 Native, 127 WASM and 54 PDF.js. The [group test](../../tests/test_pdf_groupcs.c#L222-L226) expects 124–134. |
| 3 · Color cost | `real-samples/shading-extent-36` | Largest relative Native slowdown among color fixtures. Native 25.4 ms, WASM 33.0 ms, PDF.js 1.6 ms. Profile group compositing. |
| 3 · Appearances | `annotations/stamp-no-ap` | Native SSIM 0.8964, MAE 7.78, 93.1% exact pixels. Removing `/Annots` changed 17,335 pixels in Native and 0 in PDF.js. |
| 4 · Whole document | `real-samples/shs` | Largest WASM minus Native time on stress and showcase files. WASM 292.96 ms, Native 252.51 ms, PDF.js 621.79 ms. Use as a full-load control for range tests. |
| 4 · Working set | `real-samples/shs` | Highest heavy-set WASM peak 113.2 MiB. Native used 37.4 MiB and PDF.js 189.4 MiB. |

## Coverage and fidelity by category

O/R gives open and complete-render rates. Render W/T/G counts PDFs completed by EXReader alone, both readers and PDF.js alone. Joint failures appear under Neither. Generated combines the first nine categories. The ↳ rows are subsets of real-samples.

| Category | PDFs | Pages | PDF.js O/R | Native O/R | WASM O/R | Render W/T/G | Neither |
|:---|---:|---:|---:|---:|---:|---:|---:|
| **All** | 472 | 644 | 99.6% / 99.6% | 100.0% / 93.6% | 100.0% / 93.6% | 2/440/30 | 0 |
| **Generated** | 235 | 356 | 99.1% / 99.1% | 100.0% / 100.0% | 100.0% / 100.0% | 2/233/0 | 0 |
| layout-typography | 29 | 29 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/29/0 | 0 |
| images-compression | 34 | 34 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/34/0 | 0 |
| color-blending | 30 | 30 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/30/0 | 0 |
| vectors-shadings | 28 | 28 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/28/0 | 0 |
| fonts-multilingual | 28 | 28 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/28/0 | 0 |
| forms-navigation | 26 | 45 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/26/0 | 0 |
| annotations | 22 | 22 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/22/0 | 0 |
| recovery-damaged | 21 | 21 | 90.5% / 90.5% | 100.0% / 100.0% | 100.0% / 100.0% | 2/19/0 | 0 |
| stress-scale | 17 | 119 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/17/0 | 0 |
| real-samples | 237 | 288 | 100.0% / 100.0% | 100.0% / 87.3% | 100.0% / 87.3% | 0/207/30 | 0 |
| ↳ Showcase | 4 | 55 | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 0/4/0 | 0 |
| ↳ Color fixtures | 233 | 233 | 100.0% / 100.0% | 100.0% / 87.1% | 100.0% / 87.1% | 0/203/30 | 0 |
| ↳ Expected rejections | 30 | 30 | 100.0% / 100.0% | 100.0% / 0.0% | 100.0% / 0.0% | 0/0/30 | 0 |

Shared values apply to both EXReader engines. Where the measurements differ, paired values show Native then WASM. A dash means there were no eligible pairs.

| Category | Pairs | SSIM ↑ | MAE ↓ | Exact RGB ↑ | Exact raster sets | Exact text² | Similarity² |
|:---|---:|---:|---:|---:|---:|---:|---:|
| **All** | 440 | 0.9854 | 3.02 | 69.7% | 63 | 130/134 (97.0%) | 98.9% |
| **Generated** | 233 | 0.9791 | 1.82 | 86.8% | 3 | 127/130 (97.7%) | 98.9% |
| layout-typography | 29 | 0.9813 | 1.51 | 96.6% | 0 | 29/29 (100.0%) | 100.0% |
| images-compression | 34 | 0.9891 | 0.87 | 95.7% | 0 | — | — |
| color-blending | 30 | 0.9653 | 3.45 | 54.4% | 0 | — | — |
| vectors-shadings | 28 | 0.9966 | 0.49 | 63.9% | 0 | — | — |
| fonts-multilingual | 28 | 0.9649 | 2.92 | 97.4% | 0 | 26/28 (92.9%) | 95.1% |
| forms-navigation | 26 | 0.9825 | 1.63 | 97.1% | 0 | 26/26 (100.0%) | 100.0% |
| annotations | 22 | 0.9822 | 1.56 | 97.1% | 0 | 22/22 (100.0%) | 100.0% |
| recovery-damaged | 19 | 0.9655 | 2.15 | 97.2% | 0 | 18/19 (94.7%) | 99.4% |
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
| **All** | 440 | 3.97 | 2.03 | 1.96× | 304/14/122 | 2.94 | 1.35× | 281/22/137 |
| **Generated** | 233 | 5.12 | 1.31 | 3.92× | 220/8/5 | 1.97 | 2.59× | 209/11/13 |
| layout-typography | 29 | 8.52 | 1.32 | 6.46× | 29/0/0 | 2.29 | 3.73× | 29/0/0 |
| images-compression | 34 | 2.27 | 1.00 | 2.27× | 32/1/1 | 1.32 | 1.72× | 32/0/2 |
| color-blending | 30 | 2.97 | 1.63 | 1.82× | 27/2/1 | 2.21 | 1.35× | 26/2/2 |
| vectors-shadings | 28 | 2.31 | 1.81 | 1.28× | 20/5/3 | 2.66 | 0.87× | 12/8/8 |
| fonts-multilingual | 28 | 5.05 | 0.96 | 5.28× | 28/0/0 | 1.52 | 3.32× | 28/0/0 |
| forms-navigation | 26 | 10.32 | 1.57 | 6.59× | 26/0/0 | 2.26 | 4.56× | 26/0/0 |
| annotations | 22 | 7.29 | 1.03 | 7.07× | 22/0/0 | 1.70 | 4.28× | 22/0/0 |
| recovery-damaged | 19 | 10.64 | 1.57 | 6.77× | 19/0/0 | 2.33 | 4.57× | 19/0/0 |
| stress-scale | 17 | 34.22 | 12.70 | 2.69× | 17/0/0 | 13.67 | 2.50× | 15/1/1 |
| real-samples | 207 | 2.90 | 5.95 | 0.49× | 84/6/117 | 7.17 | 0.40× | 72/11/124 |
| ↳ Showcase | 4 | 375.47 | 70.11 | 5.36× | 4/0/0 | 73.17 | 5.13× | 4/0/0 |
| ↳ Color fixtures | 203 | 2.87 | 5.91 | 0.49× | 80/6/117 | 7.01 | 0.41× | 68/11/124 |
| ↳ Expected rejections | 0 | — | — | — | 0/0/0 | — | — | 0/0/0 |

Of the timing wins, **26/304 Native** and **25/281 WASM** also matched PDF.js exactly on every RGB pixel and every normalized text page, including empty pages.

### Cost of the slow cases

Each column uses the same complete triples. P95 is the nearest-rank 95th percentile of per-document medians in milliseconds. The sums estimate one pass in seconds by adding those medians. These exclude process startup, verification and failed documents.

| Cohort | PDFs | Native p95 | WASM p95 | PDF.js p95 | Native sum s | WASM sum s | PDF.js sum s |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All | 440 | 22.9 | 20.5 | 20.7 | 2.68 | 3.13 | 4.91 |
| Generated | 233 | 9.8 | 9.9 | 24.8 | 0.69 | 0.85 | 2.34 |
| Showcase | 4 | 252.5 | 293.0 | 739.6 | 0.40 | 0.45 | 1.51 |
| Color fixtures | 203 | 24.3 | 21.2 | 11.2 | 1.59 | 1.83 | 1.07 |
| ↳ `native-*` | 71 | 26.2 | 21.2 | 7.9 | 0.86 | 0.78 | 0.34 |
| ↳ `native-mesh*` | 36 | 9.6 | 9.7 | 8.2 | 0.23 | 0.24 | 0.23 |

The 36 `native-mesh*` fixtures alone consumed **8.5%** of summed Native time. Their medians were 6.42 ms Native, 6.47 ms WASM and 6.73 ms PDF.js. Both ↳ rows are subsets of Color fixtures.

## Peak process RSS on heavy documents

MiB, median / maximum of first-pass process high-water marks on complete triples. The numbers include the Python or Node host, engine, input, page caches and RGBA readback. They describe the cost of these configurations, including the runtime overhead.

| Cohort | PDFs | Native | WASM | PDF.js |
|:---|---:|---:|---:|---:|
| All | 440 | 29.8 / 43.5 | 63.0 / 113.2 | 79.4 / 276.5 |
| Stress | 17 | 33.4 / 43.5 | 79.8 / 97.0 | 95.1 / 266.3 |
| Many pages | 3 | 30.0 / 30.1 | 86.2 / 97.0 | 219.1 / 266.3 |
| High-DPI tiles | 3 | 36.8 / 36.8 | 83.3 / 83.9 | 95.2 / 95.4 |
| Showcase | 4 | 32.6 / 37.4 | 81.6 / 113.2 | 156.4 / 276.5 |

<details><summary>Category medians and memory wins, ties and gaps</summary>

Peak RSS in MiB for same-size completed pairs. A reader wins when its counterpart uses over 1.10× the memory. The PDF.js column uses the corresponding comparison set.

| Category | Pairs | PDF.js | Native | N W/T/G | WASM | W W/T/G |
|:---|---:|---:|---:|---:|---:|---:|
| All | 440 | 79.4 | 29.8 | 440/0/0 | 63.0 | 429/11/0 |
| Generated | 233 | 83.2 | 29.8 | 233/0/0 | 63.0 | 231/2/0 |
| layout-typography | 29 | 85.9 | 29.8 | 29/0/0 | 62.9 | 29/0/0 |
| images-compression | 34 | 78.5 | 29.9 | 34/0/0 | 62.5 | 34/0/0 |
| color-blending | 30 | 78.6 | 29.7 | 30/0/0 | 65.5 | 29/1/0 |
| vectors-shadings | 28 | 78.0 | 29.8 | 28/0/0 | 63.7 | 28/0/0 |
| fonts-multilingual | 28 | 83.1 | 29.4 | 28/0/0 | 62.7 | 28/0/0 |
| forms-navigation | 26 | 88.3 | 29.9 | 26/0/0 | 62.5 | 26/0/0 |
| annotations | 22 | 84.6 | 29.3 | 22/0/0 | 62.1 | 22/0/0 |
| recovery-damaged | 19 | 85.0 | 30.3 | 19/0/0 | 63.0 | 19/0/0 |
| stress-scale | 17 | 95.1 | 33.4 | 17/0/0 | 79.8 | 16/1/0 |
| real-samples | 207 | 77.2 | 28.9 | 207/0/0 | 62.7 | 198/9/0 |

</details>

## Showcase documents

These files are shown separately because the small color controls outnumber them. The first text difference is a one-based page number.

| File | Pages | SSIM | Lowest SSIM page | First text diff | Similarity | Native ms | WASM ms | PDF.js ms |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| [atlas.pdf](../../showcase/samples/atlas.pdf) | 16 | 0.9811 | 3 | — | 100.00% | 66.71 | 70.73 | 129.14 |
| [shs.pdf](../../showcase/samples/shs.pdf) | 36 | 0.9694 | 6 | 9 | 99.54% | 252.51 | 292.96 | 621.79 |
| [stream.pdf](../../showcase/samples/stream.pdf) | 1 | 0.9969 | 1 | — | 100.00% | 73.51 | 75.60 | 739.64 |
| [field-notes.pdf](../../showcase/samples/interactive/field-notes.pdf) | 2 | 0.9866 | 2 | — | 100.00% | 6.40 | 9.44 | 18.24 |

## Failure accounting

The [shading oracle](../../tests/fixtures/pdf-color/shading-function-manifest.json) and [group tests](../../tests/test_pdf_groupcs.c) expect 28 format and 2 limit rejections. All 30 count in the raw totals above. A successful PDF.js call may paint a fallback or leave the page white.

Outside these negative controls, Native rendered 442/442, WASM 442/442 and PDF.js 440/442. Damaged documents remain in this count.

| Engine | No open | Open but incomplete | Text failed after open | Missing timings after render | PDFs with warnings | White targets |
|:---|---:|---:|---:|---:|---:|---:|
| Native | 0 | 30 | 0 | 0 | 0 | 33 |
| WASM | 0 | 30 | 0 | 0 | 0 | 33 |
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

- The run used EXReader 3.42.0 at `f9f6fdc11293127ab84e20711543e74b3bb9e149` on Windows-11-10.0.26300-SP0, Intel(R) Core(TM) Ultra 7 256V. Python 3.14.7 (zlib 1.3.1.zlib-ng), NumPy 2.5.2, Node v26.0.0 `--js-sum-precise`, PDF.js 6.5.438 and @napi-rs/canvas 1.0.13. CMake 4.4.2, Ninja Release, GNU 16.2.0 (`-O3 -DNDEBUG`), AVIF OFF.
- Every page is rendered on white at 640 px wide after cropping and rotation, with 320 px for color fixtures, 960 px for dense operations and 1440 px for CAD. The three tile cases add a 1024 × 768 device-space crop at 288, 576 or 864 dpi. Opening requires at least one page. Complete rendering requires the expected page count and all outputs on the capture pass.
- The bundled WASM reader and native C ABI use the same Liberation Sans fallback. PDF.js uses the checked-in browser distribution in headless Node, local standard fonts, CMaps and codecs with system fonts disabled. Annotations use the canvas display pass. DOM overlays, clicking, form edits, outline semantics, range requests and cancellation are outside these scores.
- Visual metrics require matching dimensions on every target. SSIM uses 8 × 8 non-overlapping BT.601 luma windows, replicated edges, population moments and constants 2.55² and 7.65². MAE is the mean absolute RGB channel error on 0–255. SSIM and MAE average targets per document. Exact RGB counts pixels matching in all three channels across its targets. Each document has one vote in the final means.
- Normalize each page to Unicode NFC, collapse whitespace and trim. Keep case, punctuation and page boundaries. Exact match requires every page. Similarity is 1 minus summed code-point Levenshtein distances divided by summed longer-page lengths. Text is scored independently of rendering.
- One fresh process per engine and document, six rotating execution orders, 180 s timeout per process. First pass captures pixels, process peak RSS before extraction and page text. Each of 7 timed trials reopens the in-memory input and renders all targets. Trials include page retrieval, lazy resource loads, canvas setup and RGBA readback. They exclude runtime initialization, input and output file transfers, text extraction, hashing and teardown. A changed target hash on any repeat disqualifies the timing. Timing medians are per document, then across documents. The combined median uses paired sums. Relative MAD is the median across documents of each document’s median absolute deviation divided by its median combined time.
- Each triplet waited for CPU use ≤25% over 0.5 s. Median pre-run load was 6.6%. Median system load during the triplets was 21.8% including the benchmark, with 4 above 50%. The win/tie/gap band is descriptive. Scheduling noise can exceed it even after waiting for a quiet start.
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

UTC 2026-12-14T00:43:18+00:00 to 2026-12-14T00:53:49+00:00.

```text
Results   e6859ff2a16a791f9bd3ec34030fb7599862f932c4a673113e9f48b76cf0d9ca
Controls  dee096f27d95130f6c89f2b6d506cc991f2031fa1949f55e91bd0ae4deb1d7e9
Outcomes  3ca8abbf19e52dd5bd50cb4a1a5fbb7f3a742cd6b37d4464d1d60bd4711cd73b
Manifest  21da9e13e32b92771eb55300ebbdac3648d051d8a50b92120a41ad03c05081ed
Native    f874092bf8c7a77e5ab36a903db46b536fc4b5916760d7bef2347afc3a5ed5f9
WASM      32a6c766eb86d8c210fb8706a78dd2bc8143316570d803cd1d61937deea0ec30
PDF.js    459e1217df43ab22096ec9dcf85c4bd580fc958b40b4ed4e1a4ff5d561e8fec8
Node      2d0458fa3dc95948f2101fa9ea0840321e14c117379f422ee4cec8bd802d08b2
Runner    1a0ed5a6e492f8e30df7999b27b3e649f6d32d2ccdd13f34917f24d4abb83a8e
```

</details>
