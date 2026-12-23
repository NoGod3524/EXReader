# Complete 2,000-document regression comparison

Yinuo Xu · 2026-12-19 UTC

## Scope and regression status

This comparison times all 2,000 documents and 40,280 pages of the frozen `blind-2` manifest at
width 640 under Windows-default scheduling and on logical processor 6. It compares the EXReader
build before the last optimization series (`536a0091389e2c2a053ab43b15faf21cc28538f8`) with the
final build (`27ae38f592d9e877b924b0867fd9f80a5d23f782`), PDFium and MuPDF.

This is a **regression set**, not a fresh blind or holdout test. The corpus was already examined
during the optimization work, including the former 400-document holdout split. The earlier
[whole-20261218 comparison](../whole-20261218/README.md) and its
[original checker](../../../../tools/production_corpus/check_whole_2000.py) remain unchanged and
are not mixed with these records. The runner is
[whole_2000.py](../../../../tools/production_corpus/whole_2000.py); this submission also includes
its checkpoint-resume identity fix and [recovery test](../../../../tests/test_whole_2000_resume.py).
The reproducible checker for these records is
[check_whole_2000_regression.py](../../../../tools/production_corpus/check_whole_2000_regression.py).

The measurements ran on Windows 11 with an Intel Core Ultra 7 256V, Python 3.14.7, pypdfium2
5.15.2, PyMuPDF 1.28.2, NumPy 2.5.2 and Pillow 12.3.0. The two EXReader libraries were GCC MinGW x64
Release builds with SHA-256 digests `8f3d90f3...` (baseline) and `c407beea...` (final), recorded in
full in the raw headers.

## Protocol and resume disclosure

The Windows-default schedule ran from 2026-12-19 02:32:27 UTC to 06:23:58 UTC (13,891 s, or
03:51:31); the fixed processor-6 schedule ran from 06:23:58 UTC to 10:47:47 UTC (15,829 s, or
04:23:49), including the interruption described below. Each document received one untimed warm-up
and eight timed rounds with four resident readers in one process. Reader order rotated by document
and round and reversed after round four. The runner verified the manifest digest, document SHA-256,
page counts, per-document warm-up RGBA digest against `regression-widefill.jsonl`, and stable pixel
hashes across every round and reader.

Each document contributes the median of its eight rounds. P50 is the average of ranks 1,000 and
1,001; P95 and P99 are nearest ranks 1,900 and 1,980 of the 2,000 document medians. RGBA delivery
includes the adapter's conversion and copy; native bitmap stops at EXReader's native output;
first page includes opening and page 1 through RGBA. Sums are sums of document medians in seconds.

**Restart disclosure.** During the fixed schedule, the monitoring supervisor's stdout pump stopped
updating at document 88. The benchmark child continued writing fsynced raw records through document
148. At 06:42:59 UTC the child was stopped to replace the pump wrapper. Three initial resume
attempts were rejected by a latent checkpoint-header key mismatch (`baseline_git`/`native_git`
versus the written `before_git`/`after_git` keys); after correcting the validation and its targeted
test, the resumed child started at 06:43:41 UTC, with logical processor 6 affinity verified, and
continued from document 149 through document 2000. Completed records 1-148 and 149-2000 are one
fixed-schedule JSONL file with its original start timestamp; no completed record was lost,
duplicated or edited. About 42 s elapsed between stopping and successful resume. The supervisor's
separate human-readable stdout log lacks lines for documents 89-148, but the raw JSONL contains all
of them. The records at the boundary (for example document 149, `register39-0135`) show ordinary
timing values; the gap is disclosed rather than hidden.

## Whole-document and first-page results

Each entry in this table is **P95 / P99 in milliseconds**; lower is faster.

| Schedule and output | Earlier EXReader | Final EXReader | PDFium | MuPDF |
| --- | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 445.84 / 803.77 | 431.36 / 751.18 | 559.02 / 1130.36 | 561.45 / 1079.62 |
| Default, native bitmap | 426.88 / 759.27 | 408.93 / 715.02 | 488.53 / 907.60 | 464.57 / 893.67 |
| Default, first page RGBA | 27.75 / 55.34 | 25.61 / 45.41 | 32.39 / 47.11 | 50.82 / 62.67 |
| Processor 6, whole-document RGBA | 515.65 / 935.87 | 485.87 / 867.86 | 662.53 / 1309.11 | 650.10 / 1262.09 |
| Processor 6, native bitmap | 495.43 / 882.32 | 468.34 / 821.50 | 588.84 / 1108.27 | 556.99 / 1046.38 |
| Processor 6, first page RGBA | 31.36 / 65.92 | 28.84 / 53.54 | 36.44 / 59.05 | 61.93 / 73.77 |

The corresponding **P50** values in milliseconds are:

