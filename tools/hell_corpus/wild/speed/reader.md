# Paint timings after reader integration

The release build from the [full replay](../full/replay.json) ran 56 controls from the standard suite. Each file had a warm-up and five timed trials in each runtime. The table reports median paired open and render time in milliseconds. Each file has equal weight. The 12 gradient cases are included in the 28 vector cases. Rows with one case measure only that example. Text extraction and output hashing run outside the timer.

[Desktop trials](reader-node.json) · [Chrome trials](reader-chrome.json) · [Firefox trials](reader-firefox.json) · [Earlier before and after timings](README.md)

## Desktop changes since the holdout repairs

The [post-holdout controls](../gradient-after.json) and [earlier colour run](icc-before.json) share 38 files with this run. They used the same host, compiler, Node runtime, canvas backend, PDF.js package and five-trial method. The reader and its Web bindings have changed. The first four rows compare against the [holdout study](../../../../docs/validation/PDFJS_FULL_AND_HOLDOUT.md#gradient-sampling-after-the-holdout-repairs). The fifth compares against the separate colour run. Each cell shows the earlier and current medians in milliseconds. The two PDF.js timings show how much the same reference varied between runs.

| Group | Files | Native | Node WASM | Node PDF.js |
| --- | ---: | ---: | ---: | ---: |
| Axial and radial | 12 | 10.41 → 2.46 | 11.75 → 4.52 | 3.29 → 2.59 |
| Vectors and shadings | 28 | 7.84 → 2.85 | 9.36 → 3.95 | 3.44 → 2.67 |
| CMYK tensor mesh | 1 | 38.86 → 4.88 | 49.97 → 8.84 | 7.92 → 6.20 |
| Constant function | 1 | 15.87 → 1.45 | 17.66 → 1.68 | 4.84 → 4.99 |
| Colour controls | 8 | 2.85 → 1.85 | 4.21 → 2.58 | 2.10 → 1.81 |

All 38 text hashes and all PDF.js images matched the earlier runs. The CMYK tensor mesh was the only EXReader image that changed. The [patch comparison](README.md#rendering-checks) quantifies that change.

## Native and Node


| Group | Files | Native | Node WASM | Node PDF.js |
| --- | ---: | ---: | ---: | ---: |
| Axial and radial | 12 | 2.46 | 4.52 | 2.59 |
| Vectors and shadings | 28 | 2.85 | 3.95 | 2.67 |
| CMYK tensor mesh | 1 | 4.88 | 8.84 | 6.20 |
| Constant function | 1 | 1.45 | 1.68 | 4.99 |
| Colour controls | 8 | 1.85 | 2.58 | 1.81 |
| Calculator | 8 | 2.65 | 5.00 | 4.55 |
| Sampled function | 1 | 3.86 | 8.85 | 4.07 |
| CMYK disks | 9 | 3.76 | 5.18 | 3.15 |

## Chrome 158.0.8127.108


| Group | Files | Direct WASM | EXReader Worker | PDF.js |
| --- | ---: | ---: | ---: | ---: |
| Axial and radial | 12 | 4.83 | 4.96 | 9.22 |
| Vectors and shadings | 28 | 4.00 | 4.42 | 9.36 |
| CMYK tensor mesh | 1 | 5.35 | 5.67 | 9.09 |
| Constant function | 1 | 1.19 | 1.36 | 14.38 |
| Colour controls | 8 | 2.33 | 2.71 | 20.80 |
| Calculator | 8 | 3.58 | 3.82 | 12.79 |
| Sampled function | 1 | 5.71 | 6.00 | 10.04 |
| CMYK disks | 9 | 3.62 | 3.94 | 10.18 |

## Firefox 159.0


| Group | Files | Direct WASM | EXReader Worker | PDF.js |
| --- | ---: | ---: | ---: | ---: |
| Axial and radial | 12 | 3.88 | 4.56 | 9.24 |
| Vectors and shadings | 28 | 3.88 | 4.47 | 10.08 |
| CMYK tensor mesh | 1 | 6.40 | 7.06 | 8.66 |
| Constant function | 1 | 1.52 | 1.76 | 13.54 |
| Colour controls | 8 | 2.72 | 2.92 | 12.59 |
| Calculator | 8 | 4.31 | 4.76 | 10.30 |
| Sampled function | 1 | 6.60 | 7.08 | 7.34 |
| CMYK disks | 9 | 4.16 | 4.46 | 10.84 |

## Verification and reproduction

The accepted runs have identical EXReader raster and normalized text hashes in all six modes and the [desktop reference](../browser/node-standard.json). Each browser also reproduced its PDF.js warm-up results across all trials. These controls measure specific paint paths. See the [1,000-document study](../browser/README.md) for a broader workload.

Use the [benchmark setup](../README.md#browser-replay) and supply the same selection from <code>python -B tools/hell_corpus/grid_report.py --reader --selection</code> to <code>run_benchmark.py</code> and both standard <code>run_browsers.mjs</code> commands. Use five rounds and the 25% desktop idle threshold. Save the three JSON outputs as <code>reader-node.json</code>, <code>reader-chrome.json</code> and <code>reader-firefox.json</code>. For a fresh build, generate <code>replay.json</code> and <code>irs-forms.json</code> in the same folder using the [all-page instructions](../README.md#integrated-replay). Verify both cohort builds and regenerate the table with <code>python -B tools/hell_corpus/grid_report.py --reader --folder build/wild --replay-dir build/wild</code>. To verify the published data offline, use <code>python -B tools/hell_corpus/grid_report.py --reader</code>.
