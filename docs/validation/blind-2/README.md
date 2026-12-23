# Fresh public PDF census

Yinuo Xu · 2026-12-14

## Parallel rendering on Windows · December 22–23, 2026 UTC

The [image revision](page-workers-20261222/images/README.md)
repeats the complete paired test with `98e9c8e`. Up to four workers
after page one finished 1,807 of 2,000 PDFs faster, with a median
1.78× speedup. Both modes reproduced the expected pixels. The report
also covers first-page timing, document length and peak memory.

The [page-worker experiment](page-workers-20261222/README.md) compares
one, two, four and eight workers on 40 PDFs. It measures both immediate
and delayed startup, checks all 944 pages for exact pixels and reports
peak memory per configuration.
In the [earlier full comparison](page-workers-20261222/corpus/README.md),
using up to four workers after page one gave a median 2.06× speedup.
All 1,584 documents with at least five pages finished faster.

## Four-reader PDF rendering · December 21–22, 2026 UTC

The [four-reader report](whole-20261221/README.md) compares whole-document
bitmap and RGBA delivery with first-page latency. It separates continuous
measurements from resumed runs, reports losses for Office, CJK, science
and large PDFs, and checks how MuPDF diagnostics affect the comparison.
Its latest run compares `86785e4` and `98e9c8e` over 2,000 documents and
40,280 pages under both Windows scheduling settings. It also tracks
changes since December 18 and the movement in reference times. The
[Office and CJK comparison](whole-20261221/repeat/README.md) isolates
the changes since `9eff37d` on 400 documents.

## Native rendering and CJK selection · 2026-12-21 UTC

The [zoom and text selection report](zoom-20261221/README.md) covers 6,660
renders at three widths, 4,266,343 CJK region centers and 1,844,547 digit
centers. It includes a paired native comparison across 400 PDFs and checks all
40,280 pages against the last reviewed pixel and text digests.

## Item 17b regression comparison and CJK validation · 2026-12-20 UTC

The [item 17b complete comparison and CJK text validation](whole-20261220/README.md)
uses the same frozen 2,000-document manifest and all 40,280 pages under default
scheduling and logical processor 6. It compares baseline
`e4cc6880c01cde709aba8a72b1aa373cf624003d` with final
`ad756ba4828aaf22f5b29a02c002e1446857af69`, PDFium and MuPDF, and records the
two expected text corrections (`rieti-0020` pages 26–37 and `acl24-0223` page 3),
the unchanged source U+FFFD and seven blank pages, reviewed glyph-conflict
guard, and preserved test/WASM gates. This is regression evidence on a
previously examined corpus, not a fresh blind or holdout test.

## Optimization regression comparison · 2026-12-19 UTC

The [complete optimization regression comparison](whole-20261219/README.md) uses the same frozen
2,000-document manifest and all 40,280 pages under default scheduling and logical processor 6.
It compares the pre-optimization baseline (`536a0091389e2c2a053ab43b15faf21cc28538f8`) with the
final build (`27ae38f592d9e877b924b0867fd9f80a5d23f782`), PDFium and MuPDF. This is regression
evidence on a previously examined corpus, not a fresh blind or holdout test. The original
[2026-12-18 comparison](whole-20261218/README.md) and its checker remain unchanged.

## Complete 2,000-document comparison · 2026-12-18 UTC

The [complete four-reader timing comparison](whole-20261218/README.md) covers every document and all
40,280 pages under default Windows scheduling and on logical processor 6, with eight paired rounds
after one warm-up per document. It compares EXReader before the three recent optimizations
(`ad7e384766a4ea32700a4b172d66131c6b5f5ad0`) with the current build
(`615935ecc4467930d37074cfaa7f83fe367ec7dc`), PDFium and MuPDF. The current build has the lowest
point estimate at whole-document RGBA and native-bitmap P95 under both schedules and at first-page
P95. It also reduced the sum of document medians against the earlier build in all six rows. It
still loses on some per-document, category and P99 comparisons; the evidence and limitations are
recorded with the [raw records and summary](whole-20261218/README.md).

## Regression follow-up · 2026-12-15

After publication, the owner authorized targeted work on the entire second census, including the 400 former holdouts. All subsequent results are regression evidence. The split labels below preserve the original selection. The first-pass records remain unchanged.

