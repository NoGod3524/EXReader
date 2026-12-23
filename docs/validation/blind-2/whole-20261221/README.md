# Whole-document PDF rendering on Windows

Yinuo Xu · December 21–22, 2026 UTC

The full comparison covers 2,000 public PDFs and 40,280 pages. Each run
uses two native EXReader revisions, PDFium and MuPDF on the same input.
The [zoom and selection results](../zoom-20261221/README.md) also compare
`8c34a4c` and `9eff37d` directly across 400 Office and CJK documents.

## Uninterrupted comparison of `86785e4` and `98e9c8e`

This run compares `86785e4` (baseline) with `98e9c8e` (candidate). The
[process record](colors/execution.json) and [progress log](colors/progress.txt)
cover both schedules in one process. It finished with exit code zero.
In the tables, each timing cell gives P50 / P95 / P99 in milliseconds.
Paired wins count PDFs where the candidate beat both PDFium and MuPDF.

### Default scheduling

[Raw results](colors/default.jsonl) cover 2026-12-22 14:01:59 to 2026-12-22 17:46:54 UTC.

| Group | Baseline | Candidate | PDFium | MuPDF | Paired wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Whole RGBA | 61.42 / 389.83 / 682.31 | 60.80 / 386.67 / 681.08 | 123.61 / 597.71 / 1,210.13 | 127.52 / 582.75 / 1,148.06 | 1,939/2,000 |
| Bitmap | 54.68 / 379.14 / 657.17 | 52.66 / 373.37 / 656.46 | 76.19 / 521.68 / 971.27 | 84.58 / 488.72 / 895.54 | 1,831/2,000 |
| First page | 8.41 / 24.97 / 44.82 | 8.30 / 24.52 / 43.74 | 14.59 / 34.81 / 51.83 | 17.61 / 52.02 / 67.49 | 1,897/2,000 |
| Office bitmap | 29.11 / 37.28 / 40.50 | 28.70 / 37.02 / 41.38 | 45.99 / 59.59 / 63.24 | 44.66 / 54.74 / 61.70 | 200/200 |
| Office first page | 7.13 / 8.09 / 9.30 | 7.10 / 8.16 / 8.98 | 15.81 / 17.95 / 20.69 | 16.54 / 18.83 / 21.72 | 200/200 |
| CJK bitmap | 136.84 / 484.93 / 699.86 | 136.27 / 477.02 / 698.49 | 175.08 / 618.52 / 1,322.77 | 218.82 / 701.35 / 1,098.51 | 198/200 |
| CJK first page | 11.84 / 15.00 / 15.89 | 11.79 / 15.03 / 15.67 | 14.62 / 17.85 / 19.16 | 41.80 / 61.99 / 64.69 | 196/200 |
| Large bitmap | 138.03 / 191.82 / 228.50 | 139.91 / 192.12 / 231.58 | 172.45 / 241.48 / 391.96 | 157.76 / 261.88 / 389.42 | 142/150 |
| Large first page | 9.20 / 16.12 / 17.18 | 9.30 / 16.04 / 17.72 | 13.63 / 25.47 / 27.48 | 15.30 / 27.26 / 27.94 | 150/150 |
| Science bitmap | 118.30 / 385.33 / 637.48 | 116.82 / 359.63 / 617.72 | 157.88 / 462.97 / 1,068.23 | 201.39 / 502.71 / 1,518.81 | 256/300 |
| Science first page | 11.87 / 40.66 / 66.44 | 11.94 / 35.36 / 62.80 | 19.72 / 42.13 / 99.67 | 24.70 / 50.16 / 72.04 | 254/300 |

### Logical CPU 6

[Raw results](colors/fixed.jsonl) cover 2026-12-22 17:46:54 to 2026-12-22 23:47:18 UTC.

| Group | Baseline | Candidate | PDFium | MuPDF | Paired wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Whole RGBA | 96.34 / 608.27 / 1,049.50 | 95.38 / 608.42 / 1,055.25 | 188.95 / 930.56 / 1,792.37 | 198.61 / 946.34 / 1,944.54 | 1,934/2,000 |
| Bitmap | 86.05 / 582.28 / 1,008.79 | 84.15 / 579.96 / 1,000.73 | 127.53 / 798.46 / 1,498.76 | 132.44 / 794.85 / 1,611.49 | 1,815/2,000 |
| First page | 12.28 / 38.19 / 68.45 | 12.37 / 38.83 / 66.05 | 19.90 / 55.12 / 101.36 | 25.14 / 75.88 / 123.92 | 1,884/2,000 |
| Office bitmap | 41.67 / 79.13 / 168.41 | 42.33 / 81.91 / 110.07 | 66.45 / 127.91 / 227.24 | 63.45 / 122.73 / 175.49 | 199/200 |
| Office first page | 9.41 / 15.35 / 25.92 | 9.38 / 16.52 / 19.90 | 20.83 / 37.73 / 46.44 | 21.87 / 38.87 / 51.25 | 199/200 |
| CJK bitmap | 211.45 / 685.04 / 1,492.79 | 205.99 / 721.48 / 1,434.93 | 255.62 / 1,215.36 / 2,404.48 | 327.50 / 1,184.59 / 2,025.60 | 191/200 |
| CJK first page | 16.36 / 28.19 / 33.61 | 16.18 / 28.82 / 35.55 | 19.88 / 33.05 / 38.01 | 63.92 / 119.20 / 142.59 | 190/200 |
| Large bitmap | 198.30 / 354.01 / 567.64 | 196.85 / 378.18 / 501.13 | 258.50 / 433.45 / 675.41 | 243.73 / 483.11 / 607.81 | 137/150 |
| Large first page | 13.51 / 26.27 / 41.68 | 13.16 / 29.06 / 37.80 | 20.02 / 42.98 / 50.55 | 22.25 / 45.49 / 61.74 | 148/150 |
| Science bitmap | 165.78 / 597.60 / 940.23 | 166.72 / 547.67 / 960.62 | 234.09 / 777.57 / 1,282.70 | 298.68 / 824.84 / 2,137.09 | 255/300 |
| Science first page | 17.47 / 57.06 / 134.23 | 17.53 / 54.15 / 105.39 | 26.86 / 66.66 / 151.68 | 33.61 / 79.18 / 124.28 | 257/300 |

