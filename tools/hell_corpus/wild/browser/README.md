# PDF performance in Chrome and Firefox

Headless Chrome 158.0.8127.108 and Firefox 159.0 ran on Intel(R) Core(TM) Ultra 7 256V (win32 10.0.26300 x64). Playwright 1.65.2 used the browser engines on a loopback origin. Both EXReader modes loaded the same WASM binary. PDF.js 6.5.438 used its own dedicated worker.

## Completion and repeatability

A complete render covers every expected page and requested tile on the warm-up pass. A complete text pass returns a string for every page, which may be empty. Stable files also finished every timed trial with unchanged raster and normalized text digests. The last two columns count files with differences across repeats.

| Set / browser / reader | Files | Full renders | Images | Text | Stable | Pixel changes | Text changes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [standard / Chrome](chrome-standard.json) / EXReader | 472 | 442 | 617 | 472 | 442 | 0 | 0 |
| [standard / Chrome](chrome-standard.json) / EXReader Worker | 472 | 442 | 617 | 472 | 442 | 0 | 0 |
| [standard / Chrome](chrome-standard.json) / PDF.js | 472 | 470 | 645 | 470 | 470 | 0 | 0 |
| [standard / Firefox](firefox-standard.json) / EXReader | 472 | 442 | 617 | 472 | 442 | 0 | 0 |
| [standard / Firefox](firefox-standard.json) / EXReader Worker | 472 | 442 | 617 | 472 | 442 | 0 | 0 |
| [standard / Firefox](firefox-standard.json) / PDF.js | 472 | 470 | 645 | 470 | 470 | 0 | 0 |
| [public / Chrome](chrome-public.json) / EXReader | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |
| [public / Chrome](chrome-public.json) / EXReader Worker | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |
| [public / Chrome](chrome-public.json) / PDF.js | 1000 | 999 | 13549 | 1000 | 862 | 137 | 0 |
| [public / Firefox](firefox-public.json) / EXReader | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |
| [public / Firefox](firefox-public.json) / EXReader Worker | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |
| [public / Firefox](firefox-public.json) / PDF.js | 1000 | 1000 | 13550 | 1000 | 1000 | 0 | 0 |

The standard suite has 644 pages and three extra tiles in 472 files. The two public cohorts cover 13,550 pages in 1,000 files. Files marked for expected rejection remain in the completion denominator.

## Paired latency in milliseconds

For each file the main value is the median of paired open plus full render time. The tables give each file equal weight. P95 uses nearest rank. Render per image and text per page divide each file's median by its own count before aggregation. The paired set is stable on all three readers in both browsers.

| Set / browser / reader | Paired files | Open | Render / image | Text / page | Open + render | P95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| standard / Chrome / EXReader | 440 | 0.090 | 2.870 | 0.070 | 3.125 | 23.450 |
| standard / Chrome / EXReader Worker | 440 | 0.265 | 2.775 | 0.220 | 3.520 | 24.695 |
| standard / Chrome / PDF.js | 440 | 0.500 | 12.670 | 0.420 | 13.110 | 37.670 |
| standard / Firefox / EXReader | 440 | 0.120 | 2.850 | 0.100 | 3.230 | 22.900 |
| standard / Firefox / EXReader Worker | 440 | 0.320 | 3.200 | 0.320 | 3.900 | 23.660 |
| standard / Firefox / PDF.js | 440 | 0.960 | 11.460 | 0.680 | 12.280 | 43.620 |
| public / Chrome / EXReader | 862 | 0.420 | 23.466 | 1.218 | 188.243 | 1,322.895 |
| public / Chrome / EXReader Worker | 862 | 0.952 | 24.007 | 1.289 | 196.170 | 1,374.925 |
| public / Chrome / PDF.js | 862 | 1.552 | 33.301 | 2.609 | 277.485 | 1,022.370 |
| public / Firefox / EXReader | 862 | 0.390 | 26.838 | 1.282 | 193.270 | 1,464.120 |
| public / Firefox / EXReader Worker | 862 | 0.880 | 27.435 | 1.467 | 193.020 | 1,444.860 |
| public / Firefox / PDF.js | 862 | 2.490 | 30.560 | 3.874 | 278.240 | 953.060 |

### Per-file comparisons with PDF.js

