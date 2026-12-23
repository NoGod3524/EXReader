# Office and CJK rendering on Windows

Yinuo Xu · December 22, 2026 UTC

This experiment compares [`9eff37d`](https://github.com/NoGod3524/EXReader/commit/9eff37de8ec5bf886987be07d39c461a57b20163)
with [`86785e4`](https://github.com/NoGod3524/EXReader/commit/86785e43c10941150aa59b4ab8226b031f384ecc)
on 400 PDFs and 8,828 pages. The candidate rendered the native bitmap
faster on 193 of 200 Office PDFs and 179 of 200 CJK PDFs. Office first-page
P99 improved from 10.12 to 9.55 ms. CJK first-page P99 increased from
14.70 to 14.95 ms, and its bitmap P95 rose from 391.33 to 393.55 ms.

The candidate reuses stencil buffers inside a paint operation. It also
avoids repeated clipping, colour conversion and glyph setup, and caches
a validated CID mapping within a single document. Both builds render one
page at a time. The separate
[parallel experiment](../../page-workers-20261222/README.md) reports the
cost of opening an independent document per worker.

The [full-page audit](regression.jsonl) checks all 11 fields for
every document against the earlier run. The same C++ probe used for
[zoom and selection](../../zoom-20261221/README.md) reproduced the three
published TSV files after normalizing line endings, including 6,660
renders and the remaining 213 CJK and 39 digit overlaps. These are
geometric ambiguities on Japanese pages.

The native Release build passed all 607 tests. With buffer reuse disabled,
the image test also passed. The WebAssembly build used Emscripten 4.0.21
and measured 2,462,567 bytes, or 1,040,264 bytes with Brotli. The main
thread and Worker passed their extended suites and all 36 colour checks.
Streaming and Worker pool tests passed as well.

## Direct comparison with `9eff37d`

The [paired run](native-pair.jsonl) compares the two EXReader revisions
on logical processor 2. Each of the 400 PDFs gets a warm-up and eight timed
rounds, with each reader going first four times. Each row covers
200 documents. Wins count files with a lower candidate time. The change
is the median percentage difference across matched PDFs.
Times give P50 / P95 / P99 in ms.

| Group | Metric | `9eff37d` | `86785e4` | Change | Wins |
| --- | --- | ---: | ---: | ---: | ---: |
| Office | Bitmap | 23.87 / 32.15 / 39.83 | 22.50 / 29.07 / 36.67 | -6.11% | 193 |
| Office | First page | 6.21 / 7.33 / 10.12 | 6.07 / 7.18 / 9.55 | -2.09% | 134 |
| Office | Whole RGBA | 29.34 / 38.25 / 47.63 | 27.83 / 35.69 / 45.06 | -4.99% | 191 |
| CJK | Bitmap | 115.02 / 391.33 / 609.50 | 108.54 / 393.55 / 603.89 | -3.48% | 179 |
| CJK | First page | 10.08 / 13.29 / 14.70 | 9.98 / 13.33 / 14.95 | -0.61% | 110 |
| CJK | Whole RGBA | 137.28 / 464.52 / 716.39 | 131.09 / 467.16 / 710.85 | -2.93% | 175 |

## Timing follow-up

The first comparison identified 52 PDFs (1,088 pages) where the median
first-page time rose by more than 5%. No bitmap time crossed that threshold. The [repeat run](native-recheck.jsonl)
covers this set in four blocks of eight rounds. The first and last
blocks reverse the original document order. The middle two use the
original order. Each block includes a fresh warm-up. The comparison
uses the median over 32 new measurements per reader. The first table
keeps its original measurements.

| Metric | Initially over 5% slower | Still over 5% slower |
| --- | ---: | ---: |
| Bitmap | 0 | 0 |
| First page | 52 | 0 |

Of those 52 documents, 41 had a lower median first-page time on the
second run. The largest remaining increase was 2.43%. The panel was
selected using the initial slowdowns. This follow-up measures their
repeatability and cannot estimate performance across all PDFs.

## Reproduction

The [whole-document report](../README.md) describes the same device,
toolchain and measurement boundaries. The native target width was 640
pixels. Every run verified matching image digests for both builds,
including the complete warm-up output. The PDF files and fallback font
match the [public corpus](../../manifest.json). The CJK group includes
186 Japanese, six Chinese and eight Korean documents.

Run the [offline checker](../../../../../tools/production_corpus/check_whole_2000_20261221.py)
from the repository root to verify recorded timings, library hashes and
pixels. Use the additional commands to measure again with a prepared
corpus root, the same two DLLs and separate, new output files. The
follow-up uses the archived document list to keep the comparison fixed.

```powershell
$check = "tools/production_corpus/check_whole_2000_20261221.py"
python -B -X utf8 $check
python -B -X utf8 $check --native-pair $work $prior $candidate $result
python -B -X utf8 $check --repeat-hotspots $work $prior $candidate $followup
```
