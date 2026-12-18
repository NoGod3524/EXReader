# Five-reader SDK comparison and browser controls

Yinuo Xu · 2026-12-15

## Complete 2,000-document comparison · 2026-12-18 UTC

The [complete whole-corpus comparison](whole-20261218/README.md) is the final validation of the three
optimization commits between `ad7e384766a4ea32700a4b172d66131c6b5f5ad0` and
`615935ecc4467930d37074cfaa7f83fe367ec7dc`. It timed all 2,000 documents and 40,280 pages with
the earlier and current EXReader, PDFium and MuPDF in eight rounds after one warm-up, first under
default Windows scheduling and then pinned to logical processor 6.

The current EXReader has the lowest P95 point estimate in all six schedule/output rows and the
lowest P50 in all six. Against the earlier EXReader, the sum of document medians fell 2.2% and
1.9% for whole-document RGBA, 2.4% and 2.1% for native bitmap, and 3.4% and 3.0% for first-page
RGBA (default and fixed respectively). It beats both independent references on the per-document
median in 1,792 / 1,790 RGBA and 1,612 / 1,617 first-page cases, but only 891 / 882 native-bitmap
cases. PDFium retains the lower first-page P99 under both schedules, and the fixed first-page P95
margin over the earlier EXReader is only 0.03 ms. The evidence therefore supports a small,
consistent aggregate improvement, not universal dominance. The [raw eight-round records,
summary and audit](whole-20261218/README.md) cover every document; the two EXReader versions have
identical pixel hashes and both match the checked-in full regression.

## Vector fills for dense tables · 2026-12-17 UTC

