# Five-engine validation · 14 December 2026

This is a project-run comparison with independently implemented reference readers. No third party certified the results. **Do not recommend a general replacement.** The new set exposes systematic gaps in text mappings, engineering drawings and large images.

## Coverage

[Acquisition and split rules](blind/README.md) · [Frozen sources](blind/manifest.json) · [First run and four diagnostic checks](blind/NATIVE_FIRST.md) · [Entire native run](blind/native-all.jsonl) · [Five-engine raw records](panel.jsonl) · [Counts and latency distributions](panel-summary.json)

| Native | Inputs | Opened | First page | Complete raster sets | Pages rendered | Text calls completed |
|---|---:|---:|---:|---:|---:|---:|
| Diagnostic | 1,600 | 1,599 | 1,384 | 1,314 | 28,309 / 29,719 | 28,454 |
| Holdout | 400 | 400 | 354 | 335 | 6,168 / 6,526 | 6,218 |
| All | 2,000 | 1,999 | 1,738 | 1,649 | 34,477 / 36,245 | 34,672 |

These are separate first-page and all-page runs of the same build. No repair or retuning between them. A 24-page document with a rejected object stream index stays in the denominator. Of the 36,221 pages reached, 1,744 returned drawing errors. No worker crashes or timeouts were recorded in the census. Text calls may return empty strings. The extractable pages include 282,832 U+FFFD characters with one Liberation Sans fallback. Two pages rendered solid white. Neither successful calls nor nonwhite pixels prove correctness.

There were 1,020 page drawing errors for dictionary keys, 269 for ambiguous or missing ToUnicode ranges and 166 for codes outside those ranges. The diagnostic investigation identified extra def tokens in CMap metadata and competing one- and two-byte ranges. It does not establish one cause for every error in a class. Other failures include 55 unsupported large-image sample layouts, 53 large images without a single Flate filter and resource budget rejections. Keep the original limits. The full error inventory separates drawing from text.

The holdout is document-level with shared publishers and templates. Its results are now disclosed. Do not use its individual failures to tune a fix and continue to call it unseen. CJK here means Japanese PDFs. The textbook quota includes separate chapters. The large stratum starts at 30 pages.

## Paired panel

Two lowest lexical IDs per category and split gave 40 PDFs, 849 pages. Opened 40/40 with every engine. PDFium, MuPDF and PDF.js completed 40/40. EXReader Native and WASM each completed 31/40. No retest substitutions. The 31 complete common files support a paired SDK timing comparison only. Each process opened the same bytes, rasterized every page at 640 pixels wide on white, extracted text on trial zero and reopened twice. One worker at a time in rotating engine order. Process and disk caches were not flushed. Concurrent compilation and other test jobs introduce noise.

### Native SDK calls

| Engine | First trial open through page 1, median ms | Warm full P50 / P95 / P99 ms | First raster pass peak RSS median MiB |
|---|---:|---:|---:|
| EXReader | 22.05 | 316.67 / 3803.49 / 5565.96 | 36.66 |
| PDFium | 47.11 | 176.18 / 759.66 / 2560.09 | 48.45 |
| MuPDF | 62.35 | 200.67 / 1070.62 / 2213.73 | 66.25 |

The two reference engines have better completion and shorter warm document times in this sample. EXReader had a shorter median initial page call. Python reference bridges include conversion to RGBA via Pillow. Each engine retains its own font handling and annotation defaults.

### Web SDKs in Node

| Engine | First trial open through page 1, median ms | Warm full P50 / P95 / P99 ms | First raster pass peak RSS median MiB |
|---|---:|---:|---:|
| EXReader WASM | 90.47 | 340.08 / 4446.19 / 4771.36 | 94.77 |
| PDF.js | 213.65 | 914.02 / 4136.12 / 6450.01 | 162.32 |

WASM had lower medians and higher P95. These timings exclude file I/O, process startup, UI, hashing, extraction and initialization. RSS includes the runtime. Trial entries contain open, open through first raster and sum of all drawing calls in ms. Adapter initialization includes module loading and font preparation. Warm results use the median of two open-plus-draw totals per document then nearest ranks. P99 here is the maximum. Avoid projecting this small sample onto all 2,000 documents.

### Agreement

| Pair | Equal-grid documents | Mean 8×8 SSIM | RGB MAE | Text pairs | Normalized text similarity |
|---|---:|---:|---:|---:|---:|
| Native / PDFium | 28 | .9281 | 5.73 | 31 | .9844 |
| Native / MuPDF | 30 | .9671 | 3.42 | 31 | .9884 |
| PDFium / MuPDF | 37 | .9113 | 6.24 | 40 | .9886 |
| WASM / PDF.js | 31 | .9876 | 1.68 | 31 | .9949 |
| Native / WASM | 31 | 1 | 0 | 31 | 1 |

One document gets one vote. Geometry mismatches remain in the JSON and exclude that pair from visual averaging. The native reference readers disagreed with each other on three grids. NFC and collapsed whitespace precede edit distance. No engine serves as ground truth. Character selection geometry, exact search hits, steady RSS, browser transfer, Range, cancellation and new high-DPI fidelity are NOT VERIFIED by this panel.

## Reproduce

Use a Windows ASCII checkout and scratch directory. Build native from c82d84150d04888b2c7b07f9a26be5c3051587a8 into $d/native with Ninja, GCC 16.2.0 and CMake 4.4.2 Release, EXR_BUILD_DX_BINDINGS=ON. The checked-in WASM is unchanged. Native dependencies use cmake/deps.cmake pins. Headers in the raw files give the precise runner revisions, host, digests and package versions. Compiler provenance for third-party wheels and the prebuilt WASM is NOT VERIFIED. Use a dedicated test environment. MuPDF is a separate optional test process subject to its own licensing. No reference binaries or source are bundled with the SDK.

```powershell
python -m pip install --target "$d/benchdeps" pypdfium2==5.15.2 PyMuPDF==1.28.2 numpy==2.5.2 Pillow==12.3.0
$env:PYTHONPATH="$d/benchdeps"
npm install --prefix "$d/node" --no-audit --no-fund @napi-rs/canvas@1.0.13 node-win-x64@26.0.0
node tools/production_corpus/freeze.mjs "$d/corpus" replay
python -m zipfile -e showcase/pdfjs.zip "$d/node/build/pdfjs"
$engine='c82d84150d04888b2c7b07f9a26be5c3051587a8'
python -B tools/production_corpus/native_first.py $d "$d/first.jsonl" $engine
python -B tools/hell_corpus/independent.py $d "$d/panel.jsonl"
python -B tools/production_corpus/native_first.py $d "$d/all.jsonl" $engine --all-pages
python -B tools/production_corpus/review.py
```

Output files must be new. The last command reviews the checked-in all-page and panel evidence. The census uses three independent processes and a 30 second per-document deadline. The paired workers have 120 seconds per engine per file. No original documents, raster dumps or extracted book text are checked in.

For the original first-page runner use d9769a9b53b6e0a6247d8b5d248b36b36dab0400. For the full census use d947285c039fa6a327dee860184a0fed2257b609. The Windows runner had CRLF on its last line only in both runs. Git normalizes that final line to LF. For comparison with the raw header replace the final LF in the corresponding Git blob with CRLF. No document or library hash uses newline normalization.