### Dense tables

The [AVX2 comparison](PERFORMANCE.md#vector-fills-for-dense-tables--2026-12-17-utc) showed 46 wins in 48 paired table timings against the previous engine. On the 40-document panel whole-document P99 improved and P95 increased under both schedules. The [full regression](regression-widefill.jsonl) preserved pixel and text hashes.

### Quarter-turn gradients

The [paired measurements](PERFORMANCE.md#quarter-turn-gradients--2026-12-17-utc) show about 21 ms saved on the first page of six reports. Whole-document RGBA P95 increased on the 40-document panel under both schedules. [All 40,280 pages](regression-turnrows.jsonl) retained the previous pixel and text hashes.

### Whole-document timing checkpoint

The [December 16 comparison](whole-20261216/README.md) covers 240 documents under both scheduling settings. The fixed-processor run also recorded 148 more documents before it stopped. The matched results separate RGBA delivery, native bitmap rendering and first-page latency.

### Direct edges for small fills

[Direct edges for small fills](https://github.com/NoGod3524/EXReader/commit/1d350d198026427b8fe12eac73869b13caa645bb) reduced the sum of native bitmap medians by 7.3% on [six dense price tables](focus-edgefill.jsonl). The new build won 47 of 48 pairs against the preceding one. It delivered RGBA faster than both reference adapters on all six, while MuPDF still produced the bitmap first on each. The [four-file recheck](fresh-check-edgefill.csv) repeats process launches. Whole-document P95 / P99 for the original 40 files measured 293.15 / 359.26 ms in [eight rotations](repeat-edgefill.jsonl), 295.83 / 383.92 ms on [one processor](fixed-edgefill.jsonl) and 304.13 / 470.58 ms with [fresh workers](native-edgefill.jsonl). All 605 tests passed and [2,000 documents](regression-edgefill.jsonl) matched the prior build. [Full comparison](PERFORMANCE.md#direct-edges-for-small-fills--2026-12-16-utc).

### ICC charts and rotated scans

[ICC charts and rotated scans](https://github.com/NoGod3524/EXReader/commit/5e31dfa45fc20c49f934518742b7bdc6d84fd4bc) cut the sum of RGBA medians by 39.6% across four chart-heavy papers and 1.0% across four price tables in [targeted measurements](focus-rgbmatrix.jsonl). PDFium and MuPDF still generated the native bitmaps faster on all eight files. The [fresh-process recheck](fresh-check-rgbmatrix.csv) covers the register outlier and four additional documents. Whole-document P95 / P99 for the original 40 files measured 291.21 / 354.70 ms in [eight rotations](repeat-rgbmatrix.jsonl), 312.69 / 387.95 ms on [one processor](fixed-rgbmatrix.jsonl) and 328.36 / 417.70 ms with [fresh workers](native-rgbmatrix.jsonl). All 605 tests passed and [2,000 documents](regression-rgbmatrix.jsonl) matched the prior build. [Full comparison](PERFORMANCE.md#icc-charts-and-rotated-scans--2026-12-16-utc).

### Plot coordinates and substitute digits

[Plot coordinates and substitute digits](https://github.com/NoGod3524/EXReader/commit/07295ad975663f54d65f29847b4e61f8a730398b) reduced the sum of RGBA medians on [ten diagnostic files](focus-plots.jsonl) by 22.3%, winning 78 of 80 pairs. Both 38-page price tables improved by about 30% and still trailed both references when measured at bitmap creation. Whole-document P95 / P99 for the original 40 files measured 271.73 / 341.33 ms in [eight rotations](repeat-plots.jsonl), 302.56 / 394.16 ms on [one processor](fixed-plots.jsonl) and 303.71 / 361.96 ms with [fresh workers](native-plots.jsonl). All 605 tests passed and [2,000 documents](regression-plots.jsonl) matched the prior build. [Full comparison](PERFORMANCE.md#plot-coordinates-and-substitute-digits--2026-12-16-utc).

### Large paper figures and narrow table rows

[Large paper figures and narrow table rows](https://github.com/NoGod3524/EXReader/commit/9898391332f8fc4efc41eda04ddf5f2742f3718b) reduced RGBA time by 32.1% and 26.6% on two [illustrated papers](focus-papers.jsonl), and by 5.6% and 2.8% on two dense tables. The same change fixes a checksum overflow in large valid RGB streams. Whole-document P95 / P99 for the original 40 files measured 293.33 / 378.65 ms in [eight rotations](repeat-papers.jsonl), 329.34 / 420.60 ms on [one processor](fixed-papers.jsonl) and 321.14 / 424.66 ms with [fresh workers](native-papers.jsonl). All 605 tests passed and [2,000 documents](regression-papers.jsonl) matched the prior build. [Full comparison](PERFORMANCE.md#large-paper-figures-and-narrow-table-rows--2026-12-16-utc).

### Horizontal text runs and black outlines

[Horizontal text runs and black outlines](https://github.com/NoGod3524/EXReader/commit/68adfbbcb3e2bb5a9b26085097c0dace2a20a95a) improved 20 of 24 fixed-core pairs across three dense price tables. Two [additional tables](focus-translations.jsonl) beat both references through RGBA conversion but still trailed at bitmap creation. The [fresh-process check](fresh-check-translations.csv) preserves 144 additional trials. Whole-document P95 / P99 for the original 40 files measured 285.98 / 372.16 ms in [eight rotations](repeat-translations.jsonl), 330.98 / 422.30 ms on [one processor](fixed-translations.jsonl) and 375.86 / 434.23 ms with [fresh workers](native-translations.jsonl). All 605 tests passed and [2,000 documents](regression-translations.jsonl) matched the prior build. [Full comparison](PERFORMANCE.md#horizontal-text-runs-and-black-outlines--2026-12-16-utc).

### Packed scans and one-bit stencil expansion

[Packed scans and stencil expansion](https://github.com/NoGod3524/EXReader/commit/b3edebca4ea112b1672347ef77dd6c6a9b2e6074) reduced the sum of whole-document medians by 42.1% on [six selected files](focus-fax.jsonl). Every paired trial improved. The original panel's total changed by less than 6 ms in each rotation. Whole-document P95 / P99 for the original 40 files measured 295.27 / 375.79 ms in [eight rotations](repeat-fax.jsonl), 337.14 / 439.01 ms on [one processor](fixed-fax.jsonl) and 329.50 / 421.76 ms with [fresh workers](native-fax.jsonl). All 605 tests passed and [2,000 documents](regression-fax.jsonl) matched the prior build. [Full comparison](PERFORMANCE.md#packed-scans-and-one-bit-stencil-expansion--2026-12-16-utc).

### ICC image rows and repeated samples

[ICC row and batch reuse](https://github.com/NoGod3524/EXReader/commit/954b7fde30a0e570199898d7bf50902d871e8d92) cut median time by 20.7% and 31.1% on [two long papers](focus-colorrows.jsonl). Both remained slower than PDFium and MuPDF. On the main panel, unpinned P95 rose by 3.67 ms while P99 fell by 13.59 ms. Whole-document P95 / P99 for the original 40 files measured 333.58 / 388.01 ms in [eight rotations](repeat-colorrows.jsonl), 332.23 / 453.93 ms on [one processor](fixed-colorrows.jsonl) and 326.84 / 427.51 ms with [fresh workers](native-colorrows.jsonl). All 605 tests passed and [2,000 documents](regression-colorrows.jsonl) matched the prior build. [Full comparison](PERFORMANCE.md#icc-image-rows-and-repeated-samples--2026-12-16-utc).

### Embedded fonts across pages and clear glyph pixels

[Reuse of small Type 1 fonts](https://github.com/NoGod3524/EXReader/commit/e9ce7b154f7175ad188d565e6c30574004f6035f) helped all four tracked papers. P95 / P99 for 40 documents measured 289.44 / 391.42 ms in [eight rotations](repeat-bookfaces.jsonl), 327.70 / 436.35 ms on [one processor](fixed-bookfaces.jsonl) and 345.29 / 457.96 ms with [fresh workers](native-bookfaces.jsonl). P99 rose on both unpinned schedules. See the [alternating process check](fresh-check-bookfaces.csv) and [full results](PERFORMANCE.md#embedded-fonts-across-pages-and-clear-glyph-pixels--2026-12-16-utc). All 605 tests passed and [2,000 documents](regression-bookfaces.jsonl) matched the prior build.

### Digit outlines and narrow fills

[Digit and narrow-fill changes](https://github.com/NoGod3524/EXReader/commit/08dad3a8b) improved 23 of 24 table measurements on each schedule. Whole-document P95 / P99 measured 365.11 / 422.16 ms in [eight rotations](repeat-typeset.jsonl), 344.07 / 457.84 ms on [one processor](fixed-typeset.jsonl) and 370.70 / 437.03 ms with [fresh workers](native-typeset.jsonl). Unpinned P95 rose by 6.18 ms. Both the timed build and its [extended-precision correction](https://github.com/NoGod3524/EXReader/commit/39884a768) passed 605 tests and matched all [2,000 documents](regression-typeset.jsonl). [See the full comparison](PERFORMANCE.md#digit-outlines-and-narrow-fills--2026-12-16-utc).

### Paired mask sampling and scan rows

[Engine 90c2a3deb](https://github.com/NoGod3524/EXReader/commit/90c2a3deb) matched all [2,000 documents and 40,280 pages](regression-sampling.jsonl) and passed 605 native tests. Whole-document P95 / P99 were 350.36 / 488.11 ms in [eight rotations](repeat-sampling.jsonl) and 341.35 / 444.46 ms on a [fixed processor](fixed-sampling.jsonl). [Fresh processes](native-sampling.jsonl) gave 415.46 / 420.22 ms. Fresh P95 rose and prices-0003 regressed on the fixed processor. [See the comparison](PERFORMANCE.md#paired-mask-sampling-and-scan-rows--2026-12-16-utc).

### Embedded profiles and text buffers

[Engine f80e4d374](https://github.com/NoGod3524/EXReader/commit/f80e4d374) matched [all 2,000 documents](regression-paintreuse.jsonl) across 40,280 pages. It passed 605 native tests. [Eight rotations](repeat-paintreuse.jsonl) gave whole-document P95 / P99 of 319.19 / 403.62 ms. The [fixed-core run](fixed-paintreuse.jsonl) gave 349.66 / 449.45 ms. [Fresh processes](native-paintreuse.jsonl) gave 393.00 / 993.57 ms. The maximum was slower than both comparison engines. [See the comparison and fresh-worker follow-up](PERFORMANCE.md#embedded-profiles-and-text-buffers--2026-12-16-utc).

### Dense typesetting and mixed transparency

The [outline and compositing changes](https://github.com/NoGod3524/EXReader/commit/ab3eb377a) passed all 605 native tests and preserved the pixel and text digests of [all 40,280 pages](regression-glyphs.jsonl). On [eight rotations](repeat-glyphs.jsonl) of the 40-document panel, P95 fell from 382.25 to 324.84 ms and P99 from 427.80 to 424.42 ms. [Processor 6](fixed-glyphs.jsonl) gave 384.86 / 452.14 ms. The [fresh-process](native-glyphs.jsonl) maximum rose to 633.75 ms on acl24-0003. See [all three protocols and document-level comparisons](PERFORMANCE.md#dense-typesetting-and-mixed-transparency--2026-12-16-utc).

### Complex figures and palettes

The [figure update](https://github.com/NoGod3524/EXReader/commit/30fe0f5d5) preserved every pixel and text digest across [2,000 PDFs and 40,280 pages](regression-texels.jsonl) and passed 605 native tests. In [eight whole-document rotations](repeat-texels.jsonl), P95 fell from 427.13 to 414.48 ms and P99 from 490.23 to 484.18 ms. [Fresh processes](native-texels.jsonl) also improved both tail ranks but took longer in total. The [performance report](PERFORMANCE.md#complex-figures-and-palettes--2026-12-16-utc) includes the per-document results.

### Embedded font and table rendering

The [font and outline update](https://github.com/NoGod3524/EXReader/commit/88cef799e) passed 605 native tests. The [full run](regression-fontreuse.jsonl) preserved all 2,000 ordered pixel and text digests across 40,280 pages, including the seven white pages and the single source U+FFFD. The [fresh-process panel](native-fontreuse.jsonl) and [eight rotations](repeat-fontreuse.jsonl) use the same 40 documents. In the rotations P95 moved from 429.42 to 425.62 ms and P99 from 540.91 to 475.77 ms. In fresh processes P99 increased. See the [timings and individual documents](PERFORMANCE.md#embedded-font-and-table-rendering--2026-12-16-utc).

### CMYK outlines and group compositing

The [group experiment](regression-groups.jsonl) and [final outline build](regression-curves.jsonl) each processed all 2,000 documents and 40,280 pages at 640 px. Every pixel and text hash matched the preceding run, with seven unchanged white pages and the single source replacement character in acl24-0185. Both builds passed 605 CTest cases.

The [timing comparison](PERFORMANCE.md) records the table regressions in the intermediate build and the follow-up after removal of its low-hit bitmap cache. On the 40-document panel, eight rotations gave 2.9% lower P95 and 9.2% lower P99 for the final build against its baseline. The fresh-process run showed almost unchanged P95 and 1.0% higher P99. Both references retained lower P95 in the eight-rotation comparison.

### Scan and paper regression

[ad59aaec5](https://github.com/NoGod3524/EXReader/commit/ad59aaec5) completed [2,000 files and 40,280 pages](regression-throughput.jsonl) at 640 px. Every pixel and text hash matched the prior run. The same seven white pages and one source U+FFFD in acl24-0185 remain. All 605 CTest cases passed. The [timing report](PERFORMANCE.md) includes both the fresh-process panel and eight rotations of the four readers. The archival scan improved in both. Whole-document P95 varied by protocol and P99 remained above the baseline.

### First-page and whole-document latency regression

The [combined native build](https://github.com/NoGod3524/EXReader/commit/d28084aee) completed [all 2,000 PDFs and 40,280 pages](regression-tail.jsonl) on Windows at 640 px with three lanes and the original 30-second per-file timeout. All document-level RGBA and text hashes matched the preceding profile build, including all seven white-page positions and the one explicit source replacement. All 605 CTest cases passed. The [timing report](PERFORMANCE.md) distinguishes the eight repeated first-page measurements from the 40-document panel. The performance measurements use only the panel and the repeated first page. The full run checks compatibility and output stability.

### Earlier outline and image sampling regression



[1d2e8e1f1](https://github.com/NoGod3524/EXReader/commit/1d2e8e1f1) completed [2,000 documents and 40,280 pages](regression-profile.jsonl) at 640 px with three lanes and the original 30-second timeout. Every document matched the preceding build's raster digest, text digest and white-page list. The seven white pages and the literal replacement in acl24-0185 remain unchanged. The same Windows DLL ran the [paired performance comparison](PERFORMANCE.md). All 605 CTest cases passed. The hash comparison tests output stability at this resolution. It does not establish visual correctness at other scales or on other platforms.

Run `python -B tools/production_corpus/check_second_regression.py` for the full chain and `python -B tools/production_corpus/check_native_ab.py` for the native benchmark panels.

### Earlier Windows native regression

The [performance build](https://github.com/NoGod3524/EXReader/commit/d9511491d) completed [all 2,000 documents](regression-final.jsonl) and 40,280 pages at width 640, on three lanes with the same 30-second timeout. All per-document text hashes and the seven white-page locations match the earlier text build. The only replacement character remains in acl24-0185. The DLL hash matches the [final benchmark](PERFORMANCE.md). All 605 CTest cases passed.

The small embedded glyph rasterizer changed pixel hashes in 945 documents relative to the text build. The paired comparison against external renderers covers 40 documents. The remaining files have completion, hash and white-page checks only. Run `python -B tools/production_corpus/check_second_regression.py` to verify all three follow-up cohorts.

### Text extraction

All 2,000 PDFs completed on Windows in three lanes at width 640, with a 30-second limit per file. All 40,280 pages rendered and returned text results. Seven frames were entirely white. All 121 previously incomplete documents matched the compatibility run's pixel hashes. The Release build passed 605 of 605 CTest cases. The measured total fell from 54,296 replacement characters on the partial first run to **one** on the complete set.

The [full regression](regression-all.jsonl) uses one [native build](https://github.com/NoGod3524/EXReader/commit/f6041eda0324723d7fabec1657708abf2d0ed3a3). It draws and extracts every page, including those missing from the first attempt. The text counter includes literal U+FFFD. Page 19 of acl24-0185 has one such character. Font object 1518 (AMVVAA+Roboto-Regular) explicitly maps code 01C4 to FFFD, and the embedded glyph shows the question mark inside a diamond. The extractor retains that character. The source gives no evidence of an earlier intended letter.

The changes use font outlines, advance widths, Type 3 drawing programs and dimension strokes to recover missing mappings. Some symbols have descriptive labels, including [GitHub] and [Copy]. Repeated diagonal stencil fills in acl24-0283 accounted for 19,360 replacement characters. They are graphic marks and retain their positioning and paint. An unmatched glyph can still produce U+FFFD. This count cannot detect plausible but incorrect letters, invisible characters, word spacing errors or reading order problems. Three NUL mappings in acl24-0215 remain outside this metric.

Run `python -B tools/production_corpus/check_second_regression.py` to check the two cohorts, per-file page counts, text replacement counts and the 121 shared RGBA digests. Repeat the native command below without `--regression-failures` to measure the complete set.

### Compatibility

[Engine c1c1ec978](https://github.com/NoGod3524/EXReader/commit/c1c1ec978c747c6eefe7d446991f6d10fdc9c8bf) completed [all 121 previously incomplete files](regression-121.jsonl), including the 18 former holdouts. It drew and extracted all 6,004 pages at width 640 on three worker lanes with the original 30-second timeout. The slowest file, congress116-0008, took 27.77 seconds for 2,126 pages. The one all-white page, alg-0007 page 26, also returned all-white RGB and empty text in an independent MuPDF check. Completion measures API success. Visual fidelity and text accuracy require separate checks.

The new run counted 182 replacement characters. Two files already contributed 93 to the original count of 54,296. Substituting the new results for those 121 files gives a combined triage list of 54,385 across 137 unique files. This combines two builds. A full rerun is needed for a single-build total.

The Windows Release build passed 605/605 CTest cases. Six targeted comparisons against MuPDF at width 640 had mean absolute differences of 2.83–7.81 per RGB channel on a 0–255 scale. Pages sampled were acl24-0235 p13, acl24-0304 p5, congress116-0008 p90, speech-0022 p4, rieti-0202 p21 and acl24-0139 p15. Dense markers use analytic subpixel coverage and small embedded Type1C text uses quarter-pixel positions on the display bitmap. These changes affect pixels.

The worker now hashes the RGBA rows before freeing the native bitmap and compares every byte for white pages. The previous copying path produced identical digests and white-page results on 30 checks across five documents and two widths. To rerun with the same inputs, place the Release DLL and CMake cache in WORK/native, alongside the original WORK/corpus and WORK/node trees. Use a new output file.

```sh
python -B tools/production_corpus/native_first.py WORK OUT ENGINE_SHA --fresh --all-pages --regression-failures
python -B tools/production_corpus/check_second_regression.py OUT
```

## Original census

The [protocol](PROTOCOL.md) and [2,000 input hashes](manifest.json) were committed at 8c4848167 before EXReader was run. The [original attempts](native-all.jsonl) and [summary](summary.json) retain every selected file. Use [the summary checker](../../../tools/production_corpus/fresh_report.py) on this directory to reproduce the counts. No first-pass outcome was used to change the selection.

| Split | Documents | Complete render and extraction | Observed U+FFFD |
| --- | ---: | ---: | ---: |
| Diagnostic | 1,600 | 1,497 (93.56%) | 51,620 |
| Holdout | 400 | 382 (95.50%) | 2,676 |
| Combined | 2,000 | 1,879 (93.95%) | 54,296 |

Of 40,280 expected pages, 34,738 returned raster data and 34,773 returned text. 94 inputs were rejected at open with an invalid Standard security dictionary error, one timed out, and 26 opened but failed at least one draw. Errors on the latter included invalid font names, work limits, singular stroke matrices and oversized images. Completion is independent of text accuracy. 126 documents returned one or more replacement characters. The count covers only returned text. The seven all-white raster pages require inspection before classification.

All 250 archival issues, 250 financial reports, 200 Office reports, 100 forms and 150 large reports completed. CJK documents accounted for 96 of the 121 incomplete attempts. The CJK group included 186 Japanese papers, eight Korean and six Simplified Chinese publications. Shared report layouts, publishing templates and access limits constrain generalization. 596 candidates were excluded from the final selection. See the manifest for their reasons.

The original protocol reserved 1,600 diagnostic documents for targeted work and kept 400 separate until publication. The earlier [zero-replacement regression census](../pdf-text-zero/README.md) measures different documents.