### Paired changes and losses

Changes are the median percentage differences from the baseline on the
same documents. Negative values mean less time. The last column counts
files slower than at least one reference reader under both schedules.

| Group | Default change | CPU 6 change | Persistent losses |
| --- | ---: | ---: | ---: |
| Office bitmap | -0.16% | +0.54% | 0 |
| Office first page | +0.09% | +0.21% | 0 |
| CJK bitmap | +0.07% | +0.06% | 2 |
| CJK first page | -0.88% | +0.86% | 0 |
| Large bitmap | -0.27% | -0.19% | 5 |
| Large first page | -0.86% | -1.13% | 0 |

EXReader beat both references in 119 of 120 comparisons across ten
categories, three metrics, two percentiles and two schedules. The one
gap below is relative to the faster reference percentile in milliseconds.
Different documents can occupy the same rank in different readers.

| Schedule | Category | Metric | Rank | Candidate | PDFium | MuPDF | Gap |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: |
| CPU 6 | textbooks | First page | P99 | 44.01 | 42.70 | 75.12 | 1.31 |

For textbooks, P99 takes rank 149 of 150. On CPU 6, the candidate's
rank 149 was `speech-0033` and PDFium's was `speech-0027`. The candidate
took 16.8 to 163.3 ms across the eight timed rounds on `speech-0033`,
compared with 10.5 to 11.9 ms under default scheduling. The fixed-core
median on that file rose from 16.23 ms to 44.01 ms between the two
EXReader builds. This result warrants caution given the spread in
the measurements. We retain all rounds and count it as a loss.

### MuPDF diagnostic check

The main tables include all 2,000 PDFs. MuPDF reported a colour profile
error on `indot-0100` and `indot-0086` and a missing `gs0` graphics state
on `acl24-0111`. It returned repeatable page pixels in each case.
The table below excludes those three documents for all four readers,
leaving 1,997 PDFs and 40,252 pages. Cells show P95 / P99 in ms.

| Schedule | Metric | Baseline | Candidate | PDFium | MuPDF |
| --- | --- | ---: | ---: | ---: | ---: |
| Default | Bitmap | 382.15 / 663.05 | 376.43 / 661.21 | 524.75 / 986.48 | 490.17 / 899.07 |
| Default | First page | 24.97 / 45.03 | 24.52 / 45.37 | 34.85 / 53.03 | 52.03 / 68.12 |
| Default | Whole RGBA | 393.82 / 683.18 | 387.44 / 681.89 | 598.36 / 1,210.42 | 592.00 / 1,188.92 |
| CPU 6 | Bitmap | 584.88 / 1,010.90 | 581.97 / 1,018.41 | 800.33 / 1,540.33 | 794.87 / 1,668.88 |
| CPU 6 | First page | 38.19 / 69.02 | 38.83 / 66.41 | 55.26 / 104.53 | 75.93 / 124.28 |
| CPU 6 | Whole RGBA | 612.04 / 1,065.42 | 609.70 / 1,092.74 | 931.76 / 1,906.13 | 946.70 / 1,947.47 |

### What changed with the image work

The first four numerical columns compare the two EXReader builds
on the same PDFs in this run. Each file contributes its median of eight
rounds for each reader. A negative median change means less time.
The final columns compare the new build to PDFium and MuPDF on each
file. The remaining PDFs beat one reference only.

| Schedule | Metric | Faster than `86785e4` | Median change | Over 5% faster | Over 5% slower | Beats both | Beats neither |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Default | First page | 1,025 | -0.18% | 397 | 385 | 1,897 | 11 |
| Default | Whole bitmap | 1,010 | -0.05% | 251 | 261 | 1,831 | 32 |
| Default | Whole RGBA | 993 | +0.01% | 216 | 230 | 1,939 | 11 |
| CPU 6 | First page | 976 | +0.17% | 384 | 430 | 1,884 | 16 |
| CPU 6 | Whole bitmap | 996 | +0.01% | 309 | 310 | 1,815 | 37 |
| CPU 6 | Whole RGBA | 1,023 | -0.09% | 309 | 310 | 1,934 | 10 |

Two papers illustrate the range of whole-bitmap results. Times are
in milliseconds. The last column compares the new build with the old
build in the same session.

| Schedule | Paper | `86785e4` | `98e9c8e` | PDFium | MuPDF | Change |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Default | `acl24-0316` | 387.18 | 165.21 | 197.27 | 218.39 | -57.3% |
| Default | `acl24-0208` | 444.07 | 295.43 | 206.94 | 228.47 | -33.5% |
| CPU 6 | `acl24-0316` | 597.60 | 245.08 | 342.30 | 359.09 | -59.0% |
| CPU 6 | `acl24-0208` | 662.31 | 487.77 | 282.81 | 375.37 | -26.4% |

Both schedules show the new build ahead of both references on
`acl24-0316`. On `acl24-0208`, both references remain faster.