Each row counts files where the EXReader mode wins or loses by a factor greater than 1.10. Smaller differences are near ties. The ratio is the median of PDF.js time divided by EXReader time on each file with positive times. A ratio above 1 favours EXReader. All rows use the same stable set as the latency table.

| Set / browser / mode | Faster | Near tie | Slower | Median ratio |
| --- | ---: | ---: | ---: | ---: |
| standard / Chrome / EXReader | 345 | 22 | 73 | 4.327 |
| standard / Chrome / EXReader Worker | 343 | 17 | 80 | 3.973 |
| standard / Firefox / EXReader | 331 | 17 | 92 | 4.845 |
| standard / Firefox / EXReader Worker | 325 | 19 | 96 | 4.184 |
| public / Chrome / EXReader | 608 | 62 | 192 | 1.527 |
| public / Chrome / EXReader Worker | 606 | 55 | 201 | 1.502 |
| public / Firefox / EXReader | 564 | 32 | 266 | 1.536 |
| public / Firefox / EXReader Worker | 564 | 30 | 268 | 1.518 |

### Effect of repeat differences

The second comparison includes every file for which all six configurations finished all timed trials, including trials with different output digests. Comparing these medians with the stable subset shows the effect of excluding those files. Values are open plus render in milliseconds. A changed image or text page counts once even if it changed in several trials.

| Set / browser | Files | Images | EXReader | EXReader Worker | PDF.js | Changed images (direct / Worker / PDF.js) | Changed text pages (direct / Worker / PDF.js) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| standard / Chrome | 440 | 615 | 3.125 | 3.520 | 13.110 | 0 / 0 / 0 | 0 / 0 / 0 |
| standard / Firefox | 440 | 615 | 3.230 | 3.900 | 12.280 | 0 / 0 / 0 | 0 / 0 / 0 |
| public / Chrome | 999 | 13532 | 338.405 | 342.700 | 352.065 | 0 / 0 / 253 | 0 / 0 / 0 |
| public / Firefox | 999 | 13532 | 356.260 | 356.100 | 335.020 | 0 / 0 / 0 | 0 / 0 / 0 |

The stable set omits 137 fully timed public files, including 116 from `acl-modern`, 1 from `boj`, 20 from `irs`. The mix of source types changes substantially. To compare the same public workload across browsers, read the full-trial table as well as the stable results.

### Paint controls and public sources

Times are median open plus render per file, in milliseconds. The twelve gradients are included in the vector group. Each of the two listed individual shadings represents one file.

| Group | Files | Chrome / EXReader | Chrome / EXReader Worker | Chrome / PDF.js | Firefox / EXReader | Firefox / EXReader Worker | Firefox / PDF.js |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Axial and radial | 12 | 3.763 | 4.133 | 8.240 | 3.200 | 3.740 | 10.090 |
| Vectors and shadings | 28 | 3.627 | 3.800 | 8.373 | 3.310 | 3.760 | 10.180 |
| CMYK tensor mesh | 1 | 7.525 | 7.670 | 12.540 | 5.500 | 6.000 | 7.100 |
| Constant function | 1 | 1.965 | 2.335 | 13.970 | 2.380 | 2.800 | 11.320 |
| Colour controls | 8 | 2.667 | 2.720 | 19.172 | 2.710 | 3.460 | 15.880 |
| acl-archive | 200 | 403.750 | 414.510 | 599.315 | 435.470 | 432.140 | 600.870 |
| acl-modern | 83 | 631.345 | 620.495 | 608.795 | 690.100 | 702.840 | 532.860 |
| boj | 199 | 12.275 | 13.065 | 44.670 | 14.220 | 15.440 | 40.720 |
| court | 200 | 741.332 | 746.168 | 535.180 | 779.950 | 786.730 | 492.140 |
| irs | 180 | 44.903 | 44.337 | 79.572 | 53.040 | 53.800 | 74.680 |

## Raster and text parity

Equality compares whole-document SHA-256 values on the same inputs. Raster pairs require full coverage on both sides. Raster checks include the surface dimensions and slot. Text uses Unicode NFC and collapses whitespace. Browser canvas text and antialiasing can differ across PDF.js platforms.

