# Integrated PDF validation

Build `f9f6fdc11293127ab84e20711543e74b3bb9e149` completed all 13,550 pages of 1,000 public PDFs. Native, Node WASM and both direct and Worker views in Chrome and Firefox returned identical complete raster sets and normalized text digests. The checks compare readers with the same Liberation Sans fallback. An empty text result is allowed. See the [separate Unicode audit](../unicode/compose.md) for raw text with additional fonts.

The [standard run](node-standard.json) covers 472 inputs, 644 pages and three tiles. EXReader rendered 442 files completely. All 30 other files are tagged for expected rejection in the input manifest. The tables retain these inputs.

The desktop used Intel(R) Core(TM) Ultra 7 256V, Node v26.0.0 and @napi-rs/canvas 1.0.13. Playwright 1.65.2 ran headless Chrome 158.0.8127.108 and Firefox 159.0 on the same computer. PDF.js 6.5.438 used its own browser worker. The desktop comparison uses the same Release configuration with AVIF disabled as the earlier benchmark. The Windows showcase ships the default codecs.

## Public page coverage

[Replay data](public.json) · [Original page sets](../full/README.md) · [Scan comparison](../full/visual.md)

Each file has equal weight in the SSIM and mean absolute RGB error columns. The reference is Node PDF.js. The all-page capture checks every page with no timing rounds. The last column counts nonempty documents with identical normalized strings.

| Cohort | Files | Pages | EXReader white pages | PDF.js white pages | SSIM | RGB error (0–255) | Text similarity | Exact nonempty text |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First | 500 | 6,729 | 2 | 2 | 0.9930 | 1.50 | 99.36% | 101/500 |
| Second | 500 | 6,821 | 2 | 2 | 0.9931 | 1.51 | 99.38% | 101/500 |

## Paint controls

[Previous desktop run](../gradient-after.json) · [Desktop](node-controls.json) · [Chrome](chrome-controls.json) · [Firefox](firefox-controls.json)

The 56 controls use one warm-up and five timed trials. Each table reports the median across files of the median paired open plus render time, in milliseconds. Lower is faster. The 12 ramps and two patterns also count in the 28 vectors. The eight colour cases use the [earlier ICC run](../speed/icc-after.json) as their baseline. The mesh and constant function entries each cover one file. The constant case uses a Type 1 shading with a constant result.

| Group | Files | Native before | Native now | Node WASM before | Node WASM now | Node PDF.js before | Node PDF.js now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Axial and radial | 12 | 10.41 | 1.47 | 11.75 | 2.43 | 3.29 | 2.55 |
| Vectors and shadings | 28 | 7.84 | 1.77 | 9.36 | 2.79 | 3.44 | 2.73 |
| CMYK mesh | 1 | 38.86 | 3.65 | 49.97 | 5.48 | 7.92 | 6.09 |
| Constant function | 1 | 15.87 | 1.35 | 17.66 | 0.40 | 4.84 | 4.15 |
| Patterns | 2 | 42.64 | 2.54 | 30.54 | 4.43 | 3.76 | 3.34 |
| Colour controls | 8 | 1.96 | 1.43 | 2.85 | 1.79 | 2.10 | 1.85 |

| Group | Chrome | Chrome Worker | Chrome PDF.js | Firefox | Firefox Worker | Firefox PDF.js |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Axial and radial | 1.92 | 2.01 | 11.81 | 2.14 | 2.84 | 11.55 |
| Vectors and shadings | 1.89 | 2.12 | 11.68 | 2.14 | 2.79 | 11.97 |
| CMYK mesh | 3.25 | 3.44 | 12.98 | 2.94 | 3.18 | 13.36 |
| Constant function | 0.36 | 0.58 | 15.35 | 0.40 | 0.56 | 14.84 |
| Patterns | 2.81 | 3.21 | 7.91 | 3.11 | 3.37 | 11.37 |
| Colour controls | 1.33 | 1.86 | 22.31 | 1.79 | 2.11 | 13.24 |