The host also ran other workloads during the CPU 6 measurement.
Against the [prior run](repeat/execution.json), median per-file
whole-bitmap times for the unchanged PDFium and MuPDF builds moved
by +1.5% and +2.5% under default scheduling and by
+25.5% and +25.0% on CPU 6, respectively. All measurements are
included without a correction for system load.

### Change since December 18

The [December 18 baseline](../whole-20261218/README.md), the
[previous candidate](repeat/default.jsonl) and the [image changes](colors/default.jsonl)
use the same 2,000 documents at width 640 with eight timed rounds.
All document pixel hashes agree across these records. Each timing cell
gives P50 / P95 / P99 in milliseconds under normal Windows scheduling.
The last column counts documents that beat both reference readers
within the corresponding run.

| Delivery | `ad7e384` | `86785e4` | `98e9c8e` | P99 change since Dec 18 | Wins by run |
| --- | ---: | ---: | ---: | ---: | ---: |
| First page | 10.35 / 27.63 / 54.97 | 8.26 / 24.49 / 44.08 | 8.30 / 24.52 / 43.74 | -20.4% | 1,594 → 1,887 → 1,897 |
| Whole bitmap | 71.64 / 424.22 / 759.14 | 52.79 / 366.00 / 621.45 | 52.66 / 373.37 / 656.46 | -13.5% | 786 → 1,811 → 1,831 |
| Whole RGBA | 83.31 / 448.09 / 830.91 | 59.09 / 382.12 / 639.57 | 60.80 / 386.67 / 681.08 | -18.0% | 1,770 → 1,935 → 1,939 |
| Office bitmap | 43.77 / 54.19 / 58.62 | 27.73 / 33.83 / 36.00 | 28.70 / 37.02 / 41.38 | -29.4% | 0 → 200 → 200 |
| CJK bitmap | 207.04 / 753.70 / 1036.91 | 134.58 / 482.54 / 682.81 | 136.27 / 477.02 / 698.49 | -32.6% | 6 → 197 → 198 |
| Science bitmap | 154.67 / 483.97 / 723.62 | 117.61 / 387.54 / 607.20 | 116.82 / 359.63 / 617.72 | -14.6% | 134 → 253 → 256 |
| Large bitmap | 181.94 / 236.39 / 262.25 | 137.13 / 172.08 / 221.86 | 139.91 / 192.12 / 231.58 | -11.7% | 3 → 142 → 142 |

Each schedule provides 60 category comparisons against the faster of
PDFium and MuPDF. These cover ten categories, three delivery metrics
and two percentiles (P95 and P99). EXReader's totals in date order were
36/60 → 60/60 → 60/60 with default scheduling and
42/60 → 60/60 → 59/60 on CPU 6. Each category uses its own percentile.
Individual documents can still take longer.

Cross-day timings include changes in machine load. Between the first
and last runs, the median per-document change in whole-bitmap time for
PDFium and MuPDF was +14.2% and +15.1% with default scheduling,
and +10.5% and +10.7% on CPU 6, respectively. Use the paired
results within each run to estimate the effect of individual patches.

### Image implementation and validation

The candidate keeps eligible gray soft masks in one channel until
sampling, even when the parent needs full RGBA. JPEGs with a matte can
use the same per-channel lookup tables as raw samples. Large 8-bit CalRGB
figures reuse repeated colors and still use the original scalar transform
on misses. For 4×4 and 8×8 JPEG reduction, the SSE2 path adds whole groups
of samples in 16-bit lanes and uses the actual area at the right and
bottom edges.

Before timing, the Release build passed all 607 native tests and the
source dependency checks. The image test also passed with JPEG SIMD
disabled. Re-running the [zoom and selection tests](../zoom-20261221/README.md)
produced the same 551 zoom records, 200 text-hit records and 400 digit
records after normalizing line endings. The [native regression](colors/regression.jsonl)
matches the previous candidate on all 11 checked fields for all 2,000 PDFs.

The separately built WebAssembly module measured 2,463,289 bytes
(1,040,845 bytes with Brotli). The extended main-thread and worker tests,
streaming checks and 36 color comparisons passed in Node.js 24.19.0.
These checks do not measure browser speed. The checked-in web binary
and reader thread defaults stayed unchanged.

## Uninterrupted comparison of `8c34a4c` and `86785e4`

This run compares `8c34a4c` (baseline) with `86785e4` (candidate). The
[process record](repeat/execution.json) and [progress log](repeat/progress.txt)
cover both schedules in one process. It finished with exit code zero.
In the tables, each timing cell gives P50 / P95 / P99 in milliseconds.
Paired wins count PDFs where the candidate beat both PDFium and MuPDF.

Across ten categories, the candidate beat both reference readers in all
120 comparisons of P95 and P99 for first page, whole-document bitmap and
RGBA delivery under two schedules. The smallest lead was 3.00% at the
default-schedule P99 for the first page of scientific papers. The same
rank can correspond to different documents in each reader.

### Default scheduling

[Raw results](repeat/default.jsonl) cover 2026-12-22 04:40:52 to 2026-12-22 08:18:55 UTC.

