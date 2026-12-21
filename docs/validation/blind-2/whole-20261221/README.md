# Whole-document PDF rendering on Windows

Yinuo Xu · 2026-12-21 UTC

This report compares native EXReader builds with PDFium and MuPDF on the
same 2,000 public PDFs. The [zoom and selection results](../zoom-20261221/README.md)
also cover 400 Office and CJK documents with a paired comparison of the two
most recent revisions.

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
latest engine and records the remaining ambiguities separately.

Run the [offline verifier](../../../../tools/production_corpus/check_whole_2000_20261221.py)
from the repository root. It checks file digests, every document, all
eight rotations, runtime identities, timing fields, checkpoint prefixes,
cross-run pixels and both text regressions. It also recomputes
[summary.json](summary.json) and [SHA256SUMS](SHA256SUMS).

```powershell
python -B -X utf8 tools/production_corpus/check_whole_2000_20261221.py
```

To repeat a timing run with the original device-local corpus and the
same native binaries, use the frozen runner at its linked revision and
the full reader commit IDs. Set `$repo` to that checkout, `$work` to the
prepared corpus root and `$out` to a new result directory. The header
of each JSONL lists the matching binary names, sizes and SHA-256 values.

```powershell
$beforeGit = "e4cc6880c01cde709aba8a72b1aa373cf624003d"
$afterGit = "8c34a4c74478e351777a8195ebfa5ff9faea0b85"
python -B -X utf8 "$repo/tools/production_corpus/whole_2000.py" $work --before $baseline --after $candidate --out-dir $out --status "$out/status.txt" --regression "$repo/docs/validation/blind-2/regression-widefill.jsonl" --before-git $beforeGit --after-git $afterGit --rounds 8 --cpu 6
```

Clock values depend on the host. The verifier checks identities and
timings in the archived records. A new timing run will have its own
timestamps, per-round measurements and output hashes.
