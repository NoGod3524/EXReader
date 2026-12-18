# Complete 2,000-document timing comparison

DeepSeek Harness · 2026-12-18 UTC

All 2,000 documents in the frozen blind-2 manifest (40,280 pages, 640-pixel page width) were timed
from the first page through the last page. The four readers were the EXReader build before the three
optimization commits (`ad7e384766a4ea32700a4b172d66131c6b5f5ad0`), the current EXReader
(`615935ecc4467930d37074cfaa7f83fe367ec7dc`, including `566601079`, `65d4b7a3a` and `615935ecc`),
PDFium and MuPDF. The earlier EXReader is named `baseline` and the current EXReader `native` in the
raw records.

The Windows-default schedule ran first (02:19:09 to 06:12:08 UTC); logical processor 6 was then
pinned for the full `fixed` schedule (06:12:08 to 11:18:57 UTC). Each schedule had one untimed
warm-up and eight timed rounds per document. Reader order rotated across documents and rounds and
reversed after round four. All four readers were resident in one process and the document order was
the frozen manifest order. The runs used Windows 11 on an Intel Core Ultra 7 256V, Python 3.14.7,
pypdfium2 5.15.2, PyMuPDF 1.28.2, NumPy 2.5.2 and Pillow 12.3.0. Both EXReader libraries were GCC
MinGW x64 Release builds; their SHA-256 digests were `969c3502...` before and `c33c0735...` after.

Each document contributes its median of the eight rounds. P50 is the average of ranks 1,000 and
1,001; P95 and P99 are nearest ranks 1,900 and 1,980 of 2,000 document medians. RGBA delivery
includes the adapter's conversion and copy; native bitmap stops at EXReader's native output;
first page includes opening and page 1 through RGBA. The last column counts documents whose
current-EXReader median beat both independent references.

| Schedule and output | Earlier EXReader | Current EXReader | PDFium | MuPDF | Current beats both |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 448.09 / 830.91 | 444.49 / 821.90 | 531.25 / 1078.58 | 541.30 / 1078.16 | 1,792 / 2,000 |
| Default, native bitmap | 424.22 / 759.14 | 417.39 / 761.94 | 457.15 / 871.82 | 434.11 / 770.51 | 891 / 2,000 |
| Default, first page RGBA | 27.63 / 54.97 | 26.83 / 53.47 | 30.46 / 47.11 | 47.94 / 62.25 | 1,612 / 2,000 |
| Processor 6, whole-document RGBA | 592.58 / 1060.15 | 588.12 / 1056.03 | 754.95 / 1507.58 | 738.99 / 1408.72 | 1,790 / 2,000 |
| Processor 6, native bitmap | 577.89 / 1030.63 | 567.31 / 1025.51 | 674.93 / 1253.60 | 613.56 / 1178.17 | 882 / 2,000 |
| Processor 6, first page RGBA | 37.11 / 74.34 | 37.08 / 72.87 | 41.70 / 67.67 | 67.25 / 85.45 | 1,617 / 2,000 |

Each entry is **P95 / P99 in milliseconds**; lower is faster. The corresponding values, including
P50 and per-category tails, are in [summary.json](summary.json). The P50 values in milliseconds
are:

| Schedule and output | Earlier EXReader | Current EXReader | PDFium | MuPDF |
| --- | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 83.31 | 78.42 | 120.48 | 123.66 |
| Default, native bitmap | 71.64 | 69.14 | 71.32 | 76.55 |
| Default, first page RGBA | 10.35 | 9.76 | 13.83 | 15.98 |
| Processor 6, whole-document RGBA | 113.25 | 108.33 | 150.29 | 160.61 |
| Processor 6, native bitmap | 102.13 | 98.37 | 102.72 | 108.18 |
| Processor 6, first page RGBA | 13.13 | 12.48 | 18.07 | 20.89 |

## Reading the result

The current EXReader has the unique lowest point estimate at both P50 and P95 in all six
schedule/output rows. At P99 it is lower than both independent references for RGBA and native
bitmap under both schedules; PDFium has the lowest first-page P99 under both schedules. Among the
18 displayed P50/P95/P99 cells, the earlier EXReader is lower only at default-schedule native-bitmap
P99 (759.14 vs 761.94 ms). The processor-6 first-page P95 difference between the two EXReader
versions (37.08 vs 37.11 ms) is effectively flat. These are paired point estimates on one machine,
not a claim of universal or statistically significant superiority.

Against the earlier EXReader, the current build reduced the sum of document medians in every
schedule/output row:

| Schedule | RGBA sum | Native bitmap sum | First-page sum |
| --- | ---: | ---: | ---: |
| Default | 302.86 -> 296.25 s (-2.2%) | 271.32 -> 264.82 s (-2.4%) | 26.97 -> 26.05 s (-3.4%) |
| Processor 6 | 401.95 -> 394.38 s (-1.9%) | 372.15 -> 364.49 s (-2.1%) | 35.03 -> 33.97 s (-3.0%) |

The current build won 1,605 / 1,559 RGBA, 1,594 / 1,571 bitmap and 1,460 / 1,472 first-page paired
document medians against the earlier EXReader under default / fixed scheduling. The corresponding
counts of current-vs-both-reference wins are in the table; per-document dominance is not complete,
especially at the native bitmap stage. Under default scheduling, the current build's RGBA P95 was
lowest in 9 of 10 categories and PDFium was lower for engineering (345.7 vs 351.5 ms). Native-bitmap
P95 was lowest in 3 of 10 default categories and 6 of 10 fixed categories; first-page P95 was lowest
in 7 of 10 default and 9 of 10 fixed categories. Fixed-schedule RGBA P95 was lowest in all 10
categories. The complete category P50/P95 values are in the summary.

## Integrity and files

Each schedule contains the same 2,000 unique manifest ids and 40,280 pages, with eight rounds and
four readers for every document. That gives 64,000 timed RGBA measurements per schedule, or
128,000 across the two schedules; the same per-schedule and combined counts apply to first-page
and native-bitmap measurements. The two EXReader versions produced the same pixel hash on every
document; each reader reproduced its hash in both schedules; the warm-up RGBA digest of the current
EXReader matched the checked-in [full regression](../regression-widefill.jsonl) for all 2,000
documents. The runner would have stopped on a hash change, missing reader or failed render. The
independent [audit script](../../../../tools/production_corpus/check_whole_2000.py) rechecks record
coverage, all 8 rounds x 4 readers, digest equality and regression agreement, and reproduces the
summary.

Files: [default.jsonl](default.jsonl) and [fixed.jsonl](fixed.jsonl) are the original per-document
records with every round and timing; [summary.json](summary.json) is the audited summary;
[audit.txt](audit.txt) is the audit output; [SHA256SUMS](SHA256SUMS) covers the data files.
The runner is [whole_2000.py](../../../../tools/production_corpus/whole_2000.py).