| Group | Baseline | Candidate | PDFium | MuPDF | Paired wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Whole RGBA | 62.85 / 408.09 / 701.05 | 59.09 / 382.12 / 639.57 | 117.63 / 567.12 / 1,148.02 | 125.67 / 572.96 / 1,112.64 | 1,935/2,000 |
| Bitmap | 57.03 / 385.65 / 678.11 | 52.79 / 366.00 / 621.45 | 78.01 / 497.92 / 954.72 | 80.40 / 472.17 / 903.79 | 1,811/2,000 |
| First page | 8.65 / 24.78 / 45.14 | 8.26 / 24.49 / 44.08 | 14.43 / 33.14 / 49.84 | 16.89 / 52.11 / 66.09 | 1,887/2,000 |
| Office bitmap | 34.75 / 43.44 / 47.20 | 27.73 / 33.83 / 36.00 | 44.42 / 52.09 / 57.62 | 43.18 / 50.02 / 52.90 | 200/200 |
| Office first page | 7.63 / 8.23 / 8.38 | 7.02 / 7.57 / 7.78 | 15.37 / 16.59 / 17.21 | 16.24 / 17.55 / 17.84 | 200/200 |
| CJK bitmap | 166.34 / 567.86 / 877.45 | 134.58 / 482.54 / 682.81 | 171.07 / 639.89 / 1,098.44 | 219.50 / 678.69 / 1,043.73 | 197/200 |
| CJK first page | 12.03 / 14.35 / 15.62 | 11.49 / 14.54 / 15.18 | 14.20 / 16.66 / 17.15 | 39.29 / 57.02 / 59.32 | 195/200 |
| Large bitmap | 143.31 / 203.48 / 237.47 | 137.13 / 172.08 / 221.86 | 168.43 / 230.39 / 382.46 | 143.93 / 239.22 / 383.59 | 142/150 |
| Large first page | 9.66 / 16.81 / 17.51 | 8.96 / 15.89 / 16.41 | 13.13 / 22.91 / 24.79 | 14.46 / 24.50 / 26.42 | 149/150 |
| Science bitmap | 128.86 / 401.84 / 625.37 | 117.61 / 387.54 / 607.20 | 153.80 / 449.21 / 1,013.43 | 194.97 / 513.72 / 1,229.51 | 253/300 |
| Science first page | 12.28 / 34.72 / 70.70 | 11.76 / 36.18 / 69.93 | 18.93 / 41.72 / 97.64 | 23.54 / 47.15 / 72.09 | 255/300 |

### Logical CPU 6

[Raw results](repeat/fixed.jsonl) cover 2026-12-22 08:18:55 to 2026-12-22 12:24:29 UTC.

| Group | Baseline | Candidate | PDFium | MuPDF | Paired wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Whole RGBA | 71.35 / 456.16 / 776.65 | 67.67 / 429.18 / 727.48 | 131.60 / 666.82 / 1,364.68 | 139.79 / 653.65 / 1,253.73 | 1,933/2,000 |
| Bitmap | 65.02 / 437.46 / 761.50 | 62.80 / 420.31 / 710.14 | 88.29 / 599.58 / 1,122.14 | 94.00 / 554.70 / 1,052.10 | 1,853/2,000 |
| First page | 9.85 / 27.28 / 49.14 | 9.28 / 26.82 / 47.51 | 16.29 / 36.83 / 60.63 | 18.39 / 61.25 / 74.71 | 1,897/2,000 |
| Office bitmap | 38.80 / 49.24 / 50.77 | 31.88 / 39.33 / 40.52 | 49.86 / 58.73 / 65.66 | 49.08 / 56.26 / 59.61 | 200/200 |
| Office first page | 8.07 / 8.50 / 8.68 | 7.44 / 7.91 / 8.07 | 16.73 / 17.49 / 17.88 | 17.99 / 18.59 / 18.88 | 200/200 |
| CJK bitmap | 192.82 / 643.64 / 1,032.19 | 160.83 / 542.52 / 811.54 | 198.98 / 753.29 / 1,314.45 | 253.40 / 784.12 / 1,199.35 | 196/200 |
| CJK first page | 13.31 / 15.52 / 16.75 | 13.03 / 15.32 / 16.31 | 16.04 / 18.02 / 19.65 | 44.14 / 63.88 / 65.75 | 198/200 |
| Large bitmap | 168.65 / 218.88 / 244.66 | 160.81 / 191.77 / 238.04 | 199.93 / 264.64 / 442.09 | 171.90 / 272.26 / 450.69 | 143/150 |
| Large first page | 10.24 / 17.41 / 18.19 | 9.81 / 16.58 / 17.20 | 13.97 / 27.00 / 27.74 | 16.11 / 28.95 / 29.50 | 150/150 |
| Science bitmap | 144.89 / 447.43 / 706.19 | 136.06 / 439.37 / 688.82 | 179.15 / 519.87 / 1,189.08 | 227.25 / 614.80 / 1,546.05 | 249/300 |
| Science first page | 13.97 / 42.05 / 70.44 | 13.03 / 40.65 / 66.45 | 20.97 / 47.32 / 104.33 | 25.84 / 52.15 / 94.20 | 254/300 |

### Paired changes and losses

Changes are the median percentage differences from the baseline on the
same documents. Negative values mean less time. The last column counts
files slower than at least one reference reader under both schedules.

| Group | Default change | CPU 6 change | Persistent losses |
| --- | ---: | ---: | ---: |
| Office bitmap | -20.44% | -18.10% | 0 |
| Office first page | -8.18% | -7.71% | 0 |
| CJK bitmap | -17.26% | -15.38% | 3 |
| CJK first page | -2.26% | -2.70% | 0 |
| Large bitmap | -6.45% | -5.53% | 6 |
| Large first page | -4.91% | -5.81% | 0 |

Across all categories, 91 PDFs took at least as long as the faster
reference on the first page under both schedules. This count was 132 for
bitmap delivery and 60 for RGBA. The counts for trailing both references
on both schedules were 11, 33 and 7 respectively. Three CJK bitmap cases
recurred (`rieti-0014`, `rieti-0034` and `rieti-0193`), along with six
price tables (`prices-0034`, `prices-0036`, `prices-0085`, `prices-0197`,
`prices-0216` and `prices-0273`).