| Set / comparison | Comparable rasters | Identical | Comparable texts | Identical |
| --- | ---: | ---: | ---: | ---: |
| standard / Chrome direct and Worker | 442 | 442 | 472 | 472 |
| standard / Chrome direct and Node WASM | 442 | 442 | 472 | 472 |
| standard / Firefox direct and Worker | 442 | 442 | 472 | 472 |
| standard / Firefox direct and Node WASM | 442 | 442 | 472 | 472 |
| standard / EXReader across browsers | 442 | 442 | 472 | 472 |
| standard / EXReader Worker across browsers | 442 | 442 | 472 | 472 |
| standard / PDF.js across browsers | 470 | 121 | 470 | 470 |
| public / Chrome direct and Worker | 1000 | 1000 | 1000 | 1000 |
| public / Firefox direct and Worker | 1000 | 1000 | 1000 | 1000 |
| public / EXReader across browsers | 1000 | 1000 | 1000 | 1000 |
| public / EXReader Worker across browsers | 1000 | 1000 | 1000 | 1000 |
| public / PDF.js across browsers | 999 | 0 | 1000 | 1000 |

## Native and Node cross-check

The [separate five-trial desktop run](node-standard.json) uses the pinned Node canvas backend. Its timers have a different process and graphics model from the browser timers. The shared timing set requires complete trials in Native, Node WASM and PDF.js.

| Reader | Opened | All targets | Text | Paired files | Median ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| native | 472 | 442 | 472 | 440 | 2.720 |
| wasm | 472 | 442 | 472 | 440 | 3.947 |
| pdfjs | 470 | 470 | 470 | 440 | 4.564 |

Outcome digest `3ca8abbf19e52dd5bd50cb4a1a5fbb7f3a742cd6b37d4464d1d60bd4711cd73b`.

### First-table recovery

The [initial run](node-before-recovery.json) missed `recovery-damaged/xref-cut`. The page and content objects were complete. The file ends inside the first classic cross-reference table. Read-only recovery now recognizes a zero-based table prefix beginning with the free entry, discards its offsets and rebuilds the index from the objects. A torn incremental revision still falls back to the last complete one. Editing requires the original writer checks. The two runs share commit `c8cd3f703` as the base revision. The second run identifies the repaired working tree by its executable and module digests.

| Reader | Regular complete | Regular files | Expected rejections rendered | Rejection cases |
| --- | ---: | ---: | ---: | ---: |
| native | 442 | 442 | 0 | 30 |
| wasm | 442 | 442 | 0 | 30 |
| pdfjs | 440 | 442 | 30 | 30 |

## Failures and variable outputs

Rows name files that could not enter the paired set. Each label identifies a browser and reader. An alpha failure means the white-background readback had at least one non-opaque pixel. Errors use zero-based slots. Repeat changes list one-based slots, with the optional tile after all pages. Standard cases tagged for expected rejection are marked.