| Schedule and output | Earlier EXReader | Final EXReader | PDFium | MuPDF |
| --- | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 80.59 | 74.93 | 116.23 | 123.48 |
| Default, native bitmap | 72.46 | 65.19 | 72.16 | 80.82 |
| Default, first page RGBA | 9.92 | 9.92 | 13.97 | 16.76 |
| Processor 6, whole-document RGBA | 93.86 | 88.43 | 130.33 | 138.15 |
| Processor 6, native bitmap | 86.29 | 77.31 | 86.69 | 91.90 |
| Processor 6, first page RGBA | 10.91 | 10.83 | 16.25 | 18.53 |

The final EXReader has the lowest point estimate in 17 of the 18 displayed P50/P95/P99 cells;
default first-page P50 rounds to the same 9.92 ms as the earlier EXReader (9.918 vs 9.920 ms,
earlier slightly lower). It is lower than both independent
references at P95 and P99 in all six schedule/output rows, and at P50 in all rows.

### Sums of document medians

| Schedule and output | Earlier EXReader | Final EXReader | PDFium | MuPDF | Final vs earlier |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 302.39 s | 282.67 s | 406.57 s | 419.56 s | -6.52% (-19.72 s) |
| Default, native bitmap | 275.28 s | 255.83 s | 293.18 s | 299.20 s | -7.07% (-19.45 s) |
| Default, first page RGBA | 26.57 s | 25.71 s | 32.79 s | 41.50 s | -3.23% (-0.86 s) |
| Processor 6, whole-document RGBA | 345.70 s | 322.78 s | 462.50 s | 479.69 s | -6.63% (-22.92 s) |
| Processor 6, native bitmap | 319.59 s | 297.21 s | 349.16 s | 355.64 s | -7.00% (-22.38 s) |
| Processor 6, first page RGBA | 29.95 s | 28.85 s | 37.81 s | 48.12 s | -3.68% (-1.10 s) |

### Per-document wins

Counts use each document's median of eight rounds; a tie is not a win.

| Final EXReader beats | Default RGBA | Default bitmap | Default first | Fixed RGBA | Fixed bitmap | Fixed first |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Earlier EXReader | 1,560 | 1,572 | 1,096 | 1,725 | 1,731 | 1,110 |
| PDFium | 1,910 | 1,410 | 1,684 | 1,905 | 1,465 | 1,688 |
| MuPDF | 1,935 | 1,431 | 1,919 | 1,959 | 1,439 | 1,943 |
| Both PDFium and MuPDF | 1,868 | 1,143 | 1,646 | 1,890 | 1,178 | 1,662 |
| All three other readers | 1,461 | 921 | 889 | 1,622 | 1,009 | 889 |

## First-page P99 and remaining gaps