Against the earlier EXReader baseline `8c34a4c`, 13 of the 120 category
percentiles increased. Nine were first-page measurements. The other
four were the forms category at default scheduling for both whole-document
metrics. The largest increases were forms bitmap P95 (41.82 to 45.36 ms)
and engineering first-page P99 (68.98 to 73.75 ms). First-page P99 for
textbooks increased under both schedules. These figures compare the
independent rankings for each reader. The raw results above contain all
eight rounds used to calculate each document's median.

### MuPDF diagnostic check

The main tables include all 2,000 PDFs. MuPDF reported a colour profile
error on `indot-0100` and `indot-0086` and a missing `gs0` graphics state
on `acl24-0111`. It returned repeatable page pixels in each case.
The table below excludes those three documents for all four readers,
leaving 1,997 PDFs and 40,252 pages. Cells show P95 / P99 in ms.

| Schedule | Metric | Baseline | Candidate | PDFium | MuPDF |
| --- | --- | ---: | ---: | ---: | ---: |
| Default | Bitmap | 386.07 / 681.93 | 370.49 / 628.72 | 500.30 / 968.24 | 473.03 / 905.07 |
| Default | First page | 24.78 / 45.23 | 24.49 / 44.71 | 33.19 / 51.11 | 52.13 / 66.10 |
| Default | Whole RGBA | 410.63 / 722.38 | 390.07 / 650.58 | 571.43 / 1,155.62 | 573.47 / 1,148.59 |
| CPU 6 | Bitmap | 438.25 / 780.95 | 420.40 / 731.56 | 602.86 / 1,139.16 | 556.60 / 1,052.63 |
| CPU 6 | First page | 27.28 / 50.76 | 26.82 / 48.35 | 36.83 / 61.16 | 61.26 / 77.15 |
| CPU 6 | Whole RGBA | 466.48 / 798.98 | 433.94 / 749.71 | 669.71 / 1,366.92 | 654.69 / 1,305.24 |

## Native comparison of `9eff37d` and `86785e4`

The [400-document report](repeat/README.md) records eight alternating
rounds, a 32-round follow-up on 52 first-page slowdowns and the full
40,280-page audit. Median paired bitmap time fell by 6.11% for Office
and 3.48% for CJK. First-page P99 improved for Office and rose by
0.25 ms for CJK.

## Uninterrupted comparison of `e4cc688` and `9eff37d`

This run compares `e4cc688` (baseline) with `9eff37d` (candidate). The
[process record](final/execution.json) and [progress log](final/progress.txt)
cover both schedules in one process. It finished with exit code zero.
In the tables, each timing cell gives P50 / P95 / P99 in milliseconds.
Paired wins count PDFs where the candidate beat both PDFium and MuPDF.

### Default scheduling

[Raw results](final/default.jsonl) cover 2026-12-21 18:09:45 to 2026-12-21 22:21:11 UTC.

| Group | Baseline | Candidate | PDFium | MuPDF | Paired wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Whole RGBA | 85.80 / 489.56 / 896.11 | 64.93 / 422.89 / 733.73 | 133.33 / 645.07 / 1,197.56 | 134.43 / 664.79 / 1,283.73 | 1,929/2,000 |
| Bitmap | 76.31 / 464.19 / 834.56 | 55.95 / 402.35 / 706.96 | 81.96 / 548.40 / 970.39 | 87.07 / 521.55 / 981.12 | 1,805/2,000 |
| First page | 11.12 / 30.30 / 55.74 | 9.00 / 26.82 / 50.41 | 15.04 / 37.32 / 63.00 | 18.44 / 54.55 / 73.80 | 1,882/2,000 |
| Office bitmap | 50.49 / 69.85 / 119.28 | 32.37 / 45.13 / 74.43 | 48.74 / 71.82 / 109.01 | 47.80 / 66.05 / 106.71 | 200/200 |
| Office first page | 10.46 / 13.95 / 20.24 | 7.55 / 10.05 / 13.51 | 16.49 / 21.52 / 33.05 | 17.49 / 22.43 / 33.47 | 200/200 |
| CJK bitmap | 218.02 / 783.57 / 1,306.62 | 149.70 / 552.64 / 810.28 | 187.68 / 780.58 / 1,356.13 | 231.63 / 837.94 / 1,347.51 | 193/200 |
| CJK first page | 20.78 / 31.45 / 47.80 | 12.01 / 18.16 / 25.26 | 15.03 / 21.36 / 33.63 | 45.34 / 67.99 / 109.63 | 198/200 |
| Large bitmap | 168.75 / 355.01 / 573.77 | 143.33 / 291.29 / 524.81 | 180.07 / 388.23 / 598.55 | 162.30 / 375.63 / 523.28 | 142/150 |
| Large first page | 11.91 / 25.91 / 50.52 | 10.06 / 19.13 / 50.02 | 14.69 / 30.23 / 46.78 | 15.87 / 33.90 / 59.85 | 146/150 |
| Science bitmap | 155.20 / 455.87 / 753.09 | 125.97 / 414.35 / 675.19 | 163.34 / 481.71 / 891.43 | 207.64 / 606.94 / 1,242.73 | 255/300 |
| Science first page | 14.69 / 42.20 / 96.16 | 13.24 / 40.57 / 88.25 | 20.26 / 46.78 / 113.75 | 25.30 / 54.46 / 88.92 | 250/300 |

### Logical CPU 6