| Case | Expected rejection | Reader and reason |
| --- | ---: | ---: |
| `recovery-damaged/objects-only` |  | Chrome PDF.js (open) / Firefox PDF.js (open) |
| `recovery-damaged/xref-cut` |  | Chrome PDF.js (open) / Firefox PDF.js (open) |
| `real-samples/mixed-rgb-nonisolated` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-15` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-16` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-19` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-20` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-23` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-24` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-27` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-28` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-31` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-32` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-35` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-36` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-37` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-38` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-39` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-40` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-41` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-42` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-43` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-44` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-45` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-46` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-47` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-48` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-49` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-50` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-51` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-56` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `real-samples/shading-function-57` | yes | Chrome EXReader (render) / Chrome EXReader Worker (render) / Firefox EXReader (render) / Firefox EXReader Worker (render) |
| `acl-modern/2023.acl-long.608` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.805` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.92` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.1` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.355` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.592` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.612` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.713` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.642` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.784` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.883` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.285` |  | Chrome PDF.js (variable pixels) |
| `irs/f1065sk3` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.688` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.225` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.94` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.494` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.357` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.483` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.635` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.705` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.653` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.765` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.130` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.316` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.399` |  | Chrome PDF.js (variable pixels) |
| `irs/fw3pr` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.165` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.367` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.707` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.298` |  | Chrome PDF.js (variable pixels) |
| `irs/f8966` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.218` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.446` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.687` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.667` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.514` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.803` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.471` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.631` |  | Chrome PDF.js (variable pixels) |
| `irs/fw2vi` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.370` |  | Chrome PDF.js (variable pixels) |
| `irs/f1040sfs` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.397` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.474` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.44` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.373` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.240` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.103` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.741` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.140` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.463` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.234` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.36` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.419` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.565` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.835` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.810` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.338` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.834` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.362` |  | Chrome PDF.js (variable pixels) |
| `irs/f1120fm3` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.136` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.166` |  | Chrome PDF.js (variable pixels) |
| `irs/f1065` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.764` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.904` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.607` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.676` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.134` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.798` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.908` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.378` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.149` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.405` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.369` |  | Chrome PDF.js (variable pixels) |
| `irs/f990sh` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.735` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.328` |  | Chrome PDF.js (variable pixels) |
| `irs/fss4` |  | Chrome PDF.js (variable pixels) |
| `irs/f3468` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.406` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.62` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.473` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.609` |  | Chrome PDF.js (alpha) |
| `acl-modern/2023.acl-long.9` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.451` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.848` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.775` |  | Chrome PDF.js (variable pixels) |
| `irs/f5227` |  | Chrome PDF.js (variable pixels) |
| `irs/f433b` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.600` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.725` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.156` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.41` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.118` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.365` |  | Chrome PDF.js (variable pixels) |
| `irs/f8802` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.412` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.597` |  | Chrome PDF.js (variable pixels) |
| `irs/f8854` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.113` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.417` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.65` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.28` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.224` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.11` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.875` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.862` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.377` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.38` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.339` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.659` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.860` |  | Chrome PDF.js (variable pixels) |
| `irs/f720` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.349` |  | Chrome PDF.js (variable pixels) |
| `irs/f1118` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.868` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.104` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.389` |  | Chrome PDF.js (variable pixels) |
| `irs/f1120ssk` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.91` |  | Chrome PDF.js (variable pixels) |
| `irs/f1040sp` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.630` |  | Chrome PDF.js (variable pixels) |
| `boj/k160921b` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.201` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.191` |  | Chrome PDF.js (variable pixels) |
| `irs/f8879f` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.843` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.651` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.785` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.645` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.663` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.211` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.199` |  | Chrome PDF.js (variable pixels) |
| `irs/fw2` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.179` |  | Chrome PDF.js (variable pixels) |
| `acl-modern/2023.acl-long.393` |  | Chrome PDF.js (variable pixels) |

### White-background recheck

PDF.js returned non-opaque pixels on page 15 of `acl-modern/2023.acl-long.609` in Chrome. That page failed the mandatory white-background check. The same failure recurred on the capture pass of all five separate Chrome launches ([1](chrome-recheck.json), [2](chrome-alpha-2.json), [3](chrome-alpha-3.json), [4](chrome-alpha-4.json), [5](chrome-alpha-5.json)). PDF.js therefore has no timed Chrome trials for this file. In the [Firefox recheck](firefox-recheck.json) all three readers completed all 18 pages, including five timed trials. Both EXReader modes also completed all Chrome rechecks. The original series and its denominators are unchanged.

## Host load

Each JSON row includes CPU use over the whole browser triplet, including hashes. The runs use ordinary desktop scheduling. Load and timer precision can affect small differences.

| Browser and suite | Median CPU % | Min clock tick (µs) | Page starts |
| --- | ---: | ---: | ---: |
| Chrome / standard | 22.575 | 5 | 12 |
| Chrome / public | 25.980 | 5 | 25 |
| Firefox / standard | 36.625 | 20 | 12 |
| Firefox / public | 25.890 | 20 | 25 |

## Method

Every document gets one untimed pass and then five trials on the standard corpus or three on the public corpus. A trial reopens the in-memory bytes and requests all pages, then all text. The first engine rotates by file and by trial. Only one engine is timed at once. The browser opens a fresh page and readers every 40 documents. Engine startup, PDF download, digest verification and close are outside the timer. Times include any worker messages, caller-preserving input copies, rendering and RGBA readback. A browser timer can report zero for a very short operation. The startup records include clock precision.

EXReader uses the bundled Liberation Sans fallback and the same full-page and tile targets as the desktop suite. PDF.js disables system fonts and uses its pinned worker, CMaps, standard fonts, ICC tables and WASM decoders. A local server supplies assets. The tests check the input digests both before serving and after download. Raw PDFs, pixels and extracted strings stay local.

## Reproduction

See [the browser runner instructions](../README.md#browser-replay). Regenerate this document with `python -B tools/hell_corpus/browser_report.py --out build/browser.md`.