First-page P99 is **55.34 -> 45.41 ms** on the default schedule (-17.93% against the earlier
EXReader, and -3.60% against PDFium's 47.11 ms) and **65.92 -> 53.54 ms** on processor 6 (-18.78%
against the earlier EXReader, and -9.33% against PDFium's 59.05 ms). The final EXReader has the
lowest first-page P99 among all four readers under both schedules, while P50 is flat versus the
earlier EXReader (9.92 ms default, 10.83 vs 10.91 ms fixed).

The first-page tail does not imply uniform dominance. PDFium still wins the first-page median on
316 default and 312 fixed documents, and the CJK category has a visible remaining gap: PDFium
P95/P99 is 16.7/18.7 ms versus final 25.1/26.0 ms under default scheduling and 17.8/19.4 versus
27.4/28.7 ms on processor 6. The largest per-document first-page deficits against the best
reference are `acl24-0298` (+34.41 ms default), `congress116-0008` (+31.09 ms default and +33.47 ms
fixed) and `acl24-0313` (+26.36 ms default and +32.99 ms fixed).

For native bitmap, the final EXReader lowers P95/P99 against the earlier build in every row
(default 426.88/759.27 -> 408.93/715.02; fixed 495.43/882.32 -> 468.34/821.50) and beats both
references at P95 and P99 under both schedules. That tail advantage is not uniform per document:
it wins the native-bitmap median against both references on only 1,143 / 2,000 default and
1,178 / 2,000 fixed documents, and against the earlier EXReader on 1,572 / 1,731. The office
category is still slower than both references at P50/P95/P99 native bitmap (default final
44.3/54.8/60.0 ms versus PDFium 43.4/51.9/56.2 and MuPDF 42.5/49.8/52.6; fixed final
50.0/62.3/64.3 versus 49.7/58.3/63.3 and 49.3/56.5/59.0), winning both references on only
24 / 200 default and 18 / 200 fixed office documents. Archive is also slightly slower than the
earlier EXReader at P50/P95/P99 (default RGBA 254.9/642.3/803.3 versus 252.1/638.7/793.9; fixed
286.4/735.2/932.6 versus 286.2/732.3/928.4), although it remains faster than both references.

Under whole-document RGBA, the final EXReader still loses to the best reference on 132 default and
110 fixed documents (winning both on 1,868 and 1,890). The largest median deficits are
`acl24-0208` (+277.00 ms default, +371.82 ms fixed), `acl24-0006` (+256.51 / +285.01 ms) and
`acl24-0139` (+210.09 / +189.79 ms). These residual gaps are part of the result, not excluded
outliers.

## Dense tables (150 `prices-*` documents)

The 150 dense tables are the `large` manifest category (all `prices-*` documents, 5,341 pages).
Values below are P50 / P95 / P99 in milliseconds; the sum is the sum of document medians and the
last columns count final wins against both independent references and against the earlier
EXReader.

| Schedule / output | Earlier EXReader | Final EXReader | PDFium | MuPDF | Final sum | vs earlier | Wins vs both refs / earlier |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Default, RGBA | 210.19 / 253.03 / 287.38 | 183.09 / 241.16 / 274.94 | 264.45 / 326.49 / 459.25 | 260.40 / 350.86 / 464.65 | 27.27 s | -11.58% | 150 / 147 |
| Default, bitmap | 187.90 / 228.90 / 259.85 | 158.38 / 217.93 / 251.05 | 169.08 / 227.57 / 363.38 | 147.10 / 238.79 / 362.14 | 23.70 s | -12.98% | 64 / 147 |
| Default, first page | 12.03 / 18.91 / 20.93 | 10.62 / 18.23 / 19.77 | 12.89 / 22.87 / 25.18 | 14.43 / 26.39 / 27.65 | 1.74 s | -5.26% | 128 / 101 |
| Processor 6, RGBA | 240.32 / 268.99 / 293.39 | 206.58 / 256.50 / 282.76 | 294.62 / 361.80 / 540.16 | 293.02 / 383.74 / 551.47 | 30.57 s | -11.79% | 150 / 150 |
| Processor 6, bitmap | 219.75 / 247.18 / 271.66 | 186.86 / 236.27 / 261.40 | 196.08 / 263.30 / 444.64 | 169.85 / 273.44 / 447.27 | 27.32 s | -12.94% | 60 / 149 |
| Processor 6, first page | 13.48 / 20.66 / 21.66 | 11.90 / 20.51 / 21.50 | 13.66 / 26.86 / 28.24 | 16.00 / 28.98 / 30.31 | 1.95 s | -4.75% | 128 / 92 |

Dense-table RGBA is a complete win against both references (150/150 both schedules), and the final
EXReader wins every dense-table RGBA median against the earlier build on the fixed schedule.
Native-bitmap tails also improve substantially, but the per-document
picture is more mixed: MuPDF has a lower dense-table bitmap median (147.10 vs 158.38 ms default;
169.85 vs 186.86 ms fixed), and the final EXReader wins both references on only 64/150 and
60/150 dense-table bitmap medians even though its P95/P99 and summed medians are lower. First-page
dense-table wins against both references are 128/150 on both schedules; against the earlier
EXReader the median wins are 101/150 default and 92/150 fixed.

## Integrity and reproducibility

Every schedule contains the same 2,000 unique manifest ids, 40,280 pages, eight rounds and four
readers per document: 64,000 timed RGBA measurements per schedule (128,000 across both), with the
same counts for first-page and native-bitmap details. Every time is positive and finite. Baseline
and final EXReader produced the same pixel hash on all 2,000 documents in both schedules; all four
readers reproduced their hashes across both schedules; every warm-up regression digest matched
`regression-widefill.jsonl`. The two EXReader libraries were never mixed with historical timing
records.

To reproduce the validation and summary from the repository root:

```
python -B tools/production_corpus/check_whole_2000_regression.py
```

The legacy `tools/production_corpus/check_whole_2000.py` continues to validate the unchanged
`whole-20261218` files. The runner checkpoint-resume fix is exercised independently by:

```
python -B tests/test_whole_2000_resume.py
```

Files in this directory: [default.jsonl](default.jsonl) and [fixed.jsonl](fixed.jsonl) are the
complete original per-document records with every round, detail and digest;
[summary.json](summary.json) is the audited summary including all category P50/P95/P99 values;
[audit.txt](audit.txt) is the checker output; [SHA256SUMS](SHA256SUMS) covers the four data files.

## Limitations

These are paired point estimates on one Windows host and one frozen corpus, using one warm-up
followed by eight rounds; they are not a claim of universal superiority or cross-machine
significance. Hash parity verifies output stability at width 640, not visual correctness at other
scales or on other platforms. The fixed schedule was resumed once at document 148->149 after
about 42 s of interruption; the raw record is complete and its original start timestamp is
preserved, with the stdout-log gap documented above. The 24-hour reading test remains deferred.
Variance and tail estimates remain sensitive to host load and thermal state, and the reported
losses and worst-document gaps are retained without exclusion.

Yinuo Xu