[Raw results](final/fixed.jsonl) cover 2026-12-21 22:21:11 to 2026-12-22 02:48:11 UTC.

| Group | Baseline | Candidate | PDFium | MuPDF | Paired wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Whole RGBA | 93.62 / 496.36 / 958.62 | 70.91 / 442.37 / 792.01 | 141.25 / 698.81 / 1,397.37 | 148.03 / 684.72 / 1,321.23 | 1,929/2,000 |
| Bitmap | 82.65 / 480.13 / 875.03 | 65.25 / 424.27 / 764.17 | 95.63 / 599.09 / 1,129.21 | 99.69 / 591.68 / 1,087.21 | 1,834/2,000 |
| First page | 11.26 / 31.07 / 56.20 | 9.78 / 28.11 / 52.57 | 16.48 / 38.40 / 63.52 | 19.59 / 61.48 / 80.34 | 1,892/2,000 |
| Office bitmap | 51.76 / 65.66 / 74.52 | 33.92 / 42.57 / 47.93 | 51.21 / 64.99 / 79.06 | 50.27 / 61.13 / 74.56 | 200/200 |
| Office first page | 10.45 / 12.30 / 16.10 | 7.65 / 8.99 / 10.94 | 16.91 / 19.48 / 24.45 | 18.08 / 20.70 / 24.14 | 200/200 |
| CJK bitmap | 245.48 / 807.76 / 1,273.41 | 167.00 / 575.08 / 955.89 | 205.94 / 782.04 / 1,475.66 | 263.52 / 798.74 / 1,340.76 | 193/200 |
| CJK first page | 23.68 / 28.16 / 32.97 | 13.61 / 16.01 / 19.99 | 16.23 / 19.28 / 21.41 | 46.83 / 66.83 / 71.59 | 198/200 |
| Large bitmap | 197.64 / 260.47 / 302.55 | 164.92 / 234.11 / 265.53 | 202.47 / 271.07 / 437.25 | 193.29 / 288.43 / 443.98 | 141/150 |
| Large first page | 12.13 / 21.13 / 22.42 | 10.28 / 17.81 / 19.21 | 14.81 / 27.16 / 28.48 | 16.31 / 28.48 / 32.49 | 149/150 |
| Science bitmap | 165.07 / 488.81 / 796.17 | 139.26 / 469.06 / 752.92 | 181.73 / 559.30 / 1,154.74 | 233.60 / 659.87 / 1,573.36 | 255/300 |
| Science first page | 14.70 / 44.06 / 84.13 | 13.42 / 41.15 / 97.58 | 21.86 / 48.14 / 113.28 | 26.76 / 57.68 / 94.84 | 249/300 |

### Paired changes and losses

Changes are the median percentage differences from the baseline on the
same documents. Negative values mean less time. The last column counts
files slower than at least one reference reader under both schedules.

| Group | Default change | CPU 6 change | Persistent losses |
| --- | ---: | ---: | ---: |
| Office bitmap | -37.02% | -34.31% | 0 |
| Office first page | -28.60% | -26.63% | 0 |
| CJK bitmap | -32.42% | -30.81% | 6 |
| CJK first page | -42.67% | -42.70% | 1 |
| Large bitmap | -17.04% | -15.08% | 4 |
| Large first page | -13.48% | -12.24% | 1 |

Of the 120 comparisons across ten categories, three measurements,
two percentiles and two schedules, the following 3 did not beat both
references. The gap is relative to the faster reference percentile, in ms.
Different documents can occupy the same rank in different readers.

| Schedule | Category | Metric | Rank | Candidate | PDFium | MuPDF | Gap |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: |
| Default | large | Bitmap | P99 | 524.81 | 598.55 | 523.28 | 1.53 |
| Default | large | First page | P99 | 50.02 | 46.78 | 59.85 | 3.24 |
| CPU 6 | science | First page | P99 | 97.58 | 113.28 | 94.84 | 2.74 |

The large-document bitmap P99 under default scheduling is `prices-0062`.
Across eight rounds its EXReader time ranged from 284 to 1,509 ms. On
CPU 6 the same file took 182.21 ms at the median, compared with 222.58 ms
for PDFium and 225.64 ms for MuPDF. Both runs remain in the report.
The 200 Office PDFs were faster in both measurements under both schedules.
The six CJK documents with persistent bitmap losses were `rieti-0014`,
`rieti-0034`, `rieti-0062`, `rieti-0193`, `rieti-0202` and `rieti-0204`.
The persistent first-page loss was `rieti-0196`. The
[summary](summary.json) includes the individual losses for each schedule.

### MuPDF diagnostic check

The main tables include all 2,000 PDFs. MuPDF reported a colour profile
error on `indot-0100` and `indot-0086` and a missing `gs0` graphics state
on `acl24-0111`. It returned repeatable page pixels in each case.
The table below excludes those three documents for all four readers,
leaving 1,997 PDFs and 40,252 pages. Cells show P95 / P99 in ms.

| Schedule | Metric | Baseline | Candidate | PDFium | MuPDF |
| --- | --- | ---: | ---: | ---: | ---: |
| Default | Bitmap | 465.83 / 835.65 | 403.19 / 708.99 | 550.36 / 988.00 | 523.28 / 1,012.22 |
| Default | First page | 30.32 / 55.87 | 26.88 / 51.60 | 37.32 / 63.31 | 55.51 / 74.15 |
| Default | Whole RGBA | 489.61 / 905.46 | 423.87 / 759.80 | 650.42 / 1,226.24 | 665.55 / 1,310.98 |
| CPU 6 | Bitmap | 482.10 / 935.54 | 425.12 / 768.48 | 614.93 / 1,136.17 | 591.73 / 1,089.37 |
| CPU 6 | First page | 31.07 / 56.20 | 28.11 / 52.99 | 38.41 / 67.33 | 61.51 / 80.64 |
| CPU 6 | Whole RGBA | 497.39 / 964.21 | 444.50 / 810.48 | 708.03 / 1,455.98 | 685.16 / 1,420.90 |

