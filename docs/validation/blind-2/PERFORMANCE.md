# Five-reader SDK comparison and browser controls

Yinuo Xu · 2026-12-15

## Shading and colour

At the parent engine revision, Emscripten compiled both PDF shading units with -Oz. The [candidate](https://github.com/NoGod3524/EXReader/commit/c8f4c033a) uses -Os for gradients and -O2 for meshes. Native code is unchanged. Optimizing both files with -O3 produced 2,471,261 bytes, above the 2.35 MiB cap. The selected Emscripten 4.0.21 module is 2,462,659 bytes, 1,040,229 with Node Brotli defaults. No change to rendering limits or work accounting.

[Before](speed/before-node.json) · [Candidate](speed/after-node.json) · [Chrome](speed/after-chrome.json) · [Firefox](speed/after-firefox.json) · [Summary](speed/summary.json)

Each number is the median of per-document median open plus draw times in milliseconds, one capture followed by five trials. Controls use their own frozen widths. The 12 gradients are included in the 28 vector cases. The mesh and constant function each represent one file. The two runs on Windows 11, Intel Core Ultra 7 256V, used the same GCC 16.2.0 DLL, Node 26, canvas 1.0.13 and PDF.js 6.5.438. Desktop headers record the parent revision 9d4f0a394 because the candidate was measured before committing. The WASM hashes identify the actual modules (d4c0d675 before and 245585b4 after).

| Group | Native before → after | Node WASM before → after | Node PDF.js before → after |
| --- | ---: | ---: | ---: |
| Gradients | 2.26 → 2.02 | 3.39 → 3.06 | 4.68 → 4.55 |
| Vectors | 2.51 → 2.43 | 3.95 → 3.60 | 4.53 → 4.64 |
| CMYK mesh | 5.92 → 5.26 | 8.32 → 7.39 | 9.92 → 12.12 |
| Constant function | 1.26 → 2.44 | 0.39 → 0.89 | 5.90 → 10.42 |
| Colour | 1.61 → 1.91 | 2.62 → 2.93 | 2.85 → 3.06 |

The unchanged controls also moved substantially. The observed improvements on three groups cannot all be attributed to compiler settings. The constant and colour results got worse. No general speedup is established.

| Group | Chrome direct / Worker / PDF.js | Firefox direct / Worker / PDF.js |
| --- | ---: | ---: |
| Gradients | 3.11 / 3.45 / 10.72 | 3.09 / 3.56 / 10.59 |
| Vectors | 2.76 / 3.05 / 10.11 | 3.26 / 3.77 / 10.53 |
| CMYK mesh | 5.57 / 5.69 / 10.36 | 5.48 / 6.16 / 9.02 |
| Constant function | 0.37 / 0.72 / 14.91 | 0.54 / 0.88 / 14.10 |
| Colour | 2.36 / 2.95 / 16.44 | 2.68 / 4.28 / 20.03 |

Headless Chrome 159.0.8154.59 and Firefox 159.0 ran locally using Playwright Core 1.65.2. The SDK calls exclude user interface presentation. All 56 cases retained native and Node pixel and text hashes per engine. Browser direct and Worker hashes also matched baseline WASM. This is a stability check. It does not establish visual correctness against independent engines.

## Independent panel

[All attempts](panel.jsonl) · [Percentiles, failures and agreement](panel-summary.json)

The first two IDs in each category and split of the frozen manifest gave 40 PDFs and 595 pages. The split remained fixed. No targeted change used holdout results. At 640 px, EXReader in each runtime rejected three Standard security dictionaries and failed on one oversized image. Each reference completed all 40. Compare timings only within runtime groups on the 36 shared completions. Each process handles one document. Engine order rotates. The first pass captures pixels, the next two give a per-document median. Nearest ranks across documents make P99 the maximum. Timings exclude adapter setup, input I/O, extraction, hashing and display. Peak process RSS includes runtime overhead.

| Native SDK | Complete | First open through page 1 P50 ms | Warm open and draw all P50 / P95 / P99 ms | Median peak MiB |
| --- | ---: | ---: | ---: | ---: |
| EXReader | 36 | 21.49 | 199.17 / 794.13 / 1021.52 | 37.53 |
| PDFium | 40 | 39.89 | 126.34 / 487.58 / 566.46 | 48.01 |
| MuPDF | 40 | 58.05 | 127.40 / 515.56 / 540.81 | 66.04 |

| Node SDK | Complete | First open through page 1 P50 ms | Warm open and draw all P50 / P95 / P99 ms | Median peak MiB |
| --- | ---: | ---: | ---: | ---: |
| EXReader WASM | 36 | 81.60 | 220.15 / 1130.85 / 1288.52 | 92.21 |
| PDF.js | 40 | 205.58 | 592.33 / 2220.20 / 2322.01 | 153.08 |

Native was faster to the first page at P50 but slower over whole documents than both native references. WASM had lower warm percentiles than PDF.js, though first-page P95 was higher (512.08 vs 392.33 ms). Median WASM adapter initialization was 22.88 ms. Native and WASM agreed on all 36 complete raster sets and 37 normalized text sets. Mean SSIM was 0.9281 against PDFium (32 matching grids), 0.9607 against MuPDF (33), and 0.9908 for WASM against PDF.js (36). The larger [fidelity audit](FIDELITY.md) documents semantic and visual differences. The panel is too small to infer corpus-wide speed or recommend general replacement.

## Reproduction

Use the [manifest setup](PROTOCOL.md), [reference packages](FIDELITY.md) and [browser setup](../../../tools/hell_corpus/wild/README.md#browser-replay). Install node-win-x64@26.0.0 and @napi-rs/canvas@1.0.13 in WORK/node and a separate CONTROL/node. Use the same DLL and matching CMakeCache.txt in WORK/native. Use a clean output path for each run. Rebuild the baseline web files from a5bba1dfc with Emscripten 4.0.21. Use the checked-in candidate for the second run. For controls pass every entry of grid_report.controls() as a separate --only argument to both runners. Keep the standard 25% pre-run CPU ceiling.

~~~sh
python -B tools/hell_corpus/run_benchmark.py --work CONTROL --library DLL --out OUT/after-node.json SELECTION
node tools/hell_corpus/run_browsers.mjs --browser chrome --rounds 5 --work CONTROL --out OUT/after-chrome.json SELECTION
node tools/hell_corpus/run_browsers.mjs --browser firefox --rounds 5 --work CONTROL --out OUT/after-firefox.json SELECTION
python -B tools/hell_corpus/independent.py WORK OUT/panel.jsonl --manifest docs/validation/blind-2/manifest.json --per-group 2
python -B tools/hell_corpus/fresh_speed.py docs/validation/blind-2/speed
python -B tools/production_corpus/review.py --fresh
~~~

The last two commands replay the committed evidence. The first desktop command also needs a baseline run with the before-node.json output name.