[06833431c](https://github.com/NoGod3524/EXReader/commit/06833431c733461e1bad2c0475bfbb14123196d5) vs [b7079b3fe](https://github.com/NoGod3524/EXReader/commit/b7079b3fe963fa18415d51f53b9c76aa41caf256) on Windows x64 Release. Compatible x64 builds select AVX2 once per eligible small path. Four double-precision lanes clip each stroke. The conversion to float and order of accumulation stay the same. The default implementation remains available on other targets.

During screening, skipping unused blocks, combining that with shorter clears, and branching on two-pixel halves failed to show consistent wins. The dispatched version won 53 of 60 paired table trials against the previous DLL. Both dispatch and forced fallback passed 150,000 generated cases each. All 605 native tests and browser rendering, worker and streaming checks passed. The [full regression](regression-widefill.jsonl) matched the previous pixel and text hashes across 2,000 documents and 40,280 pages.

The [fresh comparison](native-widefill.jsonl) favored EXReader over the previous build on only 19 of 40 documents. The [default](repeat-widefill.jsonl) and [CPU 6](fixed-widefill.jsonl) repeats below use the same 595 pages, 640-pixel width and eight paired rounds per document. Each cell gives nearest-rank P95 / P99 in ms across document medians. P99 is the maximum on this panel. RGBA includes adapter copies and format conversion. Bitmap stops at native output.

| Schedule and output | Previous | EXReader | PDFium | MuPDF |
| --- | ---: | ---: | ---: | ---: |
| Default RGBA | 251.08 / 395.25 | 259.20 / 350.31 | 375.60 / 547.55 | 329.97 / 532.19 |
| Default bitmap | 233.13 / 374.64 | 236.44 / 332.86 | 322.10 / 473.49 | 280.51 / 458.47 |
| Default first RGBA | 40.38 / 65.40 | 39.89 / 66.62 | 35.08 / 236.40 | 46.85 / 227.37 |
| CPU 6 RGBA | 302.44 / 368.36 | 308.50 / 358.75 | 409.09 / 587.46 | 392.43 / 541.59 |
| CPU 6 bitmap | 282.73 / 356.30 | 291.22 / 347.02 | 361.57 / 530.40 | 313.81 / 479.86 |
| CPU 6 first RGBA | 47.86 / 74.16 | 46.58 / 74.62 | 36.72 / 231.98 | 62.67 / 286.81 |

Whole-document RGBA P99 improved 11.4% and 2.6% on register39-0003. P95 increased 3.2% and 2.0%. The sums of document medians fell 0.5% and 0.7%. First-page P99 increased slightly under both schedules. The paper acl24-0003 slowed from 251.08 to 259.20 ms and from 302.44 to 314.94 ms. Compare within each paired run because absolute clocks varied between rounds.

The [focused run](focus-widefill.jsonl) covered 270 pages. On six tables, RGBA improved in 46 of 48 pairs and the sum of medians fell from 1,461.65 to 1,426.29 ms. All six finished RGBA ahead of both references. At the bitmap stage only prices-0043 and prices-0160 beat both. Totals were 1,301.81 ms for EXReader, 1,180.78 for PDFium and 1,106.87 for MuPDF. The two papers changed little in this run. The RGBA medians moved from 240.77 to 238.67 ms on alg-0007 and 297.43 to 296.45 ms on acl24-0003. The evidence supports a table improvement. It leaves the paper slowdown in the larger panel unresolved.


A separate prototype used packed comparisons to sort four crossings. It passed 150,000 generated cases but won only 17 of 48 paired whole-document runs against the dispatched build. It was discarded.

## Quarter-turn gradients · 2026-12-17 UTC

[802c615b8](https://github.com/NoGod3524/EXReader/commit/802c615b84b2282718e79a8b66166f275fedbb99) vs [4d389bb32](https://github.com/NoGod3524/EXReader/commit/4d389bb3274ccdc02911326b364bfcde581a9235) on Windows x64 Release. A quarter turn can put an axial gradient along the page height. Reuse a row only when both subrows stay clear of uncertain endpoint and channel rounding decisions and the drawing budget covers the span. Otherwise keep sampling per pixel.

The [fresh run](native-turnrows.jsonl) and [2,000-document regression](regression-turnrows.jsonl) retained pixel parity with the baseline. The latter covered 40,280 pages. All 605 native tests passed. Additional endpoint cases passed the raster test. Browser checks covered direct and worker rendering, streaming, cancellation and teardown.

The [default](repeat-turnrows.jsonl) and [CPU 6](fixed-turnrows.jsonl) runs cover the same 40 documents and 595 pages at 640 pixels. Values are nearest-rank P95 / P99 in milliseconds across eight-run document medians. P99 here is the slowest document. RGBA includes adapter conversion and copying, including Pillow work where applicable. Bitmap stops at each engine's native output.

| Schedule and output | Previous | EXReader | PDFium | MuPDF |
| --- | ---: | ---: | ---: | ---: |
| Default RGBA | 229.59 / 286.18 | 238.25 / 280.43 | 323.65 / 421.84 | 356.27 / 408.60 |
| Default bitmap | 218.01 / 272.20 | 222.88 / 265.45 | 250.35 / 363.00 | 247.33 / 346.31 |
| Default first RGBA | 35.21 / 56.13 | 32.95 / 57.71 | 26.44 / 212.53 | 46.85 / 210.97 |
| CPU 6 RGBA | 276.41 / 389.02 | 278.80 / 389.71 | 384.41 / 602.55 | 359.07 / 570.05 |
| CPU 6 bitmap | 270.05 / 376.92 | 272.49 / 376.65 | 347.60 / 544.12 | 310.59 / 508.54 |
| CPU 6 first RGBA | 49.33 / 74.86 | 43.34 / 76.45 | 36.82 / 233.10 | 62.44 / 290.38 |

Default RGBA P95 rose 3.8%. The document at that rank changed from rieti-0008 (229.59 → 209.50 ms) to acl24-0003 (226.27 → 238.25 ms). The sum of document medians fell from 4,100.36 to 4,018.38 ms. On CPU 6, acl24-0003 took 297.62 → 295.01 ms. The sum fell from 5,064.80 to 4,984.27 ms while both RGBA tail values rose slightly. First-page P99 rose in both schedules. These regression samples cannot establish a corpus-wide tail improvement.

The [eight-document diagnostic](focus-turnrows.jsonl) covered 284 pages. Across six RIETI reports the first page saved 20.51–21.53 ms and the new build won 45 of 48 whole-document pairs. All six remained behind both references at the native bitmap stage. The 86-page rieti-0063 still took 1,378.34 ms for RGBA against MuPDF's 1,192.48 ms. The controls acl24-0003 and prices-0003 changed by +2.04 and +0.71 ms for RGBA. The table's bitmap time was 190.25 ms against 152.13 for PDFium and 131.69 for MuPDF.

## Direct edges for small fills · 2026-12-16 UTC

Windows x64 Release build [1d350d198](https://github.com/NoGod3524/EXReader/commit/1d350d198026427b8fe12eac73869b13caa645bb) compared with [60e471815](https://github.com/NoGod3524/EXReader/commit/60e47181559f49c11462316f296b957526539d55).

On the earlier instrumented run, prices-0003 drew 122,862 small opaque paths. The small fill loop took 27.7% of measured drawing time. Flattening curves accounted for another 12.1%. The two parts need different treatment. Three changes inside the fill loop passed 150,000 generated cases each. None improved the aggregate across seven documents. Faster handling of two- and three-pixel rows won 17 of 42 pairs. Grouping odd slanted crossings for paired division and the combined variant each won nine.

A filled contour with at least two points emits one edge for each point, including its closing edge. A fixed-page canvas with reusable space for 64 points and 64 contours can emit small transformed fills into a bounded stack buffer as the curves are flattened. Each curve uses the same control-point transform, flatness check, split at one half and depth-first order. Horizontal edges stay in the array because they set horizontal bounds even when they produce no scan crossings.

The painter retains the original edge validation and coverage code. Each accepted path pays one unit per command, subdivision node, contour and output point before the regular fill work. If those charges exceed the remaining budget, the attempt returns without changing the counter. The ordinary path retains detailed errors and partial progress. Paths with active callbacks, oversized output, a single-point contour, a drawing command following close without a move, or four edges also use the existing code. The four-edge case retains the rectangle optimization.

An early six-round comparison improved five of six price tables. A second seven-round trial improved all six. Their RGBA medians summed to 1567.03 ms, down from 1674.05 ms, and the candidate won 38 of 42 pairs. After restricting the optimization to canvases with established buffers, the final development trial won 35 of 36 table pairs with a 5.9% lower sum. On four other documents the sum fell by only 1.85 ms. An alternative that skipped repeating the bounds check saved another 5.79 ms across the tables and beat the selected variant in 32 of 60 pairs overall. We kept the single shared validation path.

Four compiler configurations ran the same 140,000 generated path cases in four floating-point rounding modes. The runs covered SSE2, an x87 build, a build with AVX2 and FMA, and a build with the SSE2 path disabled. Each compared 5,912,265 ordinary points and the status, error, cancellation count and work used. In 43,286 eligible cases the direct path produced exactly the 1,225,352 expected edges. It declined a budget one unit short and succeeded with the exact required charge. The set included 1,160 cases producing 60 to 64 edges.

The JPEG comparison kept the existing decoder. Three experimental 4:2:0 chroma and color conversion loops each matched 149,938,360 pixels in 41,000 rows ranging from 1 to 16,384 pixels wide. On a separate seven-document comparison the first combination won 17 of 42 pairs and the sum of medians increased by 13.27 ms. The revised combination won 20 of 35 pairs and saved just 2.70 ms out of 4848.31 ms. Neither change entered the build.

In a separate instrumented build the small-edge function was called 122,822 times on prices-0003 and 123,422 times on prices-0085. The ordinary flattener ran 602 and 4,386 times on those two files. Intersection collection and coverage in the small fill loop remained the largest individual costs, taking about 29% and 26% of drawing time.

The [fresh workers](native-edgefill.jsonl) and [eight rotations](repeat-edgefill.jsonl) measured opening and rendering all 595 pages of 40 documents to RGBA at 640 px wide. P95 is the third slowest document and P99 is the slowest. Each sum uses per-document medians.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 94.05 / 294.42 / 402.95 | 5.558 | 90.20 / 294.27 / 361.48 | 5.191 |
| EXReader after | 112.80 / 304.13 / 470.58 | 5.619 | 88.74 / 293.15 / 359.26 | 5.143 |
| PDFium | 148.37 / 396.85 / 614.13 | 7.670 | 130.78 / 367.79 / 568.62 | 6.911 |
| MuPDF | 165.26 / 422.68 / 568.80 | 8.165 | 139.73 / 379.43 / 540.82 | 7.282 |

The original panel includes three price tables. In the unpinned rotation they improved on 23 of 24 paired renders. P95 fell by 1.12 ms and P99 by 2.22 ms. In fresh processes P95 rose by 9.71 ms and P99 by 67.63 ms. First-page P95 / P99 went from 49.11 / 70.75 to 49.53 / 71.91 ms.

On the slowest file, register39-0003, an instrumented build recorded zero calls to the new edge builder and 65 ordinary flattening calls. JPEG decoding took 46% of drawing time and interpolation of opaque rows another 20%. The two fresh timed passes took 404.6 and 401.3 ms before the change and 457.1 and 484.0 ms after it. In the rotation the medians were 361.48 and 359.26 ms. The new build won just two of those eight pairs.

The [fixed-core rotation](fixed-edgefill.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 92.62 | 294.85 | 384.82 | 5.392 | 25 / 40 |
| EXReader after | 92.10 | 295.83 | 383.92 | 5.349 | — |
| PDFium | 142.55 | 396.93 | 610.36 | 6.986 | 35 / 40 |
| MuPDF | 141.16 | 379.60 | 586.00 | 7.467 | 40 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 225.25 → 224.77 | 4 / 8 | 231.30 → 228.23 | 6 / 8 | 295.38 / 367.13 |
| acl24-0003 | 300.61 → 305.32 | 2 / 8 | 315.98 → 313.31 | 5 / 8 | 367.58 / 538.07 |
| acl24-0016 | 172.35 → 172.00 | 3 / 8 | 183.19 → 180.46 | 5 / 8 | 169.88 / 206.73 |
| alg-0007 | 254.20 → 251.03 | 5 / 8 | 286.45 → 294.12 | 5 / 8 | 363.30 / 376.21 |
| prices-0002 | 227.24 → 218.52 | 8 / 8 | 218.82 → 205.79 | 8 / 8 | 268.24 / 264.06 |
| prices-0003 | 237.09 → 226.42 | 7 / 8 | 237.51 → 221.02 | 8 / 8 | 261.98 / 255.98 |
| prices-0016 | 223.52 → 210.02 | 8 / 8 | 220.35 → 208.56 | 8 / 8 | 277.91 / 274.82 |
| register39-0003 | 361.48 → 359.26 | 2 / 8 | 384.82 → 383.92 | 2 / 8 | 610.36 / 586.00 |

On processor 6 the three price tables improved on all 24 paired renders. The sum of their medians fell from 676.68 to 635.37 ms. P95 on all 40 rose by 0.98 ms and P99 fell by 0.90 ms. The 40-file rotation under each scheduling policy gave EXReader lower RGBA medians than PDFium on 35 files and MuPDF on 40.

In the [fresh-process recheck](fresh-check-edgefill.csv), each of four documents had six alternating pairs per scheduling mode. Each process opened and rendered the entire file twice after a warm-up. The table gives the median of the six two-pass averages and the number of pairs the candidate won.

| Document | Default before → after (ms) | Faster | Processor 6 before → after (ms) | Faster |
| --- | ---: | ---: | ---: | ---: |
| register39-0003 | 361.02 → 359.23 | 5 / 6 | 378.62 → 382.19 | 1 / 6 |
| indot-0003 | 89.09 → 88.75 | 4 / 6 | 92.20 → 91.26 | 5 / 6 |
| prices-0003 | 238.57 → 223.13 | 4 / 6 | 240.28 → 224.13 | 6 / 6 |
| acl24-0003 | 319.09 → 305.88 | 5 / 6 | 322.50 → 322.84 | 3 / 6 |

The large increase on register39-0003 did not reproduce in the 96 additional worker processes. On that file the median dropped by 1.8 ms under default scheduling and increased by 3.6 ms on processor 6. The increase of 47.8 ms originally seen on indot-0003 also disappeared. On prices-0003 both follow-ups favored the new build by about 16 ms.

The [targeted diagnostic run](focus-edgefill.jsonl) used the same four libraries on logical processor 6. Each file has a warm-up and eight balanced rounds. Bitmap times stop when rendering produces each native bitmap. RGBA times also include the adapter's conversion and copy. Both include opening and page geometry. Each row reports the median for a whole document. Faster counts pairs where EXReader beat its previous build.

| Document | Pages | Output | Before (ms) | After (ms) | Faster | PDFium (ms) | MuPDF (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| prices-0003 | 38 | RGBA | 244.22 | 226.98 | 7 / 8 | 292.06 | 283.80 |
| prices-0003 | 38 | Bitmap | 222.14 | 203.85 | 7 / 8 | 168.58 | 148.06 |
| prices-0085 | 38 | RGBA | 301.63 | 278.03 | 8 / 8 | 313.87 | 290.58 |
| prices-0085 | 38 | Bitmap | 278.86 | 255.74 | 8 / 8 | 203.75 | 170.66 |
| prices-0043 | 34 | RGBA | 317.58 | 300.36 | 8 / 8 | 379.37 | 383.83 |
| prices-0043 | 34 | Bitmap | 297.55 | 279.45 | 8 / 8 | 282.03 | 277.44 |
| prices-0160 | 35 | RGBA | 318.24 | 302.25 | 8 / 8 | 384.68 | 382.26 |
| prices-0160 | 35 | Bitmap | 296.22 | 280.08 | 8 / 8 | 283.19 | 275.27 |
| prices-0273 | 38 | RGBA | 295.31 | 271.71 | 8 / 8 | 301.66 | 298.70 |
| prices-0273 | 38 | Bitmap | 271.67 | 248.11 | 8 / 8 | 196.71 | 180.70 |
| prices-0002 | 37 | RGBA | 219.91 | 205.05 | 8 / 8 | 269.47 | 267.67 |
| prices-0002 | 37 | Bitmap | 197.83 | 182.82 | 8 / 8 | 166.15 | 154.26 |
| acl24-0003 | 24 | RGBA | 312.89 | 315.21 | 4 / 8 | 363.88 | 538.39 |
| acl24-0003 | 24 | Bitmap | 296.46 | 298.60 | 3 / 8 | 286.83 | 454.02 |
| register39-0003 | 18 | RGBA | 374.98 | 379.78 | 1 / 8 | 610.80 | 577.62 |
| register39-0003 | 18 | Bitmap | 363.63 | 368.87 | 1 / 8 | 553.13 | 513.21 |
| alg-0007 | 26 | RGBA | 272.28 | 265.05 | 6 / 8 | 318.36 | 333.06 |
| alg-0007 | 26 | Bitmap | 253.17 | 245.04 | 7 / 8 | 236.54 | 241.88 |
| rieti-0008 | 31 | RGBA | 280.93 | 284.47 | 3 / 8 | 313.70 | 337.34 |
| rieti-0008 | 31 | Bitmap | 258.82 | 261.36 | 3 / 8 | 215.29 | 231.80 |

Across the six price tables, 47 of 48 pairs improved at each timing boundary. The sum of their whole-document medians fell from 1696.89 to 1584.38 ms at RGBA and from 1564.27 to 1450.05 ms at bitmap. The reductions are 6.6% and 7.3%. The first-page sum on these files changed by less than one percent.

All six table files beat both reference adapters when returning RGBA. Only prices-0043 and prices-0160 reached the bitmap sooner than PDFium. MuPDF delivered the bitmap faster on every table. The other four documents had mixed results. The RGBA median fell by 7.23 ms on alg-0007 and rose by 2.32 to 4.80 ms on the other three.

Native tests compare explicit and implicit contour closure, quadratic and cubic curves, reflections and shears, invalid inputs, the 64-edge cutoff and exact work limits. Two canvases also render 64 paths into clipped isolated transparency groups. One uses a cancellation callback to keep the original path. Their pixels and work charges must match.

All 605 native tests passed. The [full regression](regression-edgefill.jsonl) reproduced the previous pixel and text digests for all 2,000 files and 40,280 pages, including seven white pages and one U+FFFD in acl24-0185. The WASM module measured 2,428,925 bytes raw and 1,034,042 bytes with Brotli. Direct and worker rendering, streaming, cancellation and teardown passed under Node. The checked-in release bundles are unchanged.

## ICC charts and rotated scans · 2026-12-16 UTC

Windows x64 Release build [5e31dfa45](https://github.com/NoGod3524/EXReader/commit/5e31dfa45fc20c49f934518742b7bdc6d84fd4bc) compared with [d131ab912](https://github.com/NoGod3524/EXReader/commit/d131ab9127ccb52e070bbdbeb94fb6adf5928ec5).

The two largest RGB examples in the previous diagnostic profile spent about 48% and 33% of instrumented drawing time in ICC batch conversion. Large 8-bit RGB images can use a small channel table when the requested transform can prove that a channel quantizes to the same byte across all possible values of the other two channels.

The check reads the actual LittleCMS pipeline for the image and intent. It requires three tabulated inputs, a 3 × 3 matrix without an offset, and the inverse display curves. For each of 256 levels the sign of each coefficient determines which endpoint of [0, 1] bounds the contribution from another input. A tabulated input may be nonmonotone. The matrix bounds expand by 1e-12 and one more float step in each direction. Intervals within 1e-12 of the branch junction or crossing it are rejected. The output bounds expand by 1e-6 before quantization. The table is discarded unless each channel has at least 192 stable levels.

The image must have default component ranges and decoding, no matte and at least 65,536 pixels. Active callbacks and unsupported profiles retain the normal transform. The first pending sample of each batch still goes through LittleCMS. Every ambiguous triple uses the transform. Sampling, charges, hit and miss order, repeated values, row reuse and publication of cache entries remain in the original sequence.

During development, on the profile extracted from acl24-0139 a direct comparison swept all 16,777,216 input triples for each of the four intents. Per intent 16,318,464 triples had unambiguous bytes and 458,752 required the original transform. No channel changed. After widening the exclusion zone at the curve junction a sweep over 18 generated profiles, four intents and four rounding modes built 224 tables and rejected 64. All 5,963,858 eligible outputs matched. The sample included nonmonotone tables.

A test double for the batch converter also exercised 60,000 rows containing 8,268,122 pixels. Widths, collisions, duplicate keys, in-place sources and hit rates varied. All four candidates agreed with the original output, work sequence, cache contents and errors. The cases included 14,069 work limits and 1,419 simulated stops.

In a six-round development trial on logical processor 6 the version retaining three bytes for each proven pending result won 39 of 48 pairs. The sum of whole-document medians fell from 6410.64 to 4149.05 ms. It won all 24 pairs on acl24-0139, acl24-0006, acl24-0228 and acl24-0298, reducing their medians by 51.1%, 32.6%, 18.6% and 53.4% respectively.

Some scans have a quarter-turn transform. The inverse maps each destination column to two vertical sample positions and each row to two horizontal positions. The SSE2 sampler reuses shared texels. It combines opaque taps in two passes and accepts the result only when every channel lies safely away from a half-byte boundary. A translucent source footprint, fractional clip or ambiguous channel takes the original four-sample arithmetic. Other transformations, active callbacks, other rounding modes and widths over 4096 keep the ordinary sampler.

Across four documents with rotated scans the sum of RGBA medians fell from 3677.99 to 2598.84 ms. The variant won 20 of 20 pairs. On three other files the outcome was mixed, including a 2.50 ms increase on prices-0003. A 48,000-case comparison included reflections, unaligned rows, translucent pixels, clips, partial sample footprints and tied values. The candidates produced the original pixels, work counts, statuses and polls in 44,297 successful, 2,797 limited and 906 cancelled draws.

For clip-only form boundaries the painter can pass the path to the clip sink immediately when the sink also accepts ordinary paths and neither paint is DeviceCMYK. The CMYK setup, painting operations and callback errors retain their original behavior. Successful curve flattening returns its buffers directly to the caller.

A separate vector trial tested paired point transforms, edge bounds and work checks across the 256-step cancellation boundary. All 120,000 edge and 81,000 path comparisons agreed. In a final six-round comparison, adding these changes improved the sum of six price-table medians by just 2.00 ms out of 1761.05 ms. Across 17 documents the sum increased by 39.37 ms. The extra vector code was dropped. Four white-background compositing variants also fell short. The best total improved by about 0.5% with only 30 wins in 63 comparisons.

The selected combination won 81 of 102 pairs in that development run and improved the median on 15 of 17 files. The sum of whole-document medians fell from 11792.73 to 8706.34 ms. On the price tables it fell from 1788.57 to 1761.05 ms, including a 1.71 ms increase on prices-0002.

Repeated trials now verify the runtime versions, recorded DLLs, interpreter and substitute font before starting a timed block. The per-page bitmap timestamp is cleared before each render. Older panels lack a font digest. For those inputs a new repeat records the current font hash, and the other recorded inputs must still match.

The [fresh workers](native-rgbmatrix.jsonl) and [eight rotations](repeat-rgbmatrix.jsonl) measured opening and rendering all 595 pages of 40 documents to RGBA at 640 px wide. P95 is the third slowest document and P99 is the slowest. Each sum uses per-document medians.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 101.03 / 325.72 / 357.07 | 5.503 | 98.50 / 300.13 / 344.13 | 5.064 |
| EXReader after | 113.83 / 328.36 / 417.70 | 5.519 | 98.93 / 291.21 / 354.70 | 5.036 |
| PDFium | 157.27 / 396.54 / 569.34 | 7.498 | 137.48 / 400.60 / 560.55 | 6.742 |
| MuPDF | 175.27 / 427.86 / 524.60 | 7.774 | 133.79 / 360.26 / 531.13 | 7.014 |

The strongest improvements in development came from files outside the original panel. Within this panel the unpinned sum fell by 28 ms. P95 improved by 8.92 ms and P99 increased by 10.57 ms. Fresh-worker P99 increased by 60.63 ms. The two timed passes on register39-0003 took 354.9 and 359.2 ms before the change, then 425.2 and 410.2 ms after it. On register39-0024 the direction reversed, with the median falling by 48.1 ms. The first-page P95 / P99 in fresh processes went from 47.07 / 58.92 to 47.12 / 63.03 ms.

The [fixed-core rotation](fixed-rgbmatrix.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 95.93 | 314.98 | 419.43 | 5.674 | 28 / 40 |
| EXReader after | 95.20 | 312.69 | 387.95 | 5.610 | — |
| PDFium | 137.81 | 422.70 | 624.76 | 7.287 | 35 / 40 |
| MuPDF | 143.68 | 418.59 | 586.87 | 7.758 | 40 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 214.52 → 215.18 | 4 / 8 | 260.57 → 254.38 | 5 / 8 | 341.13 / 418.59 |
| acl24-0003 | 300.13 → 304.88 | 1 / 8 | 336.82 → 336.57 | 5 / 8 | 390.83 / 567.00 |
| acl24-0016 | 164.09 → 159.68 | 7 / 8 | 190.93 → 186.00 | 7 / 8 | 176.04 / 212.37 |
| alg-0007 | 263.78 → 255.37 | 4 / 8 | 271.86 → 274.14 | 4 / 8 | 327.81 / 335.40 |
| prices-0002 | 219.23 → 218.35 | 5 / 8 | 227.66 → 226.16 | 4 / 8 | 271.90 / 272.54 |
| prices-0003 | 245.60 → 248.30 | 6 / 8 | 243.33 → 244.70 | 4 / 8 | 277.06 / 265.29 |
| prices-0016 | 226.86 → 223.30 | 4 / 8 | 239.22 → 241.09 | 2 / 8 | 301.98 / 297.26 |
| register39-0003 | 344.13 → 354.70 | 3 / 8 | 419.43 → 387.95 | 6 / 8 | 624.76 / 586.87 |

On a fixed processor, P99 fell by 31.48 ms. EXReader improved on 28 of 40 whole-document medians, including six of eight pairs on register39-0003. Both unpinned and fixed rotations put EXReader ahead of PDFium on 35 documents and MuPDF on 40 at the RGBA boundary.

In the [fresh-process recheck](fresh-check-rgbmatrix.csv), each of five documents had six alternating pairs per scheduling mode. Each process opened and rendered the entire file twice after a warm-up. The table gives the median of the six two-pass averages and the number of pairs the candidate won.

| Document | Default before → after (ms) | Faster | Processor 6 before → after (ms) | Faster |
| --- | ---: | ---: | ---: | ---: |
| register39-0003 | 426.03 → 473.05 | 2 / 6 | 421.97 → 431.84 | 3 / 6 |
| register39-0024 | 351.16 → 361.17 | 3 / 6 | 356.41 → 327.84 | 3 / 6 |
| register39-0001 | 307.83 → 297.03 | 3 / 6 | 312.27 → 325.16 | 3 / 6 |
| acl24-0003 | 428.48 → 365.89 | 6 / 6 | 374.79 → 358.61 | 2 / 6 |
| prices-0002 | 250.52 → 246.76 | 3 / 6 | 254.57 → 260.17 | 3 / 6 |

The recheck also found slower median times for register39-0003. The unpinned median increased by 47.02 ms and the fixed-processor median by 9.87 ms. Each version won three of six fixed-processor pairs. This leaves the fresh-process regression open even though the fixed rotation improved. An instrumented run attributed about 49% of the drawing time on this file to JPEG decoding and another 20% to interpolating opaque rows.

The [targeted diagnostic run](focus-rgbmatrix.jsonl) used the same four libraries on logical processor 6. Each file has a warm-up and eight balanced rounds. Bitmap times stop when rendering produces each native bitmap. RGBA times also include the adapter's conversion and copy. Both include opening and page geometry. Each row reports the median for a whole document. Faster counts pairs where EXReader beat its previous build.

| Document | Pages | Output | Before (ms) | After (ms) | Faster | PDFium (ms) | MuPDF (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0139 | 16 | RGBA | 2083.98 | 1074.35 | 8 / 8 | 660.50 | 820.31 |
| acl24-0139 | 16 | Bitmap | 2070.58 | 1061.53 | 8 / 8 | 594.61 | 756.24 |
| acl24-0006 | 20 | RGBA | 1481.22 | 1003.02 | 8 / 8 | 658.91 | 537.71 |
| acl24-0006 | 20 | Bitmap | 1464.95 | 985.99 | 8 / 8 | 579.81 | 455.04 |
| acl24-0228 | 17 | RGBA | 892.19 | 736.99 | 8 / 8 | 496.33 | 435.60 |
| acl24-0228 | 17 | Bitmap | 878.72 | 723.17 | 8 / 8 | 434.10 | 370.17 |
| acl24-0298 | 14 | RGBA | 899.73 | 421.01 | 8 / 8 | 265.13 | 272.61 |
| acl24-0298 | 14 | Bitmap | 888.47 | 410.13 | 8 / 8 | 215.36 | 218.36 |
| register39-0143 | 30 | RGBA | 1360.39 | 838.83 | 8 / 8 | 1109.34 | 1011.83 |
| register39-0143 | 30 | Bitmap | 1338.94 | 816.75 | 8 / 8 | 1002.33 | 895.78 |
| register39-0180 | 12 | RGBA | 694.82 | 396.58 | 8 / 8 | 460.34 | 416.62 |
| register39-0180 | 12 | Bitmap | 685.29 | 388.26 | 8 / 8 | 416.52 | 372.48 |
| prices-0003 | 38 | RGBA | 251.72 | 250.41 | 4 / 8 | 289.34 | 278.66 |
| prices-0003 | 38 | Bitmap | 224.80 | 224.91 | 4 / 8 | 170.96 | 144.83 |
| prices-0085 | 38 | RGBA | 303.95 | 299.07 | 5 / 8 | 311.49 | 285.68 |
| prices-0085 | 38 | Bitmap | 279.89 | 275.78 | 6 / 8 | 205.24 | 165.82 |
| prices-0273 | 38 | RGBA | 301.36 | 299.06 | 4 / 8 | 306.96 | 303.05 |
| prices-0273 | 38 | Bitmap | 277.59 | 274.97 | 4 / 8 | 199.24 | 182.89 |
| prices-0043 | 34 | RGBA | 318.79 | 315.51 | 3 / 8 | 379.08 | 382.04 |
| prices-0043 | 34 | Bitmap | 294.75 | 293.13 | 3 / 8 | 281.54 | 272.13 |
| acl24-0235 | 16 | RGBA | 795.63 | 768.99 | 6 / 8 | 7682.74 | 6856.72 |
| acl24-0235 | 16 | Bitmap | 784.44 | 757.45 | 6 / 8 | 7422.27 | 6798.09 |

Across the 11 files EXReader won 70 of 88 RGBA pairs. Their medians summed to 6403.82 ms, down 31.8% from 9383.78 ms. The native bitmap time fell by 32.4% with 71 of 88 pairs faster. The sum across readers depends heavily on acl24-0235, a plot with a large number of form calls. There EXReader needed 768.99 ms to deliver RGBA, compared with 7682.74 ms for PDFium and 6856.72 ms for MuPDF.

The first four papers went from 5357.12 to 3235.37 ms in total, a reduction of 39.6%. PDFium and MuPDF remained faster on all four. In a separate instrumented build, per-pixel ICC batch conversion was no longer the dominant cost. Preparing color rows took about 21% of measured drawing time on acl24-0139 and 27% on acl24-0006. JPEG decoding took another 16% and 21% respectively.

On register39-0143 and register39-0180 the RGBA medians fell by 38.3% and 42.9%. Both ended ahead of PDFium and MuPDF for the full RGBA path. On register39-0180 MuPDF reached the native bitmap 15.78 ms sooner.

The four price tables improved by only 1.0% in aggregate RGBA time. Each remained slower than both references before copying to RGBA. On prices-0003 the bitmap time even rose by 0.11 ms. Its instrumented run spent about 28% in small fills and 12% flattening outlines.

New tests compare a 256 × 256 tabulated RGB image against both ordinary batches and per-pixel conversion. They include untrusted levels, a reversed decode range, callback delivery and a short work budget. Geometry tests cover both directions of a quarter turn, nontrivial row padding, clips, translucent footprints, limits, invalid coordinates and the 256th work step.

All 605 native tests passed. The [full regression](regression-rgbmatrix.jsonl) matched the preceding pixel and text digests for 2,000 documents and 40,280 pages, including seven white pages and one existing U+FFFD in acl24-0185. The WASM module measured 2,426,903 bytes raw and 1,033,034 bytes with Brotli. Direct and worker rendering, streaming, teardown and cancellation passed under Node. The checked-in release bundles are unchanged.

## Plot coordinates and substitute digits · 2026-12-16 UTC

Windows x64 Release build [07295ad97](https://github.com/NoGod3524/EXReader/commit/07295ad975663f54d65f29847b4e61f8a730398b) compared with [0b5c512bf](https://github.com/NoGod3524/EXReader/commit/0b5c512bf54c0a44ae5b40b6344633753a626aa0).

Several papers draw plots as instructions in a PDF form. One roughly 32 MB uncompressed form in acl24-0232 contains 554,954 rectangles and 554,964 matrix changes. Another article, acl24-0260, has 484,896 line segments. Reading the coordinates and checking which instructions can run together took a large part of the rendering time.

The parser uses a byte table for lexical classes and reuses the token start in ordinary content streams. Up to 15 integral digits fit exactly in binary64. The parser accumulates these digits as an integer, then adds fractional terms in their original order. Longer tokens continue through the existing precision checks. A comparison across 760,000 generated cases included signed zero, large integers, unusual decimal spellings, references and incomplete tokens. All seven candidates matched the original results.

An eight-file trial on logical processor 6 compared each parser with the previous build. The selected change won all 48 pairs and reduced the sum of whole-document medians from 7512.72 to 6182.67 ms. On acl24-0232 the median fell from 1073.63 to 789.96 ms. The price table prices-0003 went from 262.97 to 255.36 ms.

The 512-byte path probe can read common coordinates directly in windows with no possible indirect reference. It declines unusual tokens without moving the cursor. The existing lexer then decides how far to advance. Across 360,000 generated probes in four rounding modes the return flags, coordinates, position and speculative charges agreed. In a separate five-round trial this change won 26 of 35 pairs. It helped most on acl24-0232 and lost all five on acl24-0235.

Page 13 of acl24-0235 has 198,873 small circular markers. For each finite span the renderer now intersects the span with the unit pixels using comparisons. The four subrows are accumulated in the original order. On that paper the median dropped from 1138.10 to 877.11 ms with seven wins in seven pairs. The other two files in this trial moved by less than 1%. A separate 340,000-case comparison checked coverage for clipped markers, thick strokes and off-page locations.

The combined lexer and path probe also faced 800,000 cases on each of three compiler configurations, including operators split by the limit, signed zeros and reference markers. The ordinary x64 build handled 1,009,811 coordinates directly. Extended x87 evaluation and an AVX2 build with fused multiply-add used the general numeric loop. All three builds matched their respective originals under four rounding modes.

Computing a mask's dirty bounds now checks finite coordinates in the same pass. On five documents this took the sum of medians from 5064.69 to 4885.85 ms. Reusing more path storage saved another 19.65 ms in that trial, with the same 16 wins in 25 pairs. This build keeps the single-pass change. Two alternative integer compositors changed total times by less than 0.4% on a separate five-file trial and were left out.

A substitute font may provide synthetic bold or italic outlines. The painter can retain a copy after hinting, synthetic styling and width adjustment. Reuse requires the resource, glyph, width inputs, style and both scales to match. Each draw still translates the outline and rasterizes the actual placement. Hinted substitutes snap to quarters horizontally and integer baselines. Fractional text keeps both 1/64-pixel offsets. Each mode pays the original outline and bitmap costs.

On register39-0264 an instrumented run recorded 242,522 mask requests. Of these, 232,969 involved synthetic styles. In the seven-file timing trial the selected mask variant won 26 of 35 pairs. The medians fell from 1312.78 to 914.14 ms on register39-0264 and from 411.22 to 394.41 ms on register39-0003. On prices-0085 it cost 1.43 ms.

Some numbers reach the outline path instead of the mask rasterizer. Each of prices-0085 and prices-0273 requested about 86,000 outlines in 38 pages. One top-level painter may now retain up to 128 simple-font outlines with at most 64 commands each, separate from the embedded font table. Render callbacks, nested painters, composite fonts and empty text bypass the new table. The isolated change reduced the two medians from 424.88 and 422.34 ms to 324.99 and 314.71 ms, winning all ten pairs. The shared-table alternative had a slightly lower total across seven files but could evict embedded glyphs. The separate table won 30 of 35 pairs.

Combining the selected changes won all 70 pairs on 14 diagnostic documents. The sum of medians fell from 13885.87 to 11113.46 ms. The largest reductions in milliseconds were on acl24-0232 (406.55), register39-0264 (395.86) and acl24-0235 (357.51). Every measured page matched the baseline RGBA digest. The trials above use warm readers on a single logical processor and were used to select the changes. The tables below come from the separate final build.

The [fresh workers](native-plots.jsonl) and [eight rotations](repeat-plots.jsonl) measured opening and rendering all 595 pages of 40 documents to RGBA at 640 px wide. P95 is the third slowest document and P99 is the slowest. Each sum uses per-document medians.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 124.52 / 305.28 / 395.42 | 5.806 | 114.01 / 284.82 / 374.99 | 5.194 |
| EXReader after | 109.08 / 303.71 / 361.96 | 5.605 | 85.62 / 271.73 / 341.33 | 4.962 |
| PDFium | 146.60 / 403.70 / 628.99 | 7.705 | 126.80 / 343.76 / 540.84 | 6.602 |
| MuPDF | 171.62 / 452.79 / 555.74 | 8.132 | 132.67 / 378.49 / 506.29 | 6.867 |

Fresh processes won on 29 of 40 files. The first-page P95 and P99 fell from 53.65 and 83.24 ms to 51.15 and 79.82 ms. With resident readers, 36 of 40 file medians improved and the sum fell by 4.5%. The P95 and P99 fell by 13.09 and 33.66 ms.

The [fixed-core rotation](fixed-plots.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 134.29 | 318.22 | 421.46 | 5.855 | 40 / 40 |
| EXReader after | 93.51 | 302.56 | 394.16 | 5.530 | — |
| PDFium | 147.49 | 409.26 | 626.98 | 7.144 | 34 / 40 |
| MuPDF | 143.34 | 390.02 | 589.78 | 7.642 | 40 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 233.48 → 226.59 | 6 / 8 | 247.92 → 235.97 | 7 / 8 | 300.74 / 371.71 |
| acl24-0003 | 305.89 → 297.90 | 6 / 8 | 346.86 → 326.41 | 7 / 8 | 376.13 / 552.79 |
| acl24-0016 | 166.09 → 164.28 | 7 / 8 | 193.57 → 188.29 | 8 / 8 | 177.96 / 213.09 |
| alg-0007 | 246.96 → 239.15 | 5 / 8 | 280.74 → 276.16 | 7 / 8 | 327.13 / 332.88 |
| prices-0002 | 218.75 → 217.42 | 5 / 8 | 234.82 → 225.96 | 7 / 8 | 273.80 / 266.95 |
| prices-0003 | 237.33 → 240.23 | 2 / 8 | 254.09 → 249.41 | 8 / 8 | 276.77 / 272.51 |
| prices-0016 | 217.95 → 213.82 | 6 / 8 | 237.83 → 230.56 | 6 / 8 | 285.59 / 283.39 |
| register39-0003 | 374.99 → 341.33 | 7 / 8 | 421.46 → 394.16 | 8 / 8 | 626.98 / 589.78 |

The fixed rotation had a lower median on each of the 40 documents, although the gap on rieti-0003 was only 0.01 ms. The same files set both tail ranks in both resident rotations. They were register39-0024 at P95 and register39-0003 at P99. Together the three price tables won 21 of 24 fixed pairs and 13 of 24 unpinned pairs. On prices-0003 the direction reversed between the schedules. The fixed rotation was faster than MuPDF through RGBA delivery on all 40 documents. PDFium remained faster on six.

The [targeted diagnostic run](focus-plots.jsonl) used the same four libraries on logical processor 6. Each file has a warm-up and eight balanced rounds. Bitmap times stop when rendering produces each native bitmap. RGBA times also include the adapter's conversion and copy. Both include opening and page geometry. Each row reports the median for a whole document. Faster counts pairs where EXReader beat its previous build.

| Document | Pages | Output | Before (ms) | After (ms) | Faster | PDFium (ms) | MuPDF (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0235 | 16 | RGBA | 1137.52 | 777.13 | 8 / 8 | 6808.92 | 6696.98 |
| acl24-0235 | 16 | Bitmap | 1123.39 | 763.79 | 8 / 8 | 6547.97 | 6631.78 |
| rieti-0068 | 65 | RGBA | 1450.47 | 1185.17 | 7 / 8 | 1410.62 | 1801.86 |
| rieti-0068 | 65 | Bitmap | 1399.03 | 1133.16 | 8 / 8 | 1190.00 | 1559.20 |
| indot-0163 | 22 | RGBA | 742.97 | 526.16 | 8 / 8 | 739.80 | 661.65 |
| indot-0163 | 22 | Bitmap | 733.40 | 515.37 | 8 / 8 | 684.65 | 623.43 |
| acl24-0139 | 16 | RGBA | 2172.86 | 2082.18 | 7 / 8 | 648.40 | 823.82 |
| acl24-0139 | 16 | Bitmap | 2160.29 | 2070.43 | 7 / 8 | 593.81 | 762.97 |
| rieti-0124 | 30 | RGBA | 1489.48 | 1202.11 | 8 / 8 | 2693.67 | 1427.83 |
| rieti-0124 | 30 | Bitmap | 1463.83 | 1178.12 | 8 / 8 | 2545.17 | 1323.22 |
| prices-0085 | 38 | RGBA | 435.44 | 306.76 | 8 / 8 | 319.71 | 294.36 |
| prices-0085 | 38 | Bitmap | 406.54 | 282.39 | 8 / 8 | 210.21 | 171.99 |
| prices-0273 | 38 | RGBA | 428.86 | 301.47 | 8 / 8 | 313.37 | 306.00 |
| prices-0273 | 38 | Bitmap | 400.94 | 276.49 | 8 / 8 | 201.71 | 184.70 |
| acl24-0232 | 20 | RGBA | 1122.54 | 726.79 | 8 / 8 | 1494.09 | 1063.89 |
| acl24-0232 | 20 | Bitmap | 1106.97 | 711.82 | 8 / 8 | 1304.35 | 990.08 |
| register39-0264 | 32 | RGBA | 1316.46 | 903.28 | 8 / 8 | 1190.40 | 907.69 |
| register39-0264 | 32 | Bitmap | 1297.06 | 884.03 | 8 / 8 | 1079.89 | 797.03 |
| acl24-0260 | 17 | RGBA | 991.42 | 757.89 | 8 / 8 | 967.21 | 1077.99 |
| acl24-0260 | 17 | Bitmap | 981.00 | 747.23 | 8 / 8 | 850.92 | 1014.15 |

The ten medians fell 22.3% in total for RGBA and 22.7% for bitmap production. EXReader won 78 of 80 RGBA pairs and 79 of 80 bitmap pairs against its previous build. The first page improved in 56 pairs. Both plot-heavy ACL papers with large instruction streams, the marker plot, the two economics papers and the engineering drawing finished ahead of both references on both measures.

Across all ten files EXReader led both references on eight through RGBA delivery and six through bitmap production. Both 38-page price tables improved by about 30%. On prices-0085 the RGBA median was still 12.40 ms behind MuPDF. Both tables trailed both references at the bitmap boundary. The narrow RGBA lead over MuPDF on register39-0264 also reversed on bitmap time. The slowest remaining example in this group, acl24-0139, spent about 48% of instrumented drawing time inside ICC batch conversion. Its uninstrumented RGBA median was 1433.78 ms behind PDFium.

A separate placement count on prices-0003 found 7,647 full-transform repeats across pages out of 122,853 simple embedded Type 1 fills with CMYK paint. No complete placements repeated within a page. This result argues against retaining another large table of final glyph bitmaps.

Tests compare full-canvas disk coverage against bounded markers, exercise number and path limits and verify substitute glyphs at 260 combinations of origins and scales for four characters in six styles. Additional host-font checks cover rotated strokes, paint changes, cold and warm draws, and the exact work limit on both sides of a successful render.

All 605 native tests passed. The [full regression](regression-plots.jsonl) matched the previous pixel and text digests for 2,000 documents and 40,280 pages, including seven white pages and one existing U+FFFD in acl24-0185. The WASM module measured 2,424,536 bytes raw and 1,032,975 bytes with Brotli. Direct and worker rendering, streaming, teardown and cancellation passed under Node. The checked-in release bundles are unchanged.

## Large paper figures and narrow table rows · 2026-12-16 UTC

Windows x64 Release build [989839133](https://github.com/NoGod3524/EXReader/commit/9898391332f8fc4efc41eda04ddf5f2742f3718b) compared with [f6a04373f](https://github.com/NoGod3524/EXReader/commit/f6a04373f20a14809039abeb7f9f7ad29a77e640).

Three 10,000 × 10,000 RGB figures in acl24-0226 account for 900 million uncompressed bytes. Of these, 854,159,495 bytes came from DEFLATE matches that repeat the preceding byte at least 32 times. The preview decoder adds complete boxes to consecutive channel sums together. Only the leading and trailing parts of a box require channel alignment. It computes the checksum on the original byte sequence, maintains tagged history and still charges each box crossed by a tagged run. Other long matches expand into at most 258 bytes before any history changes, including overlapping copies. In a six-round trial before the checksum correction of this decoder the median went from 2362.57 to 1597.84 ms. Adding a prefix table on its own to the earlier back-reference version did not repeat its initial gain.

A separate maximum-size check exposed an older Adler-32 bug. The second sum could wrap a 64-bit integer before the final reduction. This rejected a valid compressed image and accepted a checksum based on the wrapped value. Both sums now reduce modulo 65521 at each input row. A repeat can contribute the rest of its match early, so each interval covers at most 49,152 + 257 bytes. Tests included 16,384 × 7,739, 16,384 × 8,192 and two 16,384 × 16,384 RGB planes. All four valid streams passed and their incorrect wrapped checksums failed. Sample bytes and the sequence of decoder charges matched the reference. The formal panels below use the corrected build.

Pages 21 and 22 of rieti-0124 draw 294,888 masks. The content walker retains one resource lookup with an owned name and the original dictionary scan cost. Saving state, restoring it, setting a matrix, invoking an XObject and handling text no longer pass through the path dispatcher. A cover probe that requires `re` and `rg` can stop if its bounded input contains no `r`.

The file image cache can retain one small preview stencil keyed by its stream, paint, length, color space and rendering intent. It uses spare capacity and yields to regular entries. Only an already decoded raw stream with stable objects qualifies. A hit repeats the successful lookup and raster charges. Callbacks, short budgets, dependent masks and scan-filtered images keep their ordinary processing.

On prices-0003, 122,657 of 122,857 small fills were at most eight pixels wide. SSE2 accumulators now hold their coverage until the end of each row. Two quarter-row intersections can share one vector divide without reassociating the coordinates. Fused, fast-math and extended-precision targets retain scalar intersection arithmetic. In seven rotations on five price tables, alg-0024 and acl24-0003, the narrow-fill changes alone won 41 of 49 pairs. The sum of whole-document medians fell from 2462.85 to 2383.63 ms.

The exploratory combined trial before the checksum correction on the two illustrated papers, acl24-0235, acl24-0003, prices-0003 and prices-0043 won 26 of 30 pairs. The sum of RGBA medians fell from 6836.72 to 5355.73 ms. Five files improved. The median on acl24-0003 rose from 354.94 to 360.94 ms.

The [fresh workers](native-papers.jsonl) and [eight rotations](repeat-papers.jsonl) measured opening and rendering all 595 pages of 40 documents to RGBA at 640 px wide. P95 is the third slowest document and P99 is the slowest. Each sum uses per-document medians.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 121.49 / 325.65 / 408.38 | 5.899 | 120.15 / 296.96 / 376.20 | 5.284 |
| EXReader after | 128.21 / 321.14 / 424.66 | 5.919 | 118.85 / 293.33 / 378.65 | 5.235 |
| PDFium | 144.74 / 394.22 / 578.37 | 7.397 | 133.10 / 360.84 / 532.00 | 6.591 |
| MuPDF | 167.28 / 414.47 / 558.78 | 7.848 | 147.70 / 381.37 / 514.95 | 6.925 |

In fresh processes the P95 fell by 4.51 ms, while the P99 increased by 16.28 ms and the sum rose by 0.35%. The first-page P95 and P99 fell from 56.96 and 67.97 ms to 54.27 and 64.02 ms. With resident readers the new build won on 24 of 40 files. The P95 fell by 3.63 ms and the P99 rose by 2.45 ms.

The [fixed-core rotation](fixed-papers.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 141.09 | 331.61 | 427.40 | 6.067 | 33 / 40 |
| EXReader after | 135.47 | 329.34 | 420.60 | 5.947 | — |
| PDFium | 141.94 | 418.80 | 631.78 | 7.239 | 34 / 40 |
| MuPDF | 151.97 | 400.46 | 587.84 | 7.726 | 38 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 231.58 → 226.82 | 3 / 8 | 246.87 → 249.08 | 4 / 8 | 302.09 / 379.44 |
| acl24-0003 | 311.13 → 312.83 | 4 / 8 | 344.48 → 344.45 | 5 / 8 | 372.83 / 554.27 |
| acl24-0016 | 185.94 → 189.63 | 3 / 8 | 202.00 → 197.66 | 7 / 8 | 179.71 / 220.97 |
| alg-0007 | 257.17 → 258.97 | 4 / 8 | 298.25 → 290.70 | 7 / 8 | 344.88 / 348.03 |
| prices-0002 | 224.15 → 217.41 | 6 / 8 | 246.64 → 233.47 | 7 / 8 | 275.12 / 270.61 |
| prices-0003 | 240.58 → 234.95 | 7 / 8 | 264.92 → 250.66 | 8 / 8 | 270.27 / 261.33 |
| prices-0016 | 225.25 → 217.83 | 6 / 8 | 259.34 → 246.76 | 8 / 8 | 296.12 / 299.45 |
| register39-0003 | 376.20 → 378.65 | 2 / 8 | 427.40 → 420.60 | 5 / 8 | 631.78 / 587.84 |

With one logical processor the new build won 33 files, including 23 of 24 individual pairs for the three price tables. The sum of these three medians dropped from 770.90 to 730.89 ms. The same tables won 19 of 24 pairs in the unpinned rotation. Both rotations had the same slowest document, register39-0003, but the direction of its change differed. The 40-file panel does not establish a consistent P99 improvement against the previous build. All three protocols placed both EXReader tail ranks ahead of both references for end-to-end RGBA.

The [targeted diagnostic run](focus-papers.jsonl) used the same four libraries on logical processor 6. Each file has a warm-up and eight balanced rounds. Bitmap times stop when rendering produces each native bitmap. RGBA times also include the adapter's conversion and copy. Both include opening and page geometry. Each row reports the median for a whole document. Faster counts pairs where EXReader beat its previous build.

| Document | Pages | Output | Before (ms) | After (ms) | Faster | PDFium (ms) | MuPDF (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0226 | 24 | RGBA | 2347.26 | 1594.19 | 8 / 8 | 1264.24 | 3849.01 |
| acl24-0226 | 24 | Bitmap | 2328.07 | 1576.59 | 8 / 8 | 1150.96 | 3752.34 |
| rieti-0124 | 30 | RGBA | 2011.76 | 1477.44 | 8 / 8 | 2789.38 | 1421.20 |
| rieti-0124 | 30 | Bitmap | 1987.20 | 1452.81 | 8 / 8 | 2637.71 | 1314.06 |
| prices-0003 | 38 | RGBA | 267.76 | 252.86 | 8 / 8 | 277.22 | 267.24 |
| prices-0003 | 38 | Bitmap | 244.32 | 228.51 | 8 / 8 | 166.71 | 144.24 |
| prices-0043 | 34 | RGBA | 339.88 | 330.34 | 8 / 8 | 385.04 | 383.89 |
| prices-0043 | 34 | Bitmap | 316.09 | 306.47 | 8 / 8 | 287.80 | 275.66 |

All 32 pairs improved for both RGBA and bitmap time. The four RGBA medians totaled 3654.83 ms, down 26.4%. The large figures in acl24-0226 still took 329.95 ms longer than PDFium. Repeated masks in rieti-0124 finished 56.24 ms behind MuPDF. Both price tables beat both readers through RGBA conversion and trailed both at bitmap creation. The first-page results were split, with 16 wins out of 32.

A separate decoder comparison covered 193,954,670 samples with 1,896 history wraps and 368,357 matches at distance 32,768. Another 3,400 streams included truncated data and work ceilings. The reference and candidates agreed on output, status and accounting. A narrow-fill comparison used four rounding modes across 75,000 cases, including 4,853 cancellations and 13,707 fallbacks. It checked coverage, work and polling.

New native cases cover partial RGB boxes in an 8195 × 4095 plane, masks across paint and matrix changes, a failed cache replacement, duplicate resource names, tight budgets, cover lookahead, odd numbers of quarter rows and overflow of the small intersection buffer.

All 605 native tests passed. The [full regression](regression-papers.jsonl) matched the previous pixel and text digests for 2,000 documents and 40,280 pages, including seven white pages and one existing U+FFFD. The WASM module measured 2,422,941 bytes raw and 1,031,522 bytes with Brotli. Direct and worker rendering, streaming, cancellation and teardown passed under Node. The checked-in release bundles are unchanged.

## Horizontal text runs and black outlines · 2026-12-16 UTC

Windows x64 Release build [68adfbbcb](https://github.com/NoGod3524/EXReader/commit/68adfbbcb3e2bb5a9b26085097c0dace2a20a95a) compared with [288219e39](https://github.com/NoGod3524/EXReader/commit/288219e39409fb56acc9ac06bc7ea47ae7356c88).

A price table may position each number as a series of short strings separated by numeric kerning adjustments. For one PDF text command the font, rise and paint stay constant. The graphics reader now carries paint across those strings unless the glyph scratch can be reused by another operation. Marked content and Type 3 procedures keep their full setup.

For an upright, horizontal run with a stable baseline, the first glyph establishes the linear transform. Later glyphs repeat the translation arithmetic in the same order. The reader checks the coordinate limit at each glyph and pen advance. This optimization requires ordinary binary64 evaluation with round-to-nearest and gradual underflow on x64. A two-lane SSE2 matrix product checks all six components before copying the result, including when an input aliases the output. Other builds keep the scalar product.

Four adjacent pixels of black text can be written together when each backdrop pixel is transparent black or opaque white. Coverage still rounds once to float before conversion to a byte. The original compositing path handles other backgrounds, colors, group state and short tails.

A separate prototype replayed horizontal scan intervals from an outline cache. In an instrumented run, 51,485 of 122,853 candidate draws in prices-0003 reused intervals. The cache also recorded 68,122 new entries. The additional memory and bookkeeping made it less useful on mixed documents.

In seven timed rotations on nine diagnostic documents, the chosen implementation reduced the sum of whole-document RGBA medians from 3289.13 to 3203.76 ms. All nine medians fell, with 51 wins in 63 pairs. For five price tables the sum fell from 1578.77 to 1533.08 ms. Adding the larger outline cache saved another 7.17 ms over all nine but increased alg-0007 from 295.65 to 307.42 ms. The shipped source has no extra per-canvas outline cache.

The [fresh workers](native-translations.jsonl) and [eight rotations](repeat-translations.jsonl) measured opening and rendering all 595 pages of 40 documents to RGBA at 640 px wide. P95 is the third slowest document and P99 is the slowest. Each sum uses per-document medians.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 124.74 / 335.67 / 430.94 | 6.088 | 122.77 / 288.87 / 373.98 | 5.479 |
| EXReader after | 122.93 / 375.86 / 434.23 | 6.194 | 121.53 / 285.98 / 372.16 | 5.417 |
| PDFium | 140.78 / 424.12 / 556.68 | 7.503 | 125.15 / 348.98 / 529.85 | 6.641 |
| MuPDF | 150.13 / 409.93 / 628.45 | 8.113 | 129.73 / 361.44 / 503.36 | 7.010 |

In the eight unpinned rotations the new build led its predecessor on 30 of 40 documents. The sum fell by 1.1%. The P95 and P99 reductions were 2.89 and 1.82 ms. The fresh workers showed a 40.19 ms increase in whole-document P95 and a 3.29 ms increase in P99. First-page P95 / P99 went from 54.58 / 66.34 to 59.46 / 66.49 ms. The two timed renders of rieti-0008 in its new worker took 411.58 and 374.77 ms including open, up from 323.09 and 322.34 ms. That file fell from 267.11 to 263.35 ms in the rotation.

The [fixed-core rotation](fixed-translations.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 140.21 | 329.70 | 426.36 | 6.178 | 31 / 40 |
| EXReader after | 144.13 | 330.98 | 422.30 | 6.116 | — |
| PDFium | 145.69 | 422.74 | 629.43 | 7.299 | 33 / 40 |
| MuPDF | 143.32 | 390.62 | 588.00 | 7.791 | 37 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 225.10 → 225.99 | 3 / 8 | 264.05 → 260.39 | 5 / 8 | 316.54 / 390.62 |
| acl24-0003 | 323.75 → 320.85 | 6 / 8 | 360.82 → 359.45 | 5 / 8 | 390.09 / 561.86 |
| acl24-0016 | 173.05 → 168.13 | 7 / 8 | 197.12 → 196.55 | 4 / 8 | 174.28 / 214.19 |
| alg-0007 | 250.77 → 255.24 | 1 / 8 | 292.58 → 290.78 | 6 / 8 | 325.81 / 334.08 |
| prices-0002 | 231.48 → 228.35 | 5 / 8 | 262.21 → 258.70 | 7 / 8 | 284.48 / 284.65 |
| prices-0003 | 251.11 → 250.72 | 5 / 8 | 281.43 → 272.62 | 7 / 8 | 286.50 / 279.67 |
| prices-0016 | 230.78 → 228.00 | 6 / 8 | 271.58 → 263.81 | 6 / 8 | 299.26 / 294.49 |
| register39-0003 | 373.98 → 372.16 | 4 / 8 | 426.36 → 422.30 | 7 / 8 | 629.43 / 588.00 |

With all engines pinned, the native sum fell by 62.35 ms. The three price tables improved in 20 of 24 pairs, by 1.3%, 3.1% and 2.9% at the median. P95 rose 1.28 ms while P99 fell 4.06 ms. Both processor settings placed EXReader ahead of both references at these two whole-document percentiles.

The [targeted diagnostic run](focus-translations.jsonl) used the same four libraries on logical processor 6. Each file has a warm-up and eight balanced rounds. Bitmap times stop when rendering produces each native bitmap. RGBA times also include the adapter's conversion and copy. Both include opening and page geometry. Each row reports the median for a whole document. Faster counts pairs where EXReader beat its previous build.

| Document | Pages | Output | Before (ms) | After (ms) | Faster | PDFium (ms) | MuPDF (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| prices-0043 | 34 | RGBA | 356.82 | 342.47 | 7 / 8 | 401.20 | 391.03 |
| prices-0043 | 34 | Bitmap | 330.91 | 319.85 | 7 / 8 | 286.71 | 276.72 |
| prices-0160 | 35 | RGBA | 374.96 | 368.60 | 6 / 8 | 406.40 | 408.93 |
| prices-0160 | 35 | Bitmap | 345.98 | 341.85 | 4 / 8 | 291.83 | 284.65 |
| alg-0024 | 50 | RGBA | 608.35 | 601.45 | 6 / 8 | 500.71 | 569.56 |
| alg-0024 | 50 | Bitmap | 567.63 | 561.25 | 6 / 8 | 342.40 | 390.79 |

Both additional price tables rendered to RGBA faster than either reference. They still trailed at bitmap creation, by 33 to 57 ms. The textbook alg-0024 took 601.45 ms for the full render, about 101 ms more than PDFium and 32 ms more than MuPDF. All three medians improved from the previous build, with 19 faster trials in 24 pairs.

The [fresh-process check](fresh-check-translations.csv) repeated six pairs per file and scheduling mode, alternating which library ran first. Each of the 144 new workers warmed up once, then opened and rendered twice. The table reports medians of those two-pass means. The [runner](../../../tools/hell_corpus/repeat_native_fresh.py) verified both libraries, source hashes, page counts, pixel and text hashes. It accepts the corpus workspace, baseline library, original panel, output CSV and file IDs in the order below, with `--cpu 6` to add the pinned trials.

| File | Scheduling | Before (ms) | After (ms) | Faster | Median peak MiB before → after |
| --- | --- | ---: | ---: | ---: | ---: |
| register39-0024 | Default | 321.30 | 323.84 | 2 / 6 | 124.69 → 124.79 |
| register39-0024 | CPU 6 | 331.96 | 328.73 | 5 / 6 | 124.68 → 124.68 |
| rieti-0008 | Default | 297.74 | 300.63 | 3 / 6 | 87.36 → 87.21 |
| rieti-0008 | CPU 6 | 313.54 | 309.91 | 4 / 6 | 87.28 → 87.33 |
| register39-0003 | Default | 420.25 | 411.03 | 6 / 6 | 130.96 → 131.06 |
| register39-0003 | CPU 6 | 426.37 | 424.92 | 3 / 6 | 130.94 → 130.96 |
| prices-0002 | Default | 241.74 | 239.20 | 4 / 6 | 43.71 → 43.70 |
| prices-0002 | CPU 6 | 265.26 | 255.31 | 4 / 6 | 43.72 → 43.67 |
| prices-0003 | Default | 277.49 | 257.82 | 5 / 6 | 38.38 → 38.35 |
| prices-0003 | CPU 6 | 274.63 | 272.58 | 4 / 6 | 38.27 → 38.26 |
| acl24-0003 | Default | 345.79 | 347.00 | 3 / 6 | 112.34 → 112.29 |
| acl24-0003 | CPU 6 | 362.86 | 355.11 | 4 / 6 | 112.14 → 112.22 |

The new library won 47 of 72 fresh pairs, including 17 of 24 for the two price tables. On register39-0024 and rieti-0008, fresh medians increased 2.54 and 2.89 ms under ordinary scheduling and fell 3.23 and 3.63 ms with affinity. The much larger slowdown in the initial fresh run did not repeat at the median. The original timings remain in the panel.

A new native test compares drawing and text extraction for strings with spacing, signed scale, skew, rise, vertical text and two coordinate failures. It also passed against the original code. Another test checks mixed backgrounds and unaligned row storage against the clipped reference rasterizer.

A direct comparison against the previous text interpreter covered 64,000 cases with 949,369 glyph callbacks in four rounding modes. There were 56,307 successes, 4,321 limit failures and 3,372 cancellations. The same cases passed with x87 evaluation and the portable fallback. A separate matrix comparison covered 800,000 pairs with aliased buffers, exceptional inputs and coordinate limits. The coverage comparison tested all 4,294,967,296 binary32 encodings at default rounding and 600,000 complete rows under four rounding modes. Another 12,800 comparisons covered signed zero, extreme kerning, very small baselines and negative rise. All 197,121 emitted positions agreed. Long-line controls also checked a stop after exactly 256 glyphs and two complete 521-glyph runs per rounding mode.

All 605 native tests passed. The [full regression](regression-translations.jsonl) matched the preceding pixel and text digests for 2,000 documents and 40,280 pages, including seven white pages and one existing U+FFFD. The web module measured 2,419,608 bytes raw and 1,030,678 bytes with Brotli. Direct and worker rendering, streaming, teardown and cancellation passed under Node. Checked-in release bundles are unchanged.

## Packed scans and one-bit stencil expansion · 2026-12-16 UTC

Windows x64 Release build [b3edebca4](https://github.com/NoGod3524/EXReader/commit/b3edebca4ea112b1672347ef77dd6c6a9b2e6074) compared with [854867882](https://github.com/NoGod3524/EXReader/commit/8548678828fde6039b7b3c9e6bbc4bbefc8d0742).

Dense price tables and scanned papers spend time at different stages. Some files contain large one-bit strips that are reduced to the preview grid. Smaller strips can reach the full RGBA stencil expansion path. This change addresses both paths without changing the sampling grid.

The Group 3 and 4 decoder records the columns where color actually changes. It writes black spans directly into packed output, then applies the requested polarity and masks unused bits in the final byte. Zero-length runs still advance the bit reader and switch the pen. A short lookup built from the existing white and black code trees accelerates frequent prefixes on larger inputs. The tree reader still handles long codes and the end of the buffer.

The reference line starts white. Two-dimensional strips store alternating change locations plus three sentinels per row. For wide strips this costs four bytes per column plus twelve bytes, up from two bytes per column, with one allocation for both rows. Widths up to 256 use local storage. One-dimensional and single-row strips need no separate heap space for change locations. The preview has a fixed 2,049-entry prefix array for inputs up to 16,384 pixels wide.

The preview uses cumulative counts for whole source bytes. At fractional edges it adds only the relevant bits of the boundary byte, using the same integer area weights. Identical adjacent rows reuse horizontal sums. Each row retains its sampling charge and cancellation checks. For full-size stencils a 16-entry table converts four bits at a time into complete RGBA samples, including RGB beneath zero alpha.

In development, replacing the decoder alone reduced the median for prices-0181 from 750.57 to 420.60 ms. On prices-0043, the same change only reduced 669.18 to 569.23 ms. Testing four-pixel stencil expansion alone on the latter reduced 686.68 to 480.57 ms. The combined portable implementation won 36 of 36 pairs on six documents. The sum of their medians fell from 8.046 to 4.769 s. On three files, adding SSE2 to the prefix step saved 14.14 ms in total across a separate set of ten-round medians that summed to 1900.03 ms. The portable version was retained.

The [fresh workers](native-fax.jsonl) and [eight rotations](repeat-fax.jsonl) measured opening and rendering all 595 pages of 40 documents to RGBA at 640 px wide. P95 is the third slowest document and P99 is the slowest. Each sum uses per-document medians.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 127.24 / 366.20 / 522.74 | 6.243 | 124.53 / 293.50 / 382.22 | 5.320 |
| EXReader after | 132.76 / 329.50 / 421.76 | 5.949 | 122.95 / 295.27 / 375.79 | 5.325 |
| PDFium | 141.16 / 400.79 / 587.23 | 7.345 | 125.59 / 350.33 / 543.01 | 6.504 |
| MuPDF | 153.23 / 408.98 / 557.07 | 7.803 | 133.61 / 356.96 / 511.59 | 6.823 |

The fresh-process tail is sensitive to one slow reference run. On register39-0024 the earlier library took 567.19 and 478.28 ms for the two timed opens and renders. Its unpinned eight-round median was 293.50 ms. The approximately 101 ms drop in fresh P99 did not repeat. The two builds' unpinned totals differed by 5.56 ms. In those rotations P95 increased by 1.77 ms and P99 fell by 6.43 ms. The three usual price tables moved by less than 2 ms each. Fresh first-page P95 / P99 went from 57.05 / 67.56 to 49.63 / 63.92 ms.

The [fixed-core rotation](fixed-fax.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 141.83 | 334.70 | 440.01 | 6.214 | 20 / 40 |
| EXReader after | 139.89 | 337.14 | 439.01 | 6.211 | — |
| PDFium | 148.54 | 423.97 | 642.75 | 7.298 | 33 / 40 |
| MuPDF | 143.47 | 397.66 | 609.68 | 7.806 | 36 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 224.65 → 231.58 | 4 / 8 | 262.91 → 261.33 | 5 / 8 | 321.88 / 397.20 |
| acl24-0003 | 308.08 → 308.68 | 3 / 8 | 347.97 → 350.86 | 2 / 8 | 373.22 / 549.00 |
| acl24-0016 | 172.10 → 173.72 | 3 / 8 | 194.87 → 198.54 | 2 / 8 | 174.89 / 212.85 |
| alg-0007 | 258.22 → 259.95 | 3 / 8 | 291.28 → 289.83 | 6 / 8 | 324.06 / 335.71 |
| prices-0002 | 227.47 → 227.72 | 4 / 8 | 263.46 → 263.08 | 3 / 8 | 292.60 / 284.09 |
| prices-0003 | 243.88 → 244.77 | 5 / 8 | 289.39 → 286.30 | 5 / 8 | 288.40 / 281.53 |
| prices-0016 | 234.46 → 232.93 | 5 / 8 | 256.23 → 260.21 | 3 / 8 | 281.23 / 278.42 |
| register39-0003 | 382.22 → 375.79 | 5 / 8 | 440.01 → 439.01 | 3 / 8 | 642.75 / 609.68 |

On the fixed processor the two sums differed by 3.33 ms. The new library was faster on 20 of 40 documents, with P95 up 2.44 ms and P99 down 1.00 ms. These numbers give no evidence of an overall gain on this panel. Both tail measurements stayed below the corresponding PDFium and MuPDF times.

The [targeted diagnostic run](focus-fax.jsonl) used the same four libraries on logical processor 6. Each file has a warm-up and eight balanced rounds. Bitmap times stop when rendering produces each native bitmap. RGBA times also include the adapter's conversion and copy. Both include opening and page geometry. Each row reports the median for a whole document. Faster counts pairs where EXReader beat its previous build.

| Document | Pages | Output | Before (ms) | After (ms) | Faster | PDFium (ms) | MuPDF (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| prices-0043 | 34 | RGBA | 662.03 | 355.46 | 8 / 8 | 391.35 | 392.21 |
| prices-0043 | 34 | Bitmap | 637.14 | 330.04 | 8 / 8 | 286.94 | 276.39 |
| prices-0181 | 34 | RGBA | 760.75 | 399.41 | 8 / 8 | 587.87 | 588.86 |
| prices-0181 | 34 | Bitmap | 736.71 | 373.94 | 8 / 8 | 484.79 | 479.58 |
| prices-0160 | 35 | RGBA | 665.14 | 353.47 | 8 / 8 | 388.30 | 390.59 |
| prices-0160 | 35 | Bitmap | 637.86 | 328.32 | 8 / 8 | 287.34 | 278.99 |
| prices-0240 | 36 | RGBA | 770.51 | 403.85 | 8 / 8 | 591.82 | 613.85 |
| prices-0240 | 36 | Bitmap | 743.33 | 376.58 | 8 / 8 | 489.39 | 492.08 |
| rieti-0117 | 56 | RGBA | 2350.21 | 1078.35 | 8 / 8 | 1507.30 | 1559.81 |
| rieti-0117 | 56 | Bitmap | 2298.06 | 1028.12 | 8 / 8 | 1321.83 | 1352.70 |
| rieti-0124 | 30 | RGBA | 2780.69 | 2035.35 | 8 / 8 | 2675.79 | 1489.59 |
| rieti-0124 | 30 | Bitmap | 2754.97 | 2010.02 | 8 / 8 | 2526.95 | 1377.10 |

The six selected documents improved in all 48 paired rounds. The sum of RGBA medians fell 42.1%, from 7.989 to 4.626 s. The four price tables improved by 46.3% to 47.6%. All six finished ahead of PDFium and five ahead of MuPDF. MuPDF retained a 546 ms lead on rieti-0124. The first pages changed by less than half a millisecond each. PDFium opened both papers to their first complete page substantially faster.

When timing stopped at bitmap creation, EXReader led both alternatives on three of the six documents. On prices-0043 and prices-0160 it trailed by 41 to 54 ms. The bitmap totals were 4.447 s for EXReader, 5.397 s for PDFium and 4.257 s for MuPDF. These documents were chosen for diagnosis and do not represent an independent sample.

New native tests check a 101-column strip with horizontal, vertical and pass modes, both bit polarities, optional byte alignment and truncated input. Another compares odd-width scans against an independent integer grid. A third checks transparent stencil pixels, a short work budget and cancellation. All three also passed on the original code.

The decoder comparison covered 80,000 cases per variant. The reference completed 15,972 cases, reached the work limit on 16,000, cancelled 15,993 and reported format errors on 32,035. In 29 generated Group 3 cases, byte padding can also be read as end-of-line bits. For those cases the comparison used the original decoder’s result. Status, message, bytes consumed, work, polls and output matched. Both vector and portable preview builds matched on 12,000 cases, including 448,897 repeated rows. The stencil comparison covered 32,000 cases, including 24,952 completed images, 4,157 limits and 2,891 cancellations.

All 605 native tests passed. The [full regression](regression-fax.jsonl) matched all pixel and text digests for 2,000 documents and 40,280 pages, including seven white pages and one existing U+FFFD. The WASM module measured 2,418,909 bytes raw and 1,030,602 bytes with Brotli. Direct and worker rendering, streaming, teardown and cancellation passed under Node. Checked-in release bundles are unchanged.

## ICC image rows and repeated samples · 2026-12-16 UTC

Windows x64 Release build [954b7fde3](https://github.com/NoGod3524/EXReader/commit/954b7fde30a0e570199898d7bf50902d871e8d92) compared with [081bf21ce](https://github.com/NoGod3524/EXReader/commit/081bf21ced4d295a10a6407fc1718238a5d028df).

Large RGB plots use the same primary color slots in a smaller table. A valid bit fits next to a 24-bit key. On this build each entry fell from 24 to 8 bytes and the large table fell from 6 to 2 MiB. Its eligibility, bucket count and overwrite order stayed the same. Consecutive pending misses for one key share a conversion. A matching row can reuse output only after a row consisting entirely of hits. Sampling, pending conversion charges and cancellation points are unchanged. The range checks in the batch path avoid redundant clamps in the interior and retain the original handling of signed zero and exceptional values.

In a six-round comparison on processor 6 the chosen variant won 34 of 42 pairs. Its medians fell from 2920.94 to 2256.64 ms on acl24-0139, 2193.99 to 1472.78 ms on acl24-0006 and 216.88 to 193.19 ms on acl24-0016. On acl24-0003 it lost six pairs and the median increased by 1.09 ms. A second cache for displaced colors helped the first paper in a preliminary run and cost more on the second. Extending the scan for identical samples to in-place JPEG pixels also gave mixed results. Neither change was selected.

The [measurement update](https://github.com/NoGod3524/EXReader/commit/f1808dd2299c50bffcf5dae449b38f8544991b09) adds optional timing for bitmap production and first-page delivery. It also supports separate, named diagnostic files and a partition of the 2,000-file set without overlap. These files form a regression corpus. Targeted documents were chosen from earlier profiles and are reported separately from the original panel.

The [fresh workers](native-colorrows.jsonl) and [eight rotations](repeat-colorrows.jsonl) measured opening and rendering all 595 pages of 40 documents to RGBA at 640 px wide. P95 is the third slowest document and P99 is the slowest. Each sum uses per-document medians.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 129.28 / 325.52 / 427.31 | 6.074 | 135.46 / 329.91 / 401.60 | 5.830 |
| EXReader after | 122.89 / 326.84 / 427.51 | 6.034 | 132.34 / 333.58 / 388.01 | 5.783 |
| PDFium | 139.45 / 377.29 / 671.75 | 7.445 | 134.50 / 405.32 / 541.41 | 6.980 |
| MuPDF | 143.98 / 438.40 / 565.78 | 7.834 | 155.61 / 361.95 / 543.93 | 7.392 |

The new build won 26 of 40 unpinned medians. P99 improved by 13.59 ms. P95 rose by 3.67 ms as the third slowest file changed from acl24-0003 to register39-0024. The largest repeat improvement among the four tracked papers was 18.02 ms on acl24-0016, still 23.11 ms behind PDFium. The three price tables changed by −1.63, +6.71 and +2.29 ms. Fresh workers showed almost no change in whole-document tail latency. First-page P95 / P99 went from 61.45 / 73.74 to 67.82 / 72.40 ms.

The [fixed-core rotation](fixed-colorrows.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 142.84 | 337.20 | 448.40 | 6.243 | 28 / 40 |
| EXReader after | 138.78 | 332.23 | 453.93 | 6.190 | — |
| PDFium | 147.56 | 428.30 | 646.12 | 7.299 | 33 / 40 |
| MuPDF | 149.06 | 393.97 | 606.05 | 7.777 | 37 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 226.46 → 224.63 | 4 / 8 | 261.96 → 264.13 | 3 / 8 | 319.61 / 393.07 |
| acl24-0003 | 329.91 → 338.90 | 4 / 8 | 366.83 → 359.85 | 7 / 8 | 391.93 / 566.22 |
| acl24-0016 | 226.30 → 208.28 | 7 / 8 | 224.48 → 202.77 | 8 / 8 | 178.27 / 217.30 |
| alg-0007 | 263.16 → 263.23 | 6 / 8 | 298.24 → 296.77 | 5 / 8 | 341.68 / 348.14 |
| prices-0002 | 231.74 → 230.11 | 5 / 8 | 267.54 → 272.12 | 2 / 8 | 300.17 / 298.05 |
| prices-0003 | 256.70 → 263.41 | 4 / 8 | 277.23 → 276.22 | 5 / 8 | 285.05 / 281.19 |
| prices-0016 | 277.36 → 279.65 | 0 / 8 | 264.86 → 265.09 | 4 / 8 | 294.59 / 295.10 |
| register39-0003 | 401.60 → 388.01 | 6 / 8 | 448.40 → 453.93 | 4 / 8 | 646.12 / 606.05 |
| register39-0024 | 335.12 → 333.58 | 5 / 8 | 337.20 → 332.23 | 6 / 8 | 428.30 / 363.03 |
| rieti-0003 | 146.07 → 148.18 | 5 / 8 | 180.34 → 175.65 | 8 / 8 | 147.56 / 183.37 |

With one logical processor, P95 fell by 4.97 ms and P99 rose by 5.53 ms. The slowest file, register39-0003, split the eight pairs evenly. On the paper acl24-0016 the new build won all eight rounds. Its median beat MuPDF by 14.53 ms and trailed PDFium by 24.50 ms. Across the three schedules EXReader led both references at P95 and P99 on the original panel, with mixed changes against its own previous build.

The [targeted diagnostic run](focus-colorrows.jsonl) used the same four libraries on logical processor 6. Each file has a warm-up and eight balanced rounds. Bitmap times stop when rendering produces each native bitmap. RGBA times also include the adapter's conversion and copy. Both include opening and page geometry. Each row reports the median for a whole document. Faster counts pairs where EXReader beat its previous build.

| Document | Pages | Output | Before (ms) | After (ms) | Faster | PDFium (ms) | MuPDF (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0139 | 16 | RGBA | 2734.50 | 2168.07 | 7 / 8 | 658.57 | 826.99 |
| acl24-0139 | 16 | Bitmap | 2722.32 | 2156.14 | 7 / 8 | 596.09 | 762.52 |
| acl24-0006 | 20 | RGBA | 2186.92 | 1506.04 | 8 / 8 | 665.59 | 542.43 |
| acl24-0006 | 20 | Bitmap | 2171.05 | 1488.24 | 8 / 8 | 586.12 | 458.95 |

The two additional papers improved in 15 of 16 pairs. Whole-document medians fell by 20.7% and 31.1%. Both still took more than twice as long as either reference, including when the comparison stopped at bitmap creation. The first page of acl24-0006 fell from 111.40 to 74.91 ms. The first page of acl24-0139 stayed near 25.9 ms.

The new tests compare ICC gray and RGB images against scalar transforms, including a change within a repeated row, collisions between distinct colors, reversed Decode ranges and an exact work limit. They also passed on the original implementation. An isolated comparison reproduced the output, charges and status on 64,825 rows, including 6,845 budget failures, 817 cancellations and 4,693 reusable repeats. Every batch retained its transform and poll. The number of samples sent for conversion fell from 2,429,711 to 2,310,675 in the comparison.

All 605 native tests passed. The [complete regression](regression-colorrows.jsonl) matched all prior pixel and text digests for 2,000 documents and 40,280 pages, including seven white pages and one existing U+FFFD. The web module measured 2,417,348 bytes raw and 1,029,643 with Brotli. Direct and worker rendering, streaming, teardown and cancellation passed under Node. Checked-in release bundles are unchanged.

## Embedded fonts across pages and clear glyph pixels · 2026-12-16 UTC

[Engine e9ce7b154](https://github.com/NoGod3524/EXReader/commit/e9ce7b154f7175ad188d565e6c30574004f6035f) is compared with a Release rebuild of [744700064](https://github.com/NoGod3524/EXReader/commit/744700064da437903fe08c663f1755beb6393ec4). Papers with many embedded subsets were reopening the same font programs on successive pages. Eligible in-memory documents can now keep up to 32 small Type 1 faces between pages. Each program is limited to 64 KiB. Lookup checks the dictionary, face index, size and all program bytes. Each resource gets a separate wrapper. Reuse resets the original character map and transform and creates a fresh size for hinting. Variable fonts, nested painters, range-backed files and active progress or cancellation callbacks take the usual path.

The 2 MiB limit covers retained copies of the programs, the table, and allocations made through the private FreeType allocator, including its bookkeeping. It applies after each draw, so it never cuts off allocations needed to finish a page. During a separate instrumented run on 20 documents, 12 opened that cache. The largest retained amount was 1,976,676 bytes on alg-0024. All 271 cached faces were destroyed and every private library balanced its allocator at file close. The measurement excludes the system allocator's own overhead and the rest of the renderer.

For an opaque black glyph on a clear RGBA pixel, RGB is already zero. The renderer stores only the alpha byte. Colored transparent pixels, overlaps, clips and coverage curves keep their existing behavior. Four variants that retained extra glyph bitmaps showed no consistent advantage across the papers. A second index for evicted substitute glyphs helped one scan but slowed register39-0024. Neither is enabled.

In development, the 2 MiB build won 69 of 81 paired measurements across nine documents on logical processor 6. Medians fell from 333.15 to 309.52 ms on alg-0007, 270.65 to 248.73 ms on acl24-0002, 362.03 to 346.52 ms on acl24-0003, and 655.38 to 611.15 ms on the additional 50-page paper alg-0024. On prices-0003 the median rose from 271.27 to 271.46 ms. A 4 MiB limit gave no consistent further reduction. These comparisons informed selection and are separate from the following measurements.

The [fresh workers](native-bookfaces.jsonl), [eight rotations](repeat-bookfaces.jsonl) and [fixed-processor rotations](fixed-bookfaces.jsonl) rendered all 595 pages of the same 40 documents at a width of 640 px, including delivery of RGBA bytes. P95 is the third slowest document and P99 is the maximum. A total is the sum of per-file medians.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 133.84 / 350.94 / 416.96 | 6.339 | 123.51 / 298.46 / 384.93 | 5.609 |
| EXReader after | 133.60 / 345.29 / 457.96 | 6.223 | 121.31 / 289.44 / 391.42 | 5.467 |
| PDFium | 147.64 / 481.37 / 762.12 | 7.915 | 128.45 / 340.11 / 532.12 | 6.591 |
| MuPDF | 149.53 / 444.74 / 563.50 | 7.984 | 144.19 / 354.50 / 509.28 | 6.924 |

The unpinned rotations favored the new build on 32 files. Whole-document P95 fell by 9.02 ms and total time fell by 142 ms. P99 rose by 6.49 ms on register39-0003. All three price-table medians increased, by 1.04 to 6.76 ms. The two largest fresh-process slowdowns occurred on register39-0003 and acl24-0003. Fresh first-page P95 / P99 changed from 69.81 / 79.42 to 70.94 / 77.99 ms.

The [fixed-core rotation](fixed-bookfaces.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 142.16 | 334.30 | 443.05 | 6.399 | 36 / 40 |
| EXReader after | 140.75 | 327.70 | 436.35 | 6.197 | — |
| PDFium | 148.32 | 415.23 | 646.68 | 7.270 | 33 / 40 |
| MuPDF | 143.73 | 389.93 | 606.89 | 7.757 | 35 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 239.27 → 231.35 | 7 / 8 | 272.98 → 255.06 | 8 / 8 | 305.00 / 374.69 |
| acl24-0003 | 319.37 → 306.80 | 6 / 8 | 366.30 → 352.50 | 7 / 8 | 377.18 / 557.89 |
| acl24-0016 | 195.73 → 190.56 | 7 / 8 | 229.49 → 219.25 | 8 / 8 | 175.48 / 213.14 |
| alg-0007 | 286.35 → 266.12 | 7 / 8 | 320.58 → 292.69 | 8 / 8 | 327.85 / 334.48 |
| prices-0002 | 268.33 → 269.37 | 5 / 8 | 266.01 → 262.60 | 6 / 8 | 289.72 / 285.12 |
| prices-0003 | 268.66 → 275.42 | 5 / 8 | 282.35 → 282.17 | 6 / 8 | 287.37 / 279.94 |
| prices-0016 | 233.53 → 235.42 | 3 / 8 | 262.43 → 262.05 | 5 / 8 | 282.38 / 279.57 |
| register39-0003 | 384.93 → 391.42 | 3 / 8 | 443.05 → 436.35 | 6 / 8 | 646.68 / 606.89 |
| register39-0024 | 298.46 → 289.44 | 7 / 8 | 334.30 → 327.70 | 6 / 8 | 415.23 / 353.82 |
| rieti-0008 | 269.54 → 260.79 | 7 / 8 | 307.43 → 297.60 | 6 / 8 | 322.20 / 350.62 |

On a fixed processor the four papers improved in 31 of 32 pairs. The price tables improved in 17 of 24, with only 0.18 to 3.41 ms less time at the median. The largest remaining gap to PDFium among the four papers was 43.77 ms on acl24-0016.

A [separate experiment](fresh-check-bookfaces.csv) revisited the two large fresh-process outliers, one table and one paper. For each file and scheduling mode it ran six pairs of new native processes, alternating the build that ran first. Each process opened and rendered the document three times. The first pass was a warm-up. The times below are medians of the two-pass means, including open. The last columns count pairs where the new build finished sooner and give median process peak memory. The test checked the hashes of both libraries, each input, and the resulting pixels and text against the fresh run.

| Document | Default (ms) | Faster | Peak (MiB) | Fixed (ms) | Faster | Peak (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| register39-0003 | 441.05 → 406.75 | 4 / 6 | 131.02 → 130.87 | 439.36 → 429.45 | 6 / 6 | 130.73 → 130.92 |
| acl24-0003 | 365.64 → 342.52 | 5 / 6 | 111.69 → 112.45 | 379.46 → 356.90 | 6 / 6 | 111.67 → 112.11 |
| prices-0003 | 260.64 → 257.63 | 3 / 6 | 38.13 → 38.26 | 277.15 → 278.78 | 3 / 6 | 37.90 → 38.21 |
| alg-0007 | 308.38 → 295.59 | 5 / 6 | 54.31 → 55.69 | 334.54 → 303.40 | 4 / 6 | 54.31 → 55.60 |

The fresh P99 regression did not recur at the median on register39-0003, which improved in ten of twelve pairs. The two papers improved in twenty of twenty-four pairs. Prices-0003 split evenly on each schedule. Repeating the slow cases helps distinguish scheduling variation from consistent changes but does not replace the original measurements.

The 605 native tests passed. Native coverage includes 40 simultaneous face checkouts, repeated size changes, a painted background and the callback path. An isolated glyph comparison exercised 160,000 draws per implementation including 150,005 completed, 3,641 limited and 6,354 cancelled draws. The [full regression](regression-bookfaces.jsonl) reproduced every pixel and text digest on 2,000 documents and 40,280 pages. This includes seven white pages and one existing U+FFFD.

In the browser build, the bundled CMYK profile stores high and low bytes of 16-bit differences separately. The generator reads the actual channel count for each color grid. This reduced the compressed table from 126,566 to 104,408 bytes. The generator and a separate C check using the engine's miniz decoder restored the exact 227,488 profile bytes. The existing compiler settings, raw size limit and Brotli limit were preserved. The module was 2,411,593 bytes raw and 1,030,613 bytes with Brotli. Direct, worker, streaming, teardown and cancellation tests passed under Node. Release bundles are unchanged.

## Digit outlines and narrow fills · 2026-12-16 UTC

[Engine 08dad3a8b](https://github.com/NoGod3524/EXReader/commit/08dad3a8b) is paired with a Release rebuild of [10ce7f334](https://github.com/NoGod3524/EXReader/commit/10ce7f334). On prices-0003, 81,204 of 122,128 document outline hits repeated the same scale and baseline within a page. None of those repetitions shared both horizontal and vertical subpixel offsets with the preceding placement in that slot. Rounding the positions to reuse a bitmap would change the digits. Three alternatives that cached vertical interpolation coefficients while recomputing the exact horizontal position added overhead, so the renderer retains no new geometry cache.

The curve walker batches accounting only until the next cancellation check. It reverts to single-node charges near the remaining work limit. SSE2 can test two cubic controls against the chord in parallel. The shortcut only applies at the existing 1/8-pixel tolerance. It accepts interior projections safely below that distance and rejects points clearly too far from the line. The original segment projection decides near ties, short chords and ambiguous endpoints. The scan converter maps both edge endpoints to quarter rows and intersects narrow spans with four or eight pixels at a time. Partial lengths still round once to float before accumulation.

In a nine-round development comparison on logical processor 6 the final candidate reduced prices-0002 from 270.75 to 251.61 ms, prices-0003 from 286.22 to 270.92 ms and prices-0016 from 273.24 to 259.32 ms. It won 26 of those 27 comparisons. The median for alg-0007 fell from 324.98 to 311.48 ms. The change on acl24-0016 was small in the opposite direction, from 220.92 to 221.37 ms.

The [fresh processes](native-typeset.jsonl), [eight rotations](repeat-typeset.jsonl) and [fixed-core rotations](fixed-typeset.jsonl) used the same 40 documents, 595 pages and width of 640 px. P95 is the third slowest document and P99 is the slowest. The sums include one median per document.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 134.78 / 378.59 / 480.13 | 6.728 | 128.38 / 358.93 / 428.98 | 6.556 |
| EXReader after | 159.65 / 370.70 / 437.03 | 6.672 | 127.97 / 365.11 / 422.16 | 6.453 |
| PDFium | 148.07 / 448.53 / 660.18 | 8.084 | 142.05 / 442.28 / 576.31 | 7.399 |
| MuPDF | 206.56 / 489.80 / 672.91 | 8.861 | 153.64 / 422.62 / 539.58 | 7.764 |

Fresh-process P95 fell by 7.89 ms and P99 by 43.10 ms, with a higher P50. Fresh first-page P95 / P99 went from 60.82 / 77.90 to 69.17 / 78.04 ms. PDFium recorded 74.05 / 277.78 ms and MuPDF 106.58 / 282.44 ms. In the unpinned rotations, whole-document P95 increased by 6.18 ms on acl24-0003. P99 improved by 6.82 ms. EXReader finished ahead of its previous build on 25 of 40 documents, PDFium on 31 and MuPDF on 35.

The [fixed-core rotation](fixed-typeset.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 144.32 | 346.61 | 460.67 | 6.590 | 25 / 40 |
| EXReader after | 142.23 | 344.07 | 457.84 | 6.523 | — |
| PDFium | 145.73 | 419.45 | 640.66 | 7.381 | 31 / 40 |
| MuPDF | 148.67 | 393.81 | 601.64 | 7.904 | 33 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 300.88 → 291.32 | 4 / 8 | 283.85 → 284.08 | 4 / 8 | 319.50 / 391.63 |
| acl24-0003 | 358.93 → 365.11 | 4 / 8 | 383.31 → 378.95 | 5 / 8 | 386.39 / 560.80 |
| acl24-0016 | 257.65 → 257.34 | 3 / 8 | 239.48 → 236.46 | 5 / 8 | 188.71 / 218.80 |
| alg-0007 | 338.73 → 322.72 | 7 / 8 | 336.02 → 327.36 | 6 / 8 | 329.94 / 349.29 |
| prices-0002 | 281.87 → 260.48 | 8 / 8 | 283.67 → 272.44 | 7 / 8 | 294.77 / 294.68 |
| prices-0003 | 280.13 → 255.51 | 8 / 8 | 301.50 → 281.29 | 8 / 8 | 285.80 / 279.29 |
| prices-0016 | 289.16 → 264.94 | 7 / 8 | 287.89 → 269.39 | 8 / 8 | 303.48 / 299.14 |
| register39-0003 | 428.98 → 422.16 | 6 / 8 | 460.67 → 457.84 | 6 / 8 | 640.66 / 601.64 |
| register39-0024 | 368.96 → 389.27 | 4 / 8 | 346.61 → 344.07 | 4 / 8 | 419.45 / 363.70 |
| rieti-0008 | 329.51 → 330.23 | 4 / 8 | 317.22 → 320.31 | 3 / 8 | 338.03 / 366.68 |

The three price tables improved in 23 of 24 paired measurements on each schedule. Their unpinned medians were lower than both other engines. With the fixed processor, prices-0003 still trailed MuPDF by 2.00 ms, and the paper acl24-0016 trailed PDFium by 47.75 ms and MuPDF by 17.66 ms. All of the comparisons above include producing RGBA bytes. Conversion and transfer costs differ across readers, so they cannot establish which rasterizer alone is fastest.

The [full regression](regression-typeset.jsonl) matched every pixel and text digest across 2,000 files and 40,280 pages. Seven white pages and one source replacement character were unchanged. All 605 native tests passed. The WASM build was 2,436,382 bytes raw and 1,046,704 bytes with Brotli. Direct, worker, streaming and cancellation tests passed under Node. The checked-in release bundle is unchanged.

An isolated comparison of 765 values around half-byte coverage boundaries found 127 differences under GCC x87 extended evaluation and zero with SSE. The [portability fix](https://github.com/NoGod3524/EXReader/commit/39884a768315ceae01b51531bbef17fbd396c5f3) retains the original arithmetic when the compiler can evaluate float expressions in wider precision. It also tests partially transparent fills, work charges and the row where cancellation stops a draw. The timing files identify the original measured commit. After the fix, the Windows DLL code, read-only data, data and unwind sections matched its build byte for byte, as did the entire WASM file. Both floating-point configurations matched the reference on 280,000 isolated fills and 169,200 curve cases each. All 605 tests and the complete PDF regression also passed on the corrected build.

## Paired mask sampling and scan rows · 2026-12-16 UTC

[Engine 90c2a3deb](https://github.com/NoGod3524/EXReader/commit/90c2a3deb) is paired with a Release rebuild of [3aba938b5](https://github.com/NoGod3524/EXReader/commit/3aba938b5). On acl24-0003 the previous renderer sampled over 2.4 million aligned color and soft-mask taps. The corresponding count on prices-0016 exceeded 1.5 million. The new path computes the two horizontal and vertical indices separately. A zero mask contributes no color. Fully opaque taps use exact integer sums. Any fractional tap restores the original four-sample arithmetic, including matte correction. Shape-dependent groups use the general path.

On x86-64, opaque interpolated rows unpack four adjacent source pixels at a time and combine weights for shared samples. Half-byte ties still use the double-precision path. JPEG blocks with no AC coefficients use the DC result when the pinned decoder has selected its SSE2 kernel. The original scan plane storage policy is unchanged. In two fresh workers per variant on each of three scans, keeping an extra luma plane increased median peak working set by about 2 MiB. That alternative was dropped.

A ten-round fixed-core development comparison on seven selected documents reduced acl24-0003 from 422.65 to 369.46 ms and prices-0016 from 317.70 to 281.16 ms, with ten paired wins each. Results were mixed on other documents. The same build took 343.40 vs 337.78 ms on alg-0007 and 267.04 vs 258.02 ms on acl24-0016. These exploratory runs informed candidate selection. The following three measurements used the final DLL and retained every document.

The [fresh workers](native-sampling.jsonl), [eight rotations](repeat-sampling.jsonl) and [fixed-processor rotations](fixed-sampling.jsonl) used the same 40 documents and 595 pages at width 640. Each rank is taken over one whole-document median per file. P95 is the third slowest and P99 is the maximum.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 135.59 / 390.03 / 429.54 | 7.160 | 124.66 / 358.64 / 528.02 | 6.846 |
| EXReader after | 120.90 / 415.46 / 420.22 | 7.007 | 128.24 / 350.36 / 488.11 | 6.708 |
| PDFium | 149.26 / 476.24 / 647.89 | 8.382 | 144.88 / 472.73 / 682.60 | 7.850 |
| MuPDF | 215.57 / 488.30 / 548.47 | 9.012 | 130.67 / 507.04 / 652.74 | 8.222 |

In the rotated run, the candidate improved P95 by 8.28 ms and P99 by 39.91 ms. Its total fell by 138 ms. Gains were concentrated in slow documents. P50 rose by 3.58 ms and 16 of 40 files were faster than the previous DLL. Taking the ranks separately in each rotation, the candidate beat the previous P95 in all eight and its P99 in six. Against PDFium those counts were eight and eight, against MuPDF eight and seven. The highest individual EXReader time was 742.6 ms. It remains in the raw measurements.

Fresh workers gave a different result. P95 rose by 25.43 ms even as P99 fell by 9.32 ms. In two runs per worker acl24-0003 rose from 374.53 to 418.02 ms and alg-0007 rose from 390.03 to 415.46 ms. First-page P95 / P99 went from 71.28 / 79.47 to 75.23 / 82.23 ms. PDFium and MuPDF recorded 72.63 / 304.34 and 118.19 / 334.65 ms respectively.

The [fixed-core rotation](fixed-sampling.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 149.34 | 371.13 | 463.70 | 6.831 | 20 / 40 |
| EXReader after | 145.49 | 341.35 | 444.46 | 6.700 | — |
| PDFium | 145.70 | 412.28 | 632.72 | 7.384 | 26 / 40 |
| MuPDF | 164.76 | 455.72 | 594.38 | 7.891 | 30 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 327.30 → 330.19 | 3 / 8 | 327.47 → 328.62 | 2 / 8 | 370.14 / 455.72 |
| acl24-0003 | 504.21 → 460.12 | 8 / 8 | 428.98 → 381.68 | 8 / 8 | 372.66 / 546.88 |
| acl24-0016 | 233.25 → 226.40 | 4 / 8 | 230.01 → 232.01 | 3 / 8 | 177.17 / 215.33 |
| alg-0007 | 290.78 → 294.50 | 1 / 8 | 330.75 → 341.07 | 3 / 8 | 332.47 / 339.40 |
| prices-0002 | 322.81 → 318.28 | 8 / 8 | 284.45 → 272.98 | 8 / 8 | 270.60 / 268.42 |
| prices-0003 | 349.78 → 350.36 | 3 / 8 | 299.14 → 314.15 | 2 / 8 | 294.56 / 278.94 |
| prices-0016 | 283.38 → 265.03 | 7 / 8 | 335.70 → 302.18 | 8 / 8 | 301.31 / 301.80 |
| register39-0003 | 528.02 → 488.11 | 6 / 8 | 463.70 → 444.46 | 7 / 8 | 632.72 / 594.38 |
| register39-0001 | 358.31 → 340.66 | 7 / 8 | 371.13 → 341.35 | 6 / 8 | 478.30 / 404.27 |
| register39-0024 | 319.16 → 309.80 | 7 / 8 | 340.71 → 333.69 | 7 / 8 | 412.28 / 364.89 |
| rieti-0008 | 358.64 → 343.91 | 8 / 8 | 308.14 → 301.83 | 7 / 8 | 318.85 / 344.04 |

The fixed-core P95 and P99 fell by 29.78 and 19.24 ms. Each was lower than both other engines. On individual rotations EXReader won eight P95 and seven P99 comparisons against each other engine. The candidate improved both the paper acl24-0003 and the table prices-0016 in all eight comparisons with the previous DLL. On prices-0016 the medians of all three current engines were within 0.87 ms. The other price tables still trailed both, and prices-0003 took 15.01 ms longer than the previous build. The papers alg-0007 and acl24-0016 also regressed on this processor.

The [2,000-file regression](regression-sampling.jsonl) retained every pixel and text digest across 40,280 pages, seven white pages and one replacement character in the source. All 605 native tests passed. The new cases use a doubled mask grid to force a separate sampling path and check output bytes, row padding, partial alpha, gray compositing, work exhaustion and cancellation. Additional isolated checks compared the filtered rows with double sampling for 19.2 million outputs and checked 600,000 translucent fallbacks. The constant-block calculation matched the decoder on all 65,536 signed 16-bit DC values. The WASM rebuild passed direct, worker and range tests under Node (2,436,099 bytes raw, 1,046,854 Brotli). Release bundles are unchanged.

## Embedded profiles and text buffers · 2026-12-16 UTC

[Engine f80e4d374](https://github.com/NoGod3524/EXReader/commit/f80e4d374) was compared with a Release rebuild of [4b28776cc](https://github.com/NoGod3524/EXReader/commit/4b28776cc). Instrumented runs on the previous build put about 13% of alg-0007 in color-space selection. Another paper used the same 3,144 profile bytes in fourteen different streams. Profiling also showed that small text fills never reused the canvas scratch arrays. The allocator starts at 64 contours and the retention check was capped at 32.

A read-only memory-backed PDF can retain at most four top-level ICC transforms with up to 4 MiB of profile data and measured transform storage in total. Each profile must fit 64 KiB. The decoder still reads the stream, checks the current dictionary and Range, and charges the original color model and sample costs. Reuse requires matching profile bytes, channel count and requested rendering intents. Operations with cancellation or progress callbacks bypass this cache. The file and each live color space hold their own references.

A fixed bitmap can now reuse one pair of fill arrays. Each page-local shape slot can hold up to 96 points and 12 contours. Six nearby slots are probed. When only the width of an embedded glyph changes, the exact vertical positions can be retained. At 640 px a seven-round comparison on nine selected documents gave lower median times on all nine. The 160-point experiment used larger temporary arrays and did not consistently improve on 96 points.

The [fresh tests](native-paintreuse.jsonl), [rotations](repeat-paintreuse.jsonl) and [fixed-core rotations](fixed-paintreuse.jsonl) cover the same 40 regression documents. The nearest-rank P95 is the third slowest document and P99 is the maximum. The sums use one median per document.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 157.36 / 413.87 / 684.68 | 7.311 | 122.09 / 342.59 / 405.69 | 6.264 |
| EXReader after | 131.61 / 393.00 / 993.57 | 7.202 | 123.95 / 319.19 / 403.62 | 5.974 |
| PDFium | 151.17 / 432.68 / 601.90 | 7.493 | 123.56 / 361.04 / 523.45 | 6.660 |
| MuPDF | 157.55 / 473.03 / 749.17 | 8.456 | 133.78 / 351.66 / 505.17 | 7.006 |

The unpinned rotation reduced P95 by 6.8% and the sum by 4.6%. It also increased P50 by 1.86 ms. EXReader was faster on 29 of 40 documents against PDFium and 32 of 40 against MuPDF. In particular, alg-0007 and prices-0003 finished faster than either comparison engine. The worst fresh-process time increased from 684.68 to 993.57 ms, behind both comparison engines. New-process first-page P95 rose from 86.07 to 87.11 ms while first-page P99 fell from 150.86 to 130.19 ms.

The [fixed-core rotation](fixed-paintreuse.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 142.56 | 387.36 | 457.75 | 7.015 | 32 / 40 |
| EXReader after | 140.27 | 349.66 | 449.45 | 6.641 | — |
| PDFium | 140.41 | 418.89 | 632.43 | 7.142 | 26 / 40 |
| MuPDF | 145.18 | 395.56 | 587.11 | 7.651 | 31 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 258.33 → 240.30 | 7 / 8 | 296.92 → 275.79 | 8 / 8 | 303.44 / 379.62 |
| acl24-0003 | 401.98 → 395.42 | 7 / 8 | 457.75 → 433.64 | 8 / 8 | 378.72 / 555.81 |
| acl24-0016 | 281.32 → 227.12 | 8 / 8 | 289.15 → 231.63 | 8 / 8 | 178.71 / 216.50 |
| alg-0007 | 327.44 → 290.35 | 8 / 8 | 387.36 → 337.56 | 8 / 8 | 335.11 / 338.24 |
| prices-0002 | 319.80 → 304.13 | 8 / 8 | 306.31 → 286.94 | 8 / 8 | 272.90 / 275.13 |
| prices-0003 | 295.01 → 282.52 | 8 / 8 | 319.15 → 303.56 | 8 / 8 | 269.54 / 263.29 |
| prices-0016 | 292.54 → 282.97 | 7 / 8 | 328.29 → 312.30 | 8 / 8 | 286.25 / 282.97 |
| register39-0003 | 405.69 → 403.62 | 5 / 8 | 457.18 → 449.45 | 6 / 8 | 632.43 / 587.11 |
| register39-0024 | 342.59 → 316.51 | 7 / 8 | 370.58 → 349.66 | 8 / 8 | 418.89 / 355.81 |
| rieti-0003 | 187.62 → 157.32 | 8 / 8 | 241.35 → 193.92 | 8 / 8 | 140.41 / 175.30 |
| rieti-0008 | 287.86 → 279.11 | 8 / 8 | 333.89 → 316.98 | 8 / 8 | 322.57 / 349.12 |

On processor 6, alg-0007 improved by 12.9% and acl24-0016 by 19.9%. Each of the three ACL papers, alg-0007 and three price tables was faster than the previous build in every pair. The fixed-core P95 decreased by 37.70 ms. On individual files the lead varied. EXReader took 2.45 ms longer than PDFium on alg-0007 and trailed both comparison engines on all three price tables.

The fresh process for rieti-0008 took 1,155.52 and 831.63 ms on its two trials. register39-0003 also ran slower than its paired reference. To check whether these results persisted, a separate [fresh-process comparison](fresh-check-paintreuse.csv) repeated both documents. Each processor setting had six pairs of workers per document. Order alternated within each pair series. The workers used the same independent benchmark, two whole-book trials per new process, with the same file and DLL digests. The table reports medians and ranges of the two-trial process averages. Each worker's pixels and text were checked against the original panel. These targeted measurements are separate from the panel ranks.

| Document | Processor | Before (ms) | After (ms) | Range after (ms) | Pairs faster |
| --- | --- | ---: | ---: | ---: | ---: |
| rieti-0008 | default | 315.11 | 327.49 | 291.45–378.42 | 4 / 6 |
| register39-0003 | default | 413.33 | 405.70 | 397.20–458.47 | 4 / 6 |
| rieti-0008 | 6 | 338.56 | 326.63 | 317.33–329.39 | 6 / 6 |
| register39-0003 | 6 | 459.93 | 457.26 | 451.59–479.28 | 4 / 6 |

The maximum of the twelve new process averages for rieti-0008 was 378.42 ms. The 993.57 ms maximum in the original panel did not recur. With the default scheduler the median on that document still rose by 12.38 ms, while all six fixed-core pairs improved. For register39-0003 the new medians were slightly lower under both settings.

The [full comparison](regression-paintreuse.jsonl) matched the previous 2,000 document digests for pixels and text across 40,280 pages. It retained seven white pages and one source replacement character. All 605 native tests passed. Added checks cover equal-size profiles with different transfer curves, per-dictionary ranges, channel mismatch and cancellation. They also check work charges and canvas storage reuse across shifted curves, and compare cached and cold masks for four glyphs over 260 transforms each. The rebuilt WASM passed the direct, worker and range tests under Node (2,433,107 bytes raw, 1,045,823 Brotli). The checked-in release binaries are unchanged.

## Dense typesetting and mixed transparency · 2026-12-16 UTC

[Engine ab3eb377a](https://github.com/NoGod3524/EXReader/commit/ab3eb377a) was tested against a fresh Release build of [fa0bd972f](https://github.com/NoGod3524/EXReader/commit/fa0bd972f). A densely typeset paper alternated enough embedded Type 1 dictionaries to evict frequently used entries. In the tables, the costly operations included covering two adjacent stems and compositing the mixed-opacity edges of text over an opaque page.

The per-file tables now check up to eight slots. Program inspections keep 128 dictionary entries. The CMYK outline table holds at most 1,024 entries of up to 64 commands each, with an attempted shrink to the actual command count on insertion. The worst-case allocation for commands on x64 rises from 1.75 to 3.50 MiB per active document. The drawing code still checks dictionary and byte identity and reserves the original face and work costs. Four sorted crossings with nonzero winding fill both outside intervals. Only the middle interval depends on the first two signs. An SSE2 compositor checks all 32 destination alphas before storing anything and returns the transparent-pixel work refund. A partial block, nonopaque backdrop or unsupported target keeps the portable path.

[Fresh processes](native-glyphs.jsonl) and [eight resident rotations](repeat-glyphs.jsonl) cover the same 40 files, with all pages rendered at 640 px. Each row uses document medians, nearest-rank percentiles and the sum of those medians. P95 is the third slowest document and P99 is the maximum. These repeated cases are now regression inputs.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 133.93 / 416.45 / 503.33 | 7.120 | 117.07 / 382.25 / 427.80 | 6.266 |
| EXReader after | 126.83 / 395.95 / 633.75 | 6.760 | 118.09 / 324.84 / 424.42 | 6.051 |
| PDFium | 135.50 / 409.35 / 773.36 | 7.510 | 123.72 / 342.08 / 549.93 | 6.523 |
| MuPDF | 174.25 / 418.51 / 548.85 | 7.780 | 131.26 / 347.07 / 549.13 | 6.849 |

In the rotation, EXReader beat PDFium on 28 documents and MuPDF on 30. P95 improved by 15.0% and P99 by 0.8%. The median increased by 1.02 ms. The fresh run had a different maximum. Both candidate trials of acl24-0003 took over 616 ms, up from 421 and 438 ms. The resulting fresh P99 was 84.90 ms slower than MuPDF. The eight rotations did not reproduce the magnitude of that slowdown.

The [fixed-core rotation](fixed-glyphs.jsonl) repeated the same eight orders with all four readers pinned to logical processor 6. Only the benchmark process was pinned. The run used the same verified DLLs, panel, page order and 640 px target. The per-document digests for every reader matched those in the unpinned rotation.

| Engine | P50 (ms) | P95 (ms) | P99 (ms) | Sum (s) | EXReader faster (documents) |
| --- | ---: | ---: | ---: | ---: | ---: |
| EXReader before | 140.08 | 456.26 | 461.95 | 7.305 | 33 / 40 |
| EXReader after | 142.09 | 384.86 | 452.14 | 6.988 | — |
| PDFium | 136.77 | 419.76 | 637.55 | 7.145 | 24 / 40 |
| MuPDF | 145.89 | 394.20 | 591.99 | 7.618 | 27 / 40 |

| Document | Rotated before → after (ms) | Faster | Fixed before → after (ms) | Faster | Fixed PDFium / MuPDF (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 253.86 → 252.42 | 6 / 8 | 297.34 → 290.70 | 7 / 8 | 297.81 / 370.88 |
| acl24-0003 | 387.60 → 375.90 | 5 / 8 | 458.33 → 452.14 | 7 / 8 | 372.64 / 546.07 |
| acl24-0016 | 246.56 → 252.60 | 5 / 8 | 288.81 → 284.45 | 6 / 8 | 175.74 / 213.79 |
| alg-0007 | 382.25 → 317.59 | 8 / 8 | 461.95 → 384.86 | 8 / 8 | 330.84 / 340.39 |
| prices-0002 | 278.23 → 264.75 | 7 / 8 | 319.22 → 297.10 | 8 / 8 | 272.10 / 267.93 |
| prices-0003 | 311.45 → 287.29 | 7 / 8 | 323.97 → 302.14 | 8 / 8 | 260.99 / 251.95 |
| prices-0016 | 343.71 → 308.00 | 6 / 8 | 363.07 → 333.89 | 8 / 8 | 290.39 / 285.87 |
| register39-0003 | 427.80 → 424.42 | 4 / 8 | 456.26 → 451.43 | 4 / 8 | 637.55 / 591.99 |
| register39-0024 | 331.39 → 324.84 | 5 / 8 | 372.63 → 367.86 | 5 / 8 | 419.76 / 357.11 |

On processor 6, all 32 paired trials for alg-0007 and the three price tables were faster than the reference build. The paper improved by 16.7% and the table medians improved by 6.7–8.0%. Both competitors still finished each of those four documents faster. The 40-document P95 and P99 rankings favored EXReader under both rotation protocols, with a 9.34 ms P95 margin over MuPDF in the fixed-core run. PDFium had the lowest fixed-core median. The fixed comparison can be reproduced by adding `--cpu 6` to the [whole-document benchmark](../../../tools/hell_corpus/repeat_whole.py), using a separate output path.

The [2,000-document regression](regression-glyphs.jsonl) matched all 40,280 page renders and the extracted text digests of the prior run, including seven white pages and one source replacement character. All 605 native tests passed. The new tests compare 160 font dictionaries (also checked with a mix of inline and indirect definitions) on repeated and reordered pages, 10,000 combinations of four crossings against the general fill path, and unaligned rows with mixed alpha, full backdrops and a single nonopaque lane. A local SIMD check also compared all 16,777,216 source, backdrop and alpha triples with the scalar arithmetic. A source WASM rebuild passed the extended direct, worker and range tests under Node. The module was 2,432,048 bytes raw and 1,045,045 bytes Brotli-compressed. The checked-in release binaries are unchanged.

## Complex figures and palettes · 2026-12-16 UTC

[Engine 30fe0f5d5](https://github.com/NoGod3524/EXReader/commit/30fe0f5d5) was paired with a Release rebuild of [d28b69883](https://github.com/NoGod3524/EXReader/commit/d28b69883). In acl24-0003 the same ICC profile underlies several different indexed figures on page 2. On page 16 the soft masks include a black matte. For a strongly reduced image, many of the full-resolution samples never contribute to a pixel.

The bitmap canvas can now keep noninterpolated, 8-bit RGB or gray samples with a soft mask in the original layout. The same four sampling positions are used. When both layers use matching nearest samples, the renderer removes the matte and rounds to a byte before applying mask opacity. The decoded stream must still be complete and the RGBA memory and per-row work charges remain. Public image consumers still get RGBA. The decoder also reuses equal indexed rows and averages complete 4 by 4 RGB boxes with integer sums. An operation can reuse one RGB profile across indexed palettes, each with its own lookup table.

### Whole-document comparison

Both measurements use the frozen 40-document, 595-page Windows x64 panel at 640 px. [Fresh processes](native-texels.jsonl) timed two visits after warm-up. The [eight rotations](repeat-texels.jsonl) used resident engines with alternating order. Each row gives the nearest ranks of the 40 document medians, then their sum. P95 is the third slowest and P99 the maximum.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 137.15 / 466.05 / 510.56 | 7.151 | 135.32 / 427.13 / 490.23 | 6.982 |
| EXReader after | 131.16 / 450.11 / 498.55 | 7.251 | 135.06 / 414.48 / 484.18 | 6.912 |
| PDFium | 144.50 / 379.38 / 569.07 | 7.507 | 151.50 / 366.72 / 605.25 | 7.129 |
| MuPDF | 151.26 / 406.25 / 646.99 | 8.159 | 163.65 / 378.41 / 566.76 | 7.478 |

The rotated run reduced P95 by 3.0%, P99 by 1.2% and summed time by 1.0%. The candidate was faster on 22 documents against the previous version, 24 against PDFium and 27 against MuPDF. Both references retained lower P95. In fresh processes the candidate improved P95 and P99 but added 100 ms to the total. Two timed visits to prices-0003 took 321.8 and 486.6 ms. In the rotations its median was within 1 ms of the baseline. On prices-0002 the median improved despite a win in only one of eight paired rounds, so the lower median alone gives weak evidence for that table.

| Document | Before (ms) | After (ms) | PDFium (ms) | MuPDF (ms) | Faster than before |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 283.68 | 278.89 | 309.48 | 378.41 | 7 / 8 |
| acl24-0003 | 490.23 | 414.48 | 366.72 | 517.15 | 8 / 8 |
| acl24-0016 | 256.95 | 260.07 | 164.00 | 197.77 | 3 / 8 |
| alg-0007 | 427.13 | 424.04 | 332.96 | 332.10 | 5 / 8 |
| prices-0002 | 336.85 | 318.71 | 315.72 | 313.08 | 1 / 8 |
| prices-0003 | 311.21 | 311.92 | 278.16 | 272.11 | 5 / 8 |
| prices-0016 | 371.76 | 363.60 | 328.78 | 355.40 | 3 / 8 |
| register39-0003 | 441.90 | 484.18 | 605.25 | 566.76 | 3 / 8 |

The figures above are rotated medians. The 15.5% reduction on acl24-0003 held across all eight comparisons. The slowest document changed from acl24-0003 to register39-0003. That scan was 42.28 ms slower in the rotations and 15.94 ms faster in fresh processes.

A separate [fixed-core check](pinned-texels.csv) used the same verified DLLs and 640 px width. Both EXReader versions were pinned to Windows logical processor 6. After one warm-up each, the order alternated for twelve timed opens and whole-document renders per version. Every page matched the reference dimensions and RGBA digest. This selected subset is for diagnosing scheduler variation and does not replace the 40-document ranks.

| Document | Before (ms) | After (ms) | Change | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| register39-0003 | 443.57 | 444.61 | +0.2% | 7 / 12 |
| register39-0024 | 353.40 | 356.44 | +0.9% | 3 / 12 |
| prices-0002 | 322.55 | 320.61 | -0.6% | 5 / 12 |
| prices-0003 | 328.04 | 328.25 | +0.1% | 6 / 12 |
| prices-0016 | 339.38 | 337.19 | -0.6% | 6 / 12 |
| acl24-0003 | 500.72 | 453.20 | -9.5% | 12 / 12 |
| alg-0007 | 452.25 | 448.04 | -0.9% | 8 / 12 |

On the fixed core, acl24-0003 improved in every pair. The two scans and three price tables were within 1% of their respective baselines. These trials did not reproduce the 42 ms slowdown.

The [full regression](regression-texels.jsonl) matched the previous pixel and text digests for all 2,000 documents and 40,280 pages. The same seven white pages and single source replacement character were retained. The native suite passed 605 tests. The image tests compare compact and full storage at five transforms and three matte settings, check cancellation and work limits, and cover palette reuse, partial bands and PNG predictors. A local C comparison checked all 16,777,216 byte combinations of source, gray mask and per-channel matte against the previous conversion order with no mismatches. The Emscripten 4.0.21 rebuild used another size optimization pass after Asyncify. The 2,430,581-byte module (1,045,047 Brotli) passed reader, worker and range tests under Node. The release binaries were unchanged.

## Embedded font and table rendering · 2026-12-16 UTC

[Engine 88cef799e](https://github.com/NoGod3524/EXReader/commit/88cef799e) was compared with a local Release rebuild of [2cb5d6415](https://github.com/NoGod3524/EXReader/commit/2cb5d6415). Immutable, in-memory PDFs can reuse successful Type 1 checks and a bounded set of untransformed glyph outlines. The outline path reserves the usual face slot and work before a hit, and opens the face on demand. Small embedded glyphs with different horizontal fits restart from unrounded design points. Cubic subdivision retains the right half of the curve while following the left. Short scanlines handle a single span directly.

Both runs use the frozen 40-document panel (595 pages, Windows x64, 640 px). [Fresh processes](native-fontreuse.jsonl) use two timed passes after warm-up. The [resident process](repeat-fontreuse.jsonl) rotates all four engines over eight timed rounds after warm-up. Times include opening, rendering and pixel transfer. The sum adds the document medians. P95 is the third slowest median and P99 is the maximum, so one document can move the latter substantially.

| Engine | Fresh P50 / P95 / P99 (ms) | Sum (s) | Rotated P50 / P95 / P99 (ms) | Sum (s) |
| --- | ---: | ---: | ---: | ---: |
| EXReader before | 130.93 / 448.67 / 539.80 | 7.657 | 131.18 / 429.42 / 540.91 | 7.386 |
| EXReader after | 137.91 / 413.03 / 588.46 | 7.343 | 134.21 / 425.62 / 475.77 | 6.975 |
| PDFium | 163.56 / 450.67 / 576.35 | 8.014 | 134.05 / 358.58 / 578.28 | 7.062 |
| MuPDF | 151.86 / 404.78 / 787.71 | 8.293 | 138.55 / 384.99 / 536.54 | 7.427 |

In the rotations, the candidate took 5.6% less total time, won 26 paired comparisons against the previous build, 23 against PDFium and 28 against MuPDF. P99 fell 12.0%. P95 fell 0.9% and trailed both reference engines. The fresh-process maximum rose 9.0%, driven by acl24-0003. The rotated medians below show how sensitive the maximum was to the run. Neither measurement establishes a consistent lead across the panel.

| Document | Before (ms) | After (ms) | PDFium (ms) | MuPDF (ms) | Faster than before |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 337.23 | 288.25 | 304.55 | 384.99 | 7 / 8 |
| acl24-0003 | 529.96 | 475.77 | 354.58 | 481.93 | 8 / 8 |
| acl24-0016 | 306.06 | 277.15 | 175.15 | 224.03 | 8 / 8 |
| alg-0007 | 540.91 | 425.62 | 329.11 | 365.68 | 8 / 8 |
| prices-0002 | 340.63 | 327.30 | 312.44 | 284.40 | 8 / 8 |
| prices-0003 | 343.85 | 314.35 | 285.73 | 274.29 | 7 / 8 |
| prices-0016 | 374.23 | 330.56 | 298.13 | 308.07 | 8 / 8 |
| register39-0003 | 429.42 | 427.23 | 578.28 | 536.54 | 5 / 8 |

The [full regression](regression-fontreuse.jsonl) compares all 2,000 documents and 40,280 pages to the curves run. All ordered RGBA and text digests, white-page lists and replacement counts matched. All 605 native tests passed, including repeated Type 1 drawing with a late face open and a constrained work budget. The Emscripten 4.0.21 build uses size optimization for canvas, path setup and decoding while retaining the optimization level for the main raster loops. The rebuilt module was 2,431,211 bytes (1,045,429 Brotli). Reader, worker and range-loading tests passed under Node. The shipped binaries were unchanged.

## CMYK outline follow-up

The [final candidate](https://github.com/NoGod3524/EXReader/commit/15c6fd9a0) keeps the group changes and last-face lookup from the group experiment below. It removes the trial bitmap cache. A diagnostic build counted 122,853 outline draws among 143,092 glyph events on prices-0003, with just 953 phase hits. On prices-0002 and prices-0016 the counts were zero and two hits respectively. The dominant CMYK text path uses vector outlines. The revised curve code shares the endpoint calculation between cubic control points and keeps the original projection order. Vector edge bounds retain the same finite range and exclusive far edges.

The [fresh-process comparison](native-curves.jsonl) uses the identical baseline DLL from [bdeded51d](https://github.com/NoGod3524/EXReader/commit/bdeded51d) as the preceding experiment. All four readers processed the same 40 PDFs and 595 pages on Windows x64 at 640 px. Per document, one initial pass was followed by two timed passes. P95 is the third slowest whole-document median and P99 the maximum. Totals sum the 40 medians.

| Reader | Whole P50 / P95 / P99 (ms) | Total (s) | First page P50 / P95 / P99 (ms) |
| --- | ---: | ---: | ---: |
| EXReader before | 137.60 / 414.55 / 568.19 | 7.387 | 17.79 / 66.52 / 86.20 |
| EXReader final | 124.94 / 414.37 / 574.10 | 7.309 | 17.24 / 58.19 / 80.70 |
| PDFium | 131.79 / 363.82 / 579.44 | 7.121 | 35.26 / 67.58 / 323.90 |
| MuPDF | 144.41 / 467.17 / 538.14 | 7.511 | 51.75 / 91.58 / 312.86 |

P95 moved less than 0.2 ms on register39-0003. P99 rose 1.0% on acl24-0003. Total time fell 1.1%. The final build finished sooner on 19 files against the baseline and on 25 against each reference.

### Eight rotations of the final build

The [repeat comparison](repeat-curves.jsonl) rotated all four readers through each position twice after warm-up. It includes open, render and RGBA transfer. Hashing and file reads were outside the timer. Each reader had to reproduce all of its pages and the two EXReader versions had to match on every round.

| Reader | Whole P50 / P95 / P99 (ms) | Total (s) |
| --- | ---: | ---: |
| EXReader before | 137.32 / 427.26 / 608.70 | 7.321 |
| EXReader final | 126.52 / 414.95 / 552.88 | 7.022 |
| PDFium | 133.33 / 382.79 / 531.41 | 6.652 |
| MuPDF | 150.42 / 373.26 / 572.19 | 7.045 |

Across the eight rotations P95 fell 2.9%, P99 fell 9.2% and the total fell 4.1%. The final build beat its baseline on 28 documents, PDFium on 23 and MuPDF on 26. Both reference engines retained lower P95. PDFium also retained lower P99 and total time. The small total-time lead over MuPDF was 24 ms across 40 documents. The fresh-process results above show why the improvement in the maximum should be interpreted cautiously.

| Document | Before (ms) | Final (ms) | PDFium (ms) | MuPDF (ms) | Rounds faster than baseline |
| --- | ---: | ---: | ---: | ---: | ---: |
| acl24-0002 | 358.00 | 332.17 | 304.88 | 373.26 | 8/8 |
| acl24-0003 | 608.70 | 552.88 | 382.79 | 553.18 | 8/8 |
| alg-0007 | 481.48 | 460.57 | 300.03 | 306.41 | 8/8 |
| prices-0002 | 355.78 | 328.41 | 268.39 | 266.75 | 8/8 |
| prices-0003 | 366.44 | 345.88 | 271.89 | 266.68 | 7/8 |
| prices-0016 | 427.26 | 396.58 | 312.30 | 302.38 | 7/8 |
| register39-0003 | 423.60 | 414.95 | 531.41 | 572.19 | 3/8 |

These are targeted regression cases from the panel. Both references were faster on all three tables. The slowest paper mixes text, images and transparency groups. Whole-document measurements cannot attribute an individual speedup to the group compositor.

## Repeated digits and transparency groups

The [fresh-process run](native-groups.jsonl) compares [bdeded51d](https://github.com/NoGod3524/EXReader/commit/bdeded51d) with [fa26de5c3](https://github.com/NoGod3524/EXReader/commit/fa26de5c3) on Windows x64 with GCC Release. Both builds rendered the same 40 documents and 595 pages at 640 px. Document timings include open and render. P95 is the third slowest document median, P99 is the slowest, and the total sums all 40 medians.

The painter reuses small glyph masks at identical horizontal and vertical 26.6 offsets. A new outline invalidates all old phases for that slot. A hit still pays the full raster work charge. Small paths inside groups use the compact scan converter with the additional group charge. Normal blending over the original opaque backdrop avoids fetching the same pixel twice. The tests compare translated glyphs against fresh masks, and group pixels, float buffers and work charges against the general path.

| Reader | Whole P50 / P95 / P99 (ms) | Total (s) | First page P50 / P95 / P99 (ms) |
| --- | ---: | ---: | ---: |
| EXReader before | 137.50 / 424.82 / 581.46 | 7.729 | 18.51 / 72.76 / 153.14 |
| EXReader candidate | 135.14 / 406.24 / 655.31 | 7.696 | 19.20 / 70.69 / 84.52 |
| PDFium | 135.65 / 389.97 / 565.07 | 7.305 | 37.18 / 65.12 / 256.34 |
| MuPDF | 153.08 / 378.34 / 656.60 | 7.744 | 49.06 / 98.69 / 277.03 |

Each reader used a fresh process per file, one warm-up and two timed runs. P95 fell 4.4% as prices-0016 dropped from 424.82 to 363.82 ms and register39-0003 took its place. P99 rose 12.7% on acl24-0003. The other paper, alg-0007, moved from 504.06 to 505.18 ms. The candidate beat the baseline on 21 documents, PDFium on 24 and MuPDF on 27.

### Eight rotations with resident readers

The [repeat](repeat-groups.jsonl) used the same four readers in one process. After one warm-up for each file and reader, every reader occupied each position twice. Opening a document and transferring its pixels were timed. File reads, hashing and close were outside the timer. The two EXReader builds had to match on every page across every round.

| Reader | Whole P50 / P95 / P99 (ms) | Total (s) |
| --- | ---: | ---: |
| EXReader before | 131.10 / 441.16 / 523.67 | 7.244 |
| EXReader group candidate | 130.62 / 428.26 / 522.03 | 7.293 |
| PDFium | 133.36 / 385.03 / 572.05 | 6.648 |
| MuPDF | 149.10 / 400.45 / 551.89 | 6.966 |

The repeat showed 2.9% lower P95, 0.3% lower P99 and 0.7% higher total time. The candidate beat its baseline on 20 files, PDFium on 22 and MuPDF on 24. Its maximum shifted to alg-0007. A lower maximum than the two references in this repeat did not carry over to the fresh-process run.

| Document | Before (ms) | Group candidate (ms) | Rounds faster than baseline |
| --- | ---: | ---: | ---: |
| acl24-0002 | 401.18 | 361.55 | 7/8 |
| acl24-0003 | 523.67 | 514.45 | 5/8 |
| alg-0007 | 508.04 | 522.03 | 3/8 |
| prices-0002 | 359.57 | 382.09 | 0/8 |
| prices-0003 | 335.46 | 343.43 | 1/8 |
| prices-0016 | 362.51 | 377.73 | 0/8 |

The three tables finished faster in the fresh-process run, but lost 23 of 24 paired rounds with resident readers. This prompted a separate check of vector outlines in CMYK text.

## Scan, paper and transparency regression

The [fresh-process panel](native-throughput.jsonl) compared [3bf209c46](https://github.com/NoGod3524/EXReader/commit/3bf209c46) and [ad59aaec5](https://github.com/NoGod3524/EXReader/commit/ad59aaec5) on Windows x64 with GCC Release, at 640 px. The patch reuses sampling weights across scanlines, resolves indexed colors on first use, avoids redundant conversions on identity RGB and gray images, and skips untouched areas of non-isolated groups when the parent has no composite state. Small glyph paths store crossing signs separately and use a two-hit shortcut.

The 40 PDFs contain 595 pages. Each process opened and rendered one document three times. The two warm times give each document's median. P95 is the third slowest median and P99 the maximum. The total sums all 40 medians. Both EXReader builds matched the prior panel's pixel and text hashes.

| Reader | Whole P50 / P95 / P99 (ms) | Total (s) | First page P50 / P95 / P99 (ms) |
| --- | ---: | ---: | ---: |
| EXReader before | 134.96 / 415.18 / 561.48 | 7.391 | 17.41 / 64.65 / 92.70 |
| EXReader candidate | 137.17 / 433.71 / 621.90 | 7.375 | 17.52 / 68.95 / 86.12 |
| PDFium | 134.69 / 392.50 / 510.73 | 6.904 | 33.56 / 65.31 / 264.81 |
| MuPDF | 137.53 / 367.45 / 539.19 | 7.275 | 47.50 / 88.59 / 263.51 |

In this run P95 increased 4.5% and P99 increased 10.8%. Document ranks changed. The baseline's maximum was alg-0007 and the candidate's was acl24-0003. The latter rose from 536.80 to 621.90 ms.

### Eight rotations of all four readers

The [repeat run](repeat-whole.jsonl) kept the four readers in one process, reopened the document each time, and discarded one warm-up per reader per file. Each reader occupied each position twice across eight rounds. Open and render time include the RGBA transfer. Hashing, file reads and close are outside the timer. Each reader had to reproduce every page, and both EXReader versions had to agree on geometry and pixels. Compare within each table because the process lifetime and number of repetitions changed.

| Reader | Whole P50 / P95 / P99 (ms) | Total (s) |
| --- | ---: | ---: |
| EXReader before | 128.55 / 460.92 / 545.04 | 7.277 |
| EXReader candidate | 128.07 / 436.91 / 547.64 | 7.206 |
| PDFium | 129.19 / 355.93 / 558.26 | 6.663 |
| MuPDF | 129.38 / 404.42 / 526.84 | 6.966 |

The repeat showed 5.2% lower P95, 0.5% higher P99 and 1.0% lower total time. The candidate beat its baseline on 20 documents, PDFium on 23 and MuPDF on 24. Neither protocol establishes a general tail-latency win. Both references retained lower P95 and lower total time.

| Document | Before (ms) | Candidate (ms) | PDFium (ms) | MuPDF (ms) | Rounds faster than baseline |
| --- | ---: | ---: | ---: | ---: | ---: |
| register39-0003 | 463.07 | 436.91 | 558.26 | 526.84 | 8/8 |
| acl24-0003 | 545.04 | 547.64 | 335.17 | 454.13 | 2/8 |
| alg-0007 | 460.92 | 465.63 | 300.14 | 310.46 | 5/8 |
| prices-0003 | 360.12 | 375.38 | 272.99 | 263.52 | 3/8 |

The archival scan improved consistently. The papers still lag both reference engines, and prices-0003 remained slower in both tests. The paper measurements include images, text and transparency together, so they cannot isolate the effect of group compositing.

Run `tools/hell_corpus/repeat_whole.py WORK BASELINE PANEL OUT` with the original native panel, matching DLLs, corpus and reference packages. Run `tools/production_corpus/check_native_ab.py` to verify the panel linkage, order and timing summaries.

## Whole-document tail latency

The [paired run](native-tail.jsonl) compares [53c99d538](https://github.com/NoGod3524/EXReader/commit/53c99d538) (base22.dll, including the JBIG2 changes) with [d28084aee](https://github.com/NoGod3524/EXReader/commit/d28084aee) on Windows x64. Both used the same GCC 16.2 Release configuration. All four readers completed the same 40 documents and 595 pages. Both EXReader versions matched the previous panel's pixel and normalized text hashes.

| Reader | First page P50 / P95 / P99 (ms) | Whole document P50 / P95 / P99 (ms) | Sum of document medians (s) |
| --- | ---: | ---: | ---: |
| EXReader before | 18.86 / 62.58 / 96.49 | 148.35 / 526.78 / 562.44 | 7.90 |
| EXReader after | 16.69 / 61.70 / 87.17 | 131.52 / 479.78 / 570.06 | 7.30 |
| PDFium | 35.24 / 52.83 / 276.24 | 139.78 / 380.68 / 534.31 | 7.00 |
| MuPDF | 45.61 / 86.75 / 288.45 | 144.61 / 394.96 / 523.17 | 7.24 |

Whole-document P95 fell 8.9% and the sum fell 7.6%. EXReader finished sooner on 27 files against its baseline, 24 against PDFium and 25 against MuPDF. In this panel the 38th result sets P95 and the maximum sets P99. The top three whole-document times were acl24-0003 (570 ms), alg-0007 (527 ms) and register39-0003 (480 ms). The maximum rose 1.4%. Both reference readers retained lower P95 and total time. PDFium also led on first-page P95. Small differences can reflect system load. Compare timings within each run.

The changes reuse bounded point and contour storage on a fixed-page canvas, retain exact display ink conversions, separate different font scales in the mask cache and accelerate complete four-row grayscale bands. Edge pixels keep the original filter. Vector tests compare reused and fresh storage, heap fallback, edge coordinates and work charges. Repeat the four-reader command below with base22.dll. Use `python -B tools/production_corpus/check_native_ab.py` to check the logs.

## First-page tail latency

The [JBIG2 run](native-jbig2.jsonl) compares a fresh build of a0fa55f3c (base21.dll) with [f01f864ff](https://github.com/NoGod3524/EXReader/commit/f01f864ff) on the same PC. All 40 documents and 595 pages completed. Pixel and normalized text hashes matched the baseline and the earlier profile run.

| Engine | First page P50 / P95 / P99 (ms) | Whole document P50 / P95 / P99 (ms) |
| --- | ---: | ---: |
| EXReader before | 17.79 / 64.82 / 370.93 | 161.96 / 530.97 / 570.78 |
| EXReader after | 18.06 / 66.07 / 83.76 | 133.61 / 498.23 / 665.21 |
| PDFium | 33.87 / 57.66 / 262.65 | 137.15 / 385.52 / 527.74 |
| MuPDF | 49.51 / 82.18 / 262.32 | 138.83 / 383.63 / 564.08 |

At this sample size P99 is the maximum. It fell 77.4% on first pages. The slowest first page shifted from indot-0001 to indot-0006. First-page P50 and P95 and the whole-document maximum rose. Most of the panel does not exercise JBIG2. Differences on unrelated files are subject to timing variation.

The prior panel selected indot-0001 for [eight additional runs](first-repeat.jsonl) in fresh workers, rotating and reversing the order of the four readers. The first open and render took a median 363.10 ms before and 68.93 ms after, against PDFium 248.72 ms and MuPDF 245.98 ms. These are fresh processes with potentially warm OS caches. The optimization combines aligned bytes and batches zero decisions only when arithmetic state and previous rows prove the entire run. The differential test checks 144 cases against the general decoder, including final arithmetic registers, input cursor, probability states and work counts.

Repeat with `python -B tools/hell_corpus/repeat_first.py WORK base21.dll OUT` and the four-reader command below with base21.dll. Verify the evidence using `python -B tools/production_corpus/check_native_ab.py`.

## Native outline reuse and image sampling · 2026-12-15

The [new panel](native-profile.jsonl) compares [4a2e29006](https://github.com/NoGod3524/EXReader/commit/4a2e29006) (base18.dll) with [1d2e8e1f1](https://github.com/NoGod3524/EXReader/commit/1d2e8e1f1). Both were built locally in Release mode with GCC 16.2 on Windows x64. All four engines opened and rendered all 595 pages in the same 40 documents at 640 px. Every EXReader raster and normalized text digest matched both the baseline and the preceding combined run. The method and engine order are described below.

| Reader | First page P50 (ms) | Whole document P50 / P95 / P99 (ms) | Sum of document medians (s) |
| --- | ---: | ---: | ---: |
| EXReader before | 17.62 | 144.77 / 558.79 / 719.60 | 8.62 |
| EXReader after | 17.02 | 138.63 / 507.59 / 603.14 | 8.01 |
| PDFium | 33.63 | 128.97 / 377.55 / 528.71 | 6.88 |
| MuPDF | 47.35 | 138.16 / 398.87 / 538.96 | 7.17 |

Whole-document time fell 4.2% at P50, 9.2% at P95 and 7.1% in aggregate. EXReader finished sooner on 28 documents against the baseline, 20 against PDFium and 22 against MuPDF. Both references retained lower aggregate time and P95. First-page P99, the maximum on this panel, rose from 353.29 to 423.31 ms. Compare within this run only. Baseline times varied substantially across runs, and two timed trials per file cannot resolve small differences reliably.

The painter retains up to 256 small scaled outlines during one paint operation. Each use applies the original FreeType subpixel translation and raster work charge. Black glyphs over opaque pixels use the existing byte truncation. On SSE2, eligible opaque images reuse vertical samples across the row. Near rounding ties, fractional coverage, masks and non-default rounding retain double-precision sampling. Experiments with cross-page font dictionaries and extra CID bitmap entries had inconsistent gains and were excluded.

Reproduce with the command below using base18.dll in place of base15.dll. Run `python -B tools/production_corpus/check_native_ab.py` to validate the three panels and compare digests. These measurements cover the native Windows SDK only.

## Native whole-document regression · 2026-12-15

### Final combined result

The [final implementation](https://github.com/NoGod3524/EXReader/commit/d9511491d) also reuses small substitute glyphs within one top-level paint call. The key includes the face, code, scale and fractional position. The cache holds at most 1,024 entries and releases them before returning to the caller. It never carries host fonts across renders. The [final run](native-final.jsonl) repeated the protocol below. All 40 documents (595 pages) matched the preceding version's RGBA and normalized text hashes. All 40 returned the same normalized text as the original baseline.

| Reader | First page P50 (ms) | Whole document P50 / P95 / P99 (ms) | Sum of document medians (s) |
| --- | ---: | ---: | ---: |
| EXReader before | 38.60 | 325.98 / 1461.59 / 1688.47 | 20.98 |
| EXReader final | 31.41 | 310.48 / 1151.76 / 1355.16 | 17.47 |
| PDFium | 70.58 | 253.00 / 762.39 / 950.65 | 12.98 |
| MuPDF | 100.26 | 267.66 / 781.08 / 873.97 | 13.77 |

Compared with the same-run baseline, whole-document P50 improved 4.8%, P95 improved 21.2% and total time fell 16.7%. EXReader was faster on 27 documents against the baseline, 14 against PDFium and 15 against MuPDF. Its median first page was fastest. Both reference readers still lead on median whole-document latency and summed time. Baseline timings moved substantially between runs. Use within-run comparisons only.

### Embedded glyphs alone

The [paired log](native-ab.jsonl) compares [aaad9e7e9](https://github.com/NoGod3524/EXReader/commit/aaad9e7e9) (base15.dll) with [374f5f4fe](https://github.com/NoGod3524/EXReader/commit/374f5f4fe) (libexreader.dll), PDFium via pypdfium2 5.15.2 and PyMuPDF 1.28.2. Each engine completed all 40 documents and 595 pages. All files, including the former holdouts, are now regression inputs. Both native builds used GCC 16.2 Release on the same Windows machine. The two EXReader builds returned equal normalized text hashes and identical lists of all-white pages.

| Reader | First page P50 (ms) | Whole document P50 / P95 / P99 (ms) | Sum of document medians (s) |
| --- | ---: | ---: | ---: |
| EXReader before | 42.99 | 409.95 / 1192.18 / 2561.49 | 22.33 |
| EXReader after | 39.30 | 335.64 / 1344.82 / 2565.52 | 20.53 |
| PDFium | 78.02 | 263.29 / 702.05 / 1304.65 | 13.48 |
| MuPDF | 112.84 | 297.43 / 744.01 / 1200.30 | 14.42 |

The new small-font raster path improved whole-document P50 by 18.1% and total time by 8.1%. It won 26 of 40 comparisons against the baseline, 11 against PDFium and 15 against MuPDF. The P95 increased 12.8%. Three of the four slowest documents contain large scans or dense artwork. Per-file timing varied even for unchanged output. This small sample cannot establish a general speed advantage.

The first experimental display curve lowered text contrast and was discarded. The final path preserves geometric coverage on newly accelerated fonts. Pixel hashes changed on 22 documents. Mean SSIM against PDFium rose from 0.924687 to 0.924831 (36 matching grids), and against MuPDF from 0.958304 to 0.958980 (37). Individual pages can still differ. The figures below for the older five-engine panel use a different build and completion set.

For each document, engine order rotates and reverses over eight cases. Each worker opens and draws the whole document at 640 px three times. The first pass provides first-page timing and captures pixels. The median of the remaining two open-plus-draw samples contributes to the distribution above, using nearest ranks. The timers include bitmap conversion to RGBA and exclude hashing, extraction and file I/O. Recompute with `python -B tools/production_corpus/check_native_ab.py`. To rerun with the same corpus, supply WORK/native/libexreader.dll, WORK/native/CMakeCache.txt, the earlier DLL with a distinct filename, and the corpus and reference runtime described below.

```sh
python -B tools/hell_corpus/independent.py WORK OUT --native-only --baseline base15.dll --manifest docs/validation/blind-2/manifest.json --per-group 2
```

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