## Resumed comparison of `e4cc688` with `8c34a4c`

Both schedules completed in two processes. The default run stopped after
1,907 documents on December 20 and resumed at 20:52:50 UTC that day. The
fixed run stopped after 482 documents on December 20 and resumed at
14:29:11 UTC on December 21. Both preserved prefixes match the original
checkpoint hashes. The offline verifier checks every row in manifest order.

The next table compares the three unchanged readers with their own results
in the [December 20 comparison](../whole-20261220/README.md). Each number
is the median of individual document bitmap time ratios. A ratio of 2
means a document typically took twice as long on this part of the run.

| Schedule | Document ranks | Baseline | PDFium | MuPDF |
| --- | ---: | ---: | ---: | ---: |
| Default | 1–1,907 | 0.987 | 0.994 | 0.992 |
| Default | 1,908–2,000 | 2.188 | 2.192 | 2.262 |
| Fixed | 1–482 | 2.093 | 2.104 | 2.105 |
| Fixed | 483–2,000 | 1.081 | 1.084 | 1.080 |

All three unchanged readers slowed down during the last 93 default and the
first 482 fixed documents. Other low-priority builds and diagnostics also
ran during part of the fixed schedule. This variation affects the upper
percentiles. Both schedules are included in full, with no time rescaling
or removal of slower documents.

Each timing cell gives **P50 / P95 / P99** in milliseconds. The column
on the right counts documents where the candidate was faster than both
PDFium and MuPDF.

### Default scheduling

[Raw results](resumed/default.jsonl) cover 2026-12-20 13:24:12 to 2026-12-20 21:19:06 UTC.

| Group | Baseline | Candidate | PDFium | MuPDF | Paired wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Whole RGBA | 83.92 / 458.91 / 821.72 | 66.39 / 428.65 / 723.03 | 123.58 / 607.35 / 1,135.16 | 132.74 / 601.96 / 1,123.39 | 1,920/2,000 |
| Bitmap | 73.32 / 433.51 / 769.25 | 59.41 / 399.33 / 696.35 | 83.63 / 528.56 / 937.96 | 88.22 / 510.04 / 895.21 | 1,675/2,000 |
| First page | 9.88 / 27.23 / 50.79 | 8.77 / 25.93 / 47.05 | 13.95 / 33.59 / 62.91 | 16.92 / 52.62 / 69.02 | 1,859/2,000 |
| Office bitmap | 44.14 / 90.96 / 102.26 | 33.80 / 68.96 / 78.93 | 42.72 / 87.27 / 102.38 | 42.09 / 84.94 / 94.15 | 200/200 |
| Office first page | 9.48 / 17.86 / 19.46 | 7.39 / 14.03 / 15.02 | 14.90 / 27.44 / 30.30 | 16.27 / 29.50 / 34.23 | 200/200 |
| CJK bitmap | 201.14 / 675.70 / 1,070.06 | 160.17 / 557.08 / 873.99 | 167.96 / 634.24 / 1,047.80 | 212.15 / 647.30 / 987.86 | 145/200 |
| CJK first page | 19.58 / 24.95 / 40.05 | 11.35 / 14.42 / 25.20 | 13.61 / 16.47 / 29.03 | 39.81 / 56.79 / 78.44 | 187/200 |
| Large bitmap | 164.86 / 221.11 / 432.79 | 137.49 / 206.68 / 402.25 | 170.94 / 231.68 / 431.98 | 161.03 / 236.88 / 491.08 | 138/150 |

### Logical CPU 6

[Raw results](resumed/fixed.jsonl) cover 2026-12-20 21:19:06 to 2026-12-21 18:09:35 UTC.

| Group | Baseline | Candidate | PDFium | MuPDF | Paired wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Whole RGBA | 118.67 / 645.40 / 1,327.04 | 98.05 / 577.95 / 1,148.93 | 185.12 / 875.15 / 1,834.15 | 193.78 / 858.59 / 1,711.68 | 1,914/2,000 |
| Bitmap | 107.41 / 616.45 / 1,255.35 | 88.67 / 557.28 / 1,123.26 | 125.15 / 745.36 / 1,608.20 | 128.57 / 732.77 / 1,397.36 | 1,696/2,000 |
| First page | 13.62 / 46.46 / 70.98 | 12.43 / 41.91 / 64.39 | 18.30 / 53.07 / 87.36 | 23.84 / 74.41 / 132.94 | 1,880/2,000 |
| Office bitmap | 56.75 / 110.35 / 136.23 | 43.38 / 84.13 / 104.02 | 57.18 / 104.57 / 134.24 | 54.91 / 103.37 / 120.37 | 199/200 |
| Office first page | 11.00 / 21.47 / 23.67 | 8.68 / 16.23 / 18.06 | 17.44 / 33.46 / 37.83 | 18.73 / 35.27 / 39.16 | 200/200 |
| CJK bitmap | 286.19 / 887.01 / 1,526.82 | 227.67 / 743.33 / 1,317.19 | 244.35 / 944.05 / 2,466.28 | 323.24 / 1,034.49 / 1,397.36 | 137/200 |
| CJK first page | 26.17 / 52.72 / 58.48 | 15.02 / 29.75 / 33.86 | 17.43 / 33.10 / 35.25 | 61.91 / 127.09 / 143.32 | 193/200 |
| Large bitmap | 216.78 / 426.78 / 559.37 | 191.26 / 376.28 / 493.46 | 223.61 / 469.66 / 563.09 | 212.69 / 522.21 / 576.79 | 138/150 |