All 56 controls matched the image and normalized text digests of the [previous reader](../speed/reader-node.json) and the full standard run. The older [CMYK patch comparison](../speed/README.md#rendering-checks) documents the small raster change between the gradient baseline and that reader.

Each desktop engine starts a fresh process per document. Pre-trial CPU use ranged from 2.34% to 16.47% under the 25% limit. Browser runs rotate the engine order. Prefer within-run comparisons. Power state and host load were not fixed. The unchanged PDF.js reference also shows substantial timing differences across runs.

### Desktop repeatability

The [five-trial run](node-standard.json) and [seven-trial run](../../baseline.json) each covered all 472 files. Both produced the same page and text hashes, coverage and comparison scores. The table shows the same groups as the 56-file study, measured again in the two complete runs. Each column gives the median open plus render time in milliseconds.

| Group | Native ×5 | Native ×7 | WASM ×5 | WASM ×7 | PDF.js ×5 | PDF.js ×7 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Axial and radial | 1.59 | 1.51 | 2.60 | 2.29 | 2.63 | 2.30 |
| Vectors and shadings | 1.83 | 1.81 | 2.60 | 2.66 | 2.63 | 2.31 |
| CMYK mesh | 3.82 | 4.89 | 5.45 | 5.72 | 6.14 | 8.70 |
| Constant function | 1.26 | 1.56 | 0.37 | 0.40 | 3.87 | 5.16 |
| Patterns | 2.53 | 2.65 | 3.92 | 3.19 | 3.32 | 3.31 |
| Colour controls | 1.27 | 1.47 | 1.52 | 1.92 | 2.15 | 2.16 |

The vector group includes the axial and radial cases. Compare each engine with PDF.js in the same session. Variations between sessions also affect the reference engine.

### Display colour and magnification

The final pass reuses completely opaque rows with identical sample positions and skips invisible source colours under matching nearest-neighbour masks. A path outside a CMYK group can use the document’s CMYK display transform without preparing a reverse conversion. The [image tests](../../../../tests/check_pdf_gradients.py) include 96 image and ink cases captured before this change.

Page 15 of [2023.acl-long.92](https://aclanthology.org/2023.acl-long.92.pdf) failed a full-page preview during integration. It reuses CMYK images through text clips. The image cache now reuses direct colour defaults within a resolved resource dictionary. It includes soft-mask coverage in the matte conversion key. Rasterization limits sampling to the clip bounds. Partial tiles can skip image decoding outside the visible area.

The [tile check](../../check_display_tiles.mjs) compares a 640-pixel preview and two tile grids with native reference hashes. The grids cover full pages at widths of 840, 1,200 and 2,000 pixels and a 1,279 × 1,197 pixel region at width 6,000. The grids overlap the same region at different boundaries to expose seams. The ordinary full-page run remains independent of this check.

The [five-trial](prior/node-standard.json) and [seven-trial](prior/node-seven.json) runs of `ddacfde8d` produced the same outcomes as the final five-trial run across all 472 inputs. The table compares the eight colour controls from the separate five-trial sessions. All times are in milliseconds. Both PDF.js columns use the same reference package. The mixed workload includes two images, a solid fill, four ICC rendering-intent cases and one soft mask with a matte.

| Environment | Mode | Earlier | Current | PDF.js earlier | PDF.js current |
| --- | ---: | ---: | ---: | ---: | ---: |
| [Desktop](prior/node-controls.json) | Native | 4.57 | 1.43 | 6.41 | 1.85 |
| [Desktop](prior/node-controls.json) | WASM | 7.07 | 1.79 | 6.41 | 1.85 |
| [Chrome](prior/chrome-controls.json) | Direct | 5.59 | 1.33 | 29.50 | 22.31 |
| [Chrome](prior/chrome-controls.json) | Worker | 6.86 | 1.86 | 29.50 | 22.31 |
| [Firefox](prior/firefox-controls.json) | Direct | 6.13 | 1.79 | 23.86 | 13.24 |
| [Firefox](prior/firefox-controls.json) | Worker | 6.90 | 2.11 | 23.86 | 13.24 |

## Full browser runs

Each browser runs every page once for capture, then five measured trials on the standard set and three on the public set. Complete images and page text must match the initial digests on every repeat to count as stable. The last two columns count files with a difference across repeats.

| Input and browser | Reader | Files | Full renders | Images | Full text passes | Stable | Pixel changes | Text changes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [standard / Chrome](chrome-standard.json) | EXReader | 472 | 442 | 617 | 472 | 442 | 0 | 0 |
| [standard / Chrome](chrome-standard.json) | EXReader Worker | 472 | 442 | 617 | 472 | 442 | 0 | 0 |
| [standard / Chrome](chrome-standard.json) | PDF.js | 472 | 470 | 645 | 470 | 470 | 0 | 0 |
| [standard / Firefox](firefox-standard.json) | EXReader | 472 | 442 | 617 | 472 | 442 | 0 | 0 |
| [standard / Firefox](firefox-standard.json) | EXReader Worker | 472 | 442 | 617 | 472 | 442 | 0 | 0 |
| [standard / Firefox](firefox-standard.json) | PDF.js | 472 | 470 | 645 | 470 | 470 | 0 | 0 |
| [public / Chrome](chrome-public.json) | EXReader | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |
| [public / Chrome](chrome-public.json) | EXReader Worker | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |
| [public / Chrome](chrome-public.json) | PDF.js | 1000 | 999 | 13549 | 1000 | 858 | 141 | 0 |
| [public / Firefox](firefox-public.json) | EXReader | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |
| [public / Firefox](firefox-public.json) | EXReader Worker | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |
| [public / Firefox](firefox-public.json) | PDF.js | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |

The paired subset is stable on all three modes in both browsers. Times are medians of per-file open plus full render times in milliseconds. Each ratio is the median of the per-file PDF.js time divided by the EXReader time. Ratios above one favour EXReader. The faster and slower counts use a symmetric factor of 1.10.

| Set | Browser | Paired files | Mode | EXReader ms | PDF.js ms | Median ratio | Faster | Near tie | Slower |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| standard | Chrome | 440 | EXReader | 2.19 | 12.98 | 6.640× | 364 | 14 | 62 |
| standard | Chrome | 440 | EXReader Worker | 2.52 | 12.98 | 5.807× | 363 | 14 | 63 |
| standard | Firefox | 440 | EXReader | 2.48 | 12.92 | 7.275× | 369 | 7 | 64 |
| standard | Firefox | 440 | EXReader Worker | 2.84 | 12.92 | 6.373× | 360 | 13 | 67 |
| public | Chrome | 858 | EXReader | 121.78 | 279.90 | 2.382× | 854 | 1 | 3 |
| public | Chrome | 858 | EXReader Worker | 120.55 | 279.90 | 2.394× | 854 | 1 | 3 |
| public | Firefox | 858 | EXReader | 124.77 | 289.05 | 2.415× | 852 | 3 | 3 |
| public | Firefox | 858 | EXReader Worker | 128.48 | 289.05 | 2.326× | 853 | 2 | 3 |

### All completed public trials

This comparison retains files with variable results when all six browser configurations completed every timed trial. Files with failed trials remain in the coverage table above. Medians and nearest-rank P95 cover whole documents, including open and render, in milliseconds. Source rows separate recurring templates and long documents from the overall result.

| Browser | Source | Files | Pages | Direct | Worker | PDF.js | P95 direct | P95 Worker | P95 PDF.js |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Chrome | All | 999 | 13,532 | 180.41 | 180.54 | 357.30 | 689.49 | 683.72 | 1097.33 |
| Chrome | acl-archive | 200 | 1,404 | 258.02 | 252.77 | 587.62 | 327.51 | 321.31 | 736.91 |
| Chrome | acl-modern | 199 | 3,590 | 366.98 | 361.60 | 673.71 | 976.88 | 941.91 | 1694.47 |
| Chrome | boj | 200 | 440 | 12.06 | 12.34 | 45.06 | 47.01 | 48.34 | 151.53 |
| Chrome | court | 200 | 7,388 | 316.86 | 304.76 | 536.08 | 1133.78 | 1089.38 | 1636.92 |
| Chrome | irs | 200 | 710 | 28.92 | 28.41 | 86.00 | 162.54 | 162.91 | 446.94 |
| Firefox | All | 999 | 13,532 | 185.22 | 193.18 | 336.26 | 730.10 | 744.90 | 1093.60 |
| Firefox | acl-archive | 200 | 1,404 | 244.91 | 246.33 | 607.19 | 339.60 | 328.96 | 858.48 |
| Firefox | acl-modern | 199 | 3,590 | 371.48 | 377.02 | 560.28 | 1010.96 | 947.42 | 1439.72 |
| Firefox | boj | 200 | 440 | 12.34 | 12.91 | 40.73 | 47.74 | 50.28 | 114.40 |
| Firefox | court | 200 | 7,388 | 320.27 | 320.99 | 487.92 | 1085.86 | 1131.56 | 1483.54 |
| Firefox | irs | 200 | 710 | 29.93 | 31.58 | 75.56 | 155.34 | 163.52 | 352.36 |

The following cases lacked a complete set of timed trials. An alpha failure means the white-background capture contained non-opaque pixels. Page numbers start at one.

| Browser | Reader | File | Stage | Page |
| --- | ---: | ---: | ---: | ---: |
| Chrome | PDF.js | `acl-modern/2023.acl-long.609` | alpha | 15 |

Only one engine runs at a time. The order rotates between files and trials. The timer includes reopening the in-memory file, Worker communication and RGBA readback. It excludes downloads, engine initialization, text extraction and hashing. Each page context serves up to 40 files. The JSON includes text timings, CPU usage for each triplet and the specific pages with changed digests. See the [earlier browser measurements](../browser/README.md) for a previous reader build.

## Text, forms and signatures

Every [audit](audits.json) reproduced the earlier recorded results with the same final Native and WASM binaries used in the tables above. The raw UTF-8 comparison covers each page before normalization. Each pair of implementations returned identical bytes for each [font configuration](../unicode/compose.md). Applications supply the fonts.

| Reference set | Files | Pages | Files with U+FFFD | Pages with U+FFFD | U+FFFD | NUL |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Liberation Sans | 1,000 | 13,550 | 16 | 24 | 811 | 2 |
| Five reference faces | 1,000 | 13,550 | 4 | 6 | 74 | 2 |
| Seven reference faces | 1,000 | 13,550 | 3 | 3 | 41 | 0 |

The [catalog](../forms/authenticated.json) covers 1,000 documents, including 186 encrypted files with an empty password. EXReader found 204 layers across 191 documents. The [XFA comparison](../forms/layout.json) covered 200 IRS files and 33,297 hybrid widgets. Dynamic comparisons cover page and control counts. Of the recorded calculations, 27 produced values and 2,383 lacked inputs in two blank forms.

An independent [signature set](../forms/verified-signatures.json) contains 12 files. The verifier checked signatures on the recorded revisions (10 current and 12 earlier) plus 1 document timestamp. See the [test conditions](../forms/README.md) for the certificate policy and coverage of later edits.

## Reproduction

- The Native library SHA-256 is `f874092bf8c7a77e5ab36a903db46b536fc4b5916760d7bef2347afc3a5ed5f9`.
- The WASM SHA-256 is `32a6c766eb86d8c210fb8706a78dd2bc8143316570d803cd1d61937deea0ec30`.
- Run `python -B tools/hell_corpus/integration_report.py --check` to reconstruct both cohorts, verify the input plans, reader identities, timings, outcomes and six-way parity, then compare the tables to this file. It needs only the checkout and Python.
- Keep the five measurements under `prior/` for comparison with the previous display implementation. Both standard runs cover identical manifests and compare outcomes without timings or peak memory.
- Follow the [input and runtime setup](../README.md). Use `run_benchmark.py` for the full standard set and the controls with five rounds and `--idle-percent 25`. Repeat the standard set with seven rounds and pass that record to `integration_report.py --baseline FILE`. Use `run_browsers.mjs` for each browser with `--suite standard --rounds 5` and `--suite public --rounds 3`. Pass the control files’ `run.selection` values as repeated `--only` options for the separate five-round standard controls.
- Run `wild_compare.py --scope all` on both manifests. Pass those two outputs in order to `integration_report.py --capture FIRST SECOND --audits AUDITS --folder DIR`, alongside the desktop and browser JSON files with the same names as here. The public data stores the build identity, resource measurements and output changes relative to the two original all-page runs. Run `node tools/hell_corpus/check_display_tiles.mjs build/wild` with the downloaded files to replay the separate comparison of CMYK tiles. The verifier requires a lossless reconstruction of every measured field.
- Under `AUDITS`, save the six [raw text](../unicode/compose.md) and three [form and signature](../forms/README.md) checks at the relative paths in [audits.json](audits.json). The capture compares every result after substituting the two new binary hashes in the earlier studies. Each SHA-256 covers the complete measured object serialized as compact JSON with sorted keys and ASCII escapes.
