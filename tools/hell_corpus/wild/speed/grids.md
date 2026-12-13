# Two-input functions and CMYK transparency groups

The [browser series](../browser/README.md) identified additional slow cases. These twenty files were selected after inspection. The numbers describe this workload only.

## Paired timings

Each cell gives the median before → after in milliseconds. Each file contributes one median of five paired open and render trials following a warm-up. The last two rows of each group are controls. The desktop row uses Native, Node WASM and the pinned Node PDF.js canvas backend. Browser rows use direct WASM, a dedicated EXReader Worker and PDF.js with its dedicated worker.

| Runtime | Group | Files | Native or direct WASM | Node WASM or Worker | PDF.js |
| --- | ---: | ---: | ---: | ---: | ---: |
| Desktop | Calculator | 8 | 18.92 → 2.70 | 15.31 → 4.93 | 4.66 → 4.64 |
| Desktop | Sampled function | 1 | 28.59 → 3.72 | 30.83 → 8.76 | 4.48 → 4.10 |
| Desktop | CMYK disks | 9 | 23.56 → 3.72 | 22.83 → 5.41 | 3.18 → 3.15 |
| Desktop | Constant function | 1 | 1.30 → 1.20 | 1.65 → 1.72 | 4.62 → 4.14 |
| Desktop | CMYK mesh | 1 | 4.70 → 5.31 | 8.26 → 8.84 | 7.61 → 6.15 |
| Chrome | Calculator | 8 | 14.98 → 4.83 | 14.88 → 5.13 | 16.72 → 10.73 |
| Chrome | Sampled function | 1 | 29.85 → 6.42 | 30.27 → 7.00 | 18.25 → 9.53 |
| Chrome | CMYK disks | 9 | 26.96 → 4.66 | 27.52 → 5.26 | 6.08 → 9.76 |
| Chrome | Constant function | 1 | 1.20 → 1.35 | 1.32 → 1.53 | 14.78 → 14.14 |
| Chrome | CMYK mesh | 1 | 5.38 → 5.31 | 5.58 → 5.44 | 9.93 → 10.47 |
| Firefox | Calculator | 8 | 18.55 → 5.45 | 18.92 → 5.71 | 5.69 → 8.74 |
| Firefox | Sampled function | 1 | 34.64 → 8.18 | 35.02 → 8.80 | 3.26 → 5.14 |
| Firefox | CMYK disks | 9 | 38.44 → 6.22 | 38.10 → 7.70 | 5.26 → 8.38 |
| Firefox | Constant function | 1 | 1.42 → 1.80 | 1.70 → 2.04 | 12.40 → 12.98 |
| Firefox | CMYK mesh | 1 | 5.90 → 7.20 | 6.40 → 8.08 | 6.92 → 8.20 |

## What is cached

- A two-input calculator can reuse its diagonal only if every intermediate value depends on one axis at most. Mixed axes, branches and computed stack operations use the full evaluator. The same 512 × 512 texels are painted and charged to the original work budget.
- Small bilinear tables unpack samples once. Horizontal positions are prepared once for the whole grid. The four corners accumulate in the original order to retain byte rounding.
- A constant CMYK disk can share one composite over a full row with identical isolated backdrop values. The fast path bounds transform error and checks that interpolation error cannot move any of the four ink values into a different float rounding interval. Partial coverage, masks, knockout, tracked shapes and nonuniform rows retain scalar composition.

## Checks and reproduction

For both builds, the hashes for every EXReader image and normalized text agree with the full [desktop reference](../browser/node-standard.json) in all six EXReader modes. PDF.js repeated its own results within each runtime. The additional generated checks in [check_pdf_gradients.py](../../../../tests/check_pdf_gradients.py) include 56 new grids and disks, including rotated matrices, different sample widths and nonuniform backdrops.

Use [the browser setup](../README.md#browser-replay) to run both five-trial commands with the same selected IDs. Get the selection with <code>python -B tools/hell_corpus/grid_report.py --selection</code>. Rebuild these tables with <code>python -B tools/hell_corpus/grid_report.py</code>.

- Before · [node](grid-before-node.json) · [chrome](grid-before-chrome.json) · [firefox](grid-before-firefox.json)
- After · [node](grid-after-node.json) · [chrome](grid-after-chrome.json) · [firefox](grid-after-firefox.json)