In the resumed comparison, `8c34a4c` had lower Office bitmap times than both
references for every PDF under default scheduling and 199 of 200 on CPU 6.
The fixed exception was `fed41-0231`. Office first-page times were lower than
both references in all 200 documents under both schedules. In the CJK
category, the candidate lost to at least one reference in both schedules on
47 documents for bitmap and three for first-page delivery. Seven CJK bitmap
times exceeded both references under default scheduling and eight on CPU 6.

The [baseline](regression-baseline.jsonl) and [candidate](regression-native.jsonl) regressions
cover the same 40,280 pages. The bitmap digest for every document matches
the earlier full-page reference. The expected changes to the two text digests
are unchanged from the previous audit.

## Reproduction and interpretation

This is a replay of the [published manifest](../manifest.json). The samples,
including the former holdout, have been used for regression and analysis.
The Office category consists of exported PDFs. The CJK category includes
186 Japanese documents, six Chinese documents and eight Korean documents.

The four measurements come from two revisions of EXReader, PDFium and
MuPDF. On this Windows 11 machine the CPU is an Intel Core Ultra 7 256V.
The tests used Python 3.14.7, pypdfium2 5.15.2, PyMuPDF 1.28.2, NumPy
2.5.2 and Pillow 12.3.0. The native builds used GCC 16.2.0, Ninja 1.13.2,
CMake 4.4.2, Release optimization, the same dependency pins and the
same Liberation Sans fallback. Diagnostic benchmarks and reproducible
build flags were disabled.

The [frozen runner](https://github.com/NoGod3524/EXReader/blob/8c34a4c74478e351777a8195ebfa5ff9faea0b85/tools/production_corpus/whole_2000.py)
has SHA-256 `226fcf589ed623ec7cc7c70ca3622e97db38c7fee36ccedf726c8599cb56a355`.
Each schedule covers the same 2,000 files and 40,280 pages at a target
width of 640 pixels. Each document gets one warm-up and eight timed rounds.
The order rotates by document and round, then reverses after round four.
Windows default scheduling runs first. The second pass pins the process
to logical processor 6. Each pass records 64,000 whole-document renders
and three timings per render, or 192,000 measurements.

* **Bitmap** includes document open and the time to produce the reader's
  native bitmap for each page.
* **First page** includes document open and delivery of the first RGBA image.
* **Whole RGBA** includes document open and RGBA delivery for every page.

Input reads, verification hashes and document close are outside the timed
sections. Each PDF contributes its median over eight rounds. Tables report
the median and nearest-rank P95 and P99 of those per-document medians.
Lower times are better. A paired win requires a strictly smaller time than
both reference readers on that particular PDF. A lower P99 can coexist with
individual losses.

For each PDF, EXReader's bitmap must match across revisions. All four
readers must independently repeat their own output across rounds and
schedules. Different engines can produce different pixels. The warm-up
also checks EXReader against the [published full-page digest](../regression-widefill.jsonl).
The [earlier text audit](../whole-20261220/README.md) documents two
intentional text changes in `rieti-0020` and `acl24-0223`.
The [zoom and selection audit](../zoom-20261221/README.md) covers the
engine at `9eff37d` and records the remaining ambiguities separately.

Run the [offline verifier](../../../../tools/production_corpus/check_whole_2000_20261221.py)
from the repository root. It checks file digests, every document, all
eight rotations, runtime identities, timing fields, checkpoint prefixes,
cross-run pixels, MuPDF diagnostics and five text regressions. It also recomputes
[summary.json](summary.json) and [SHA256SUMS](SHA256SUMS).

```powershell
python -B -X utf8 tools/production_corpus/check_whole_2000_20261221.py
```

To repeat a timing run with the original device-local corpus and the
same native binaries, use the frozen runner at its linked revision and
the full reader commit IDs listed below. Set `$repo` to that checkout, `$work` to the
prepared corpus root and `$out` to a new result directory. The header
of each JSONL lists the matching binary names, sizes and SHA-256 values.

```powershell
$beforeGit = "86785e43c10941150aa59b4ab8226b031f384ecc"
$afterGit = "98e9c8e72dae9985ea207335bcd0cc9f6c3c0d66"
python -B -X utf8 "$repo/tools/production_corpus/whole_2000.py" $work --before $baseline --after $candidate --out-dir $out --status "$out/status.txt" --regression "$repo/docs/validation/blind-2/regression-widefill.jsonl" --before-git $beforeGit --after-git $afterGit --rounds 8 --cpu 6
```

The preceding full run compared `8c34a4c` with `86785e4`.
The two earlier comparisons used
`e4cc6880c01cde709aba8a72b1aa373cf624003d` as the baseline and
`8c34a4c74478e351777a8195ebfa5ff9faea0b85` or
`9eff37de8ec5bf886987be07d39c461a57b20163` as the candidate.
The [400-document comparison](repeat/README.md) uses the intermediate
revision `9eff37d` as its baseline. The [parallel experiment](../page-workers-20261222/README.md)
uses `86785e4` on a separate 40-document panel. The four-reader
measurements here use serial page delivery throughout.

Clock values depend on the host. The verifier checks identities and
timings in the archived records. A new timing run will have its own
timestamps, per-round measurements and output hashes.
