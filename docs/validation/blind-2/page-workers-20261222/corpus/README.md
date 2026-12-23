# Rendering 2,000 PDFs with four workers after page one

Yinuo Xu · December 22, 2026 UTC

Rendering page one before starting additional workers gave a median
**2.06× whole-document speedup** across 2,000 public PDFs and 40,280 pages.
The four-worker configuration finished 1,802 documents faster. Both
configurations matched all 2,000 published document hashes computed
from individual page bitmaps in the validation pass. These worker counts
apply to the benchmark. The reader keeps its existing defaults.

For full-document rendering on this machine, keep one- and two-page
PDFs serial and use four workers after the first page for documents
of five or more pages. All 1,584 documents with at least
five pages finished faster, with a median 2.28× speedup. Three or four
pages gave mixed results, with 82 wins in 103 documents. The smallest
speedup among the longer documents was 1.02×. These measurements cover
one device and a width of 640 pixels.

## Time to first bitmap and last page

| Measurement (ms) | Serial P50 | Four P50 | Serial P95 | Four P95 | Serial P99 | Four P99 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| First page | 8.19 | 8.06 | 24.83 | 24.56 | 43.84 | 43.95 |
| Whole PDF | 57.69 | 28.05 | 365.00 | 136.93 | 617.89 | 220.81 |

First-page P99 increased by 0.11 ms, while the median paired first-page
time decreased by 0.87%. The extra threads start after that measurement
and cannot accelerate work that has already finished. Differences that small are consistent
with run-to-run variation. A single-page PDF starts no additional
threads in either mode. With two pages, opening another document can cost
more than rendering the one remaining page.

All 200 Office documents, 200 CJK reports, 150 price tables and 300
scientific papers had lower whole-document medians with four workers.
The two modes render the same pages, with independent document
and font handles to avoid sharing mutable state.

## Effect of document length

| Pages per PDF | Documents | Faster with four | Median speedup | First-page change | Serial whole (ms) | Four whole (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| All | 2,000 | 1,802 | 2.06× | -0.87% | 57.69 | 28.05 |
| 1 | 190 | 88 | 1.00× | +0.12% | 5.97 | 5.99 |
| 2 | 123 | 48 | 0.97× | +1.05% | 7.31 | 7.57 |
| 3–4 | 103 | 82 | 1.22× | -0.88% | 12.46 | 11.74 |
| 5–8 | 133 | 133 | 2.05× | -0.74% | 96.21 | 43.63 |
| 9–16 | 542 | 542 | 2.06× | -0.82% | 61.18 | 28.27 |
| 17–32 | 650 | 650 | 2.28× | -1.04% | 91.68 | 37.85 |
| 33–64 | 240 | 240 | 2.78× | -1.47% | 150.28 | 54.44 |
| 65+ | 19 | 19 | 3.21× | -0.70% | 545.79 | 162.03 |

The two time columns give median whole-document times. Speedup is the
median of each document's serial time divided by its parallel time.
For first-page change the ratio is parallel over serial, minus one.
Negative values mean a shorter wait. Each document contributes one
median per mode across eight timed rounds. A win requires strictly less
time to finish the document.

## Category results

The last two columns give serial / four-worker times in milliseconds
at the stated percentile. P95 and P99 use nearest ranks. Each engine
configuration has its own ranking.

| Category | Faster with four | Median speedup | First-page change | Whole P95 (ms) | Whole P99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Archive | 249/250 | 2.79× | -0.98% | 588.27 / 186.39 | 696.81 / 217.01 |
| CJK | 200/200 | 2.54× | -1.13% | 457.04 / 151.26 | 686.14 / 329.26 |
| Engineering | 97/150 | 1.05× | -0.32% | 280.17 / 123.06 | 447.61 / 180.01 |
| Financial | 250/250 | 1.92× | +0.21% | 44.34 / 15.22 | 44.87 / 15.86 |
| Forms | 70/100 | 1.08× | -0.78% | 44.33 / 30.66 | 81.31 / 47.60 |
| Government | 144/250 | 1.03× | +0.12% | 53.74 / 19.19 | 1274.95 / 394.47 |
| Price tables | 150/150 | 2.83× | -1.68% | 172.97 / 61.82 | 217.53 / 75.46 |
| Office | 200/200 | 2.01× | -0.38% | 37.18 / 17.37 | 38.84 / 17.76 |
| Papers | 300/300 | 2.12× | -1.79% | 384.66 / 200.66 | 608.15 / 386.99 |
| Textbooks | 142/150 | 2.24× | -0.85% | 157.24 / 58.82 | 207.45 / 91.06 |

## Memory

| Mode | Peak working set (MiB) | Peak commit (MiB) |
| --- | ---: | ---: |
| Serial | 163.9 | 162.3 |
| Four after page one | 455.0 | 460.1 |

Two fresh processes rendered the corpus once each in
[serial](serial.tsv) and [four-worker](lead4.tsv) mode. Each process
kept the same eight fallback font handles as the timing experiment.
The extra workers raised peak resident memory by 291.0 MiB.
The figures give the process high-water marks across the entire run.
They include the PDF input and font storage.

## Protocol

The [Windows C++17 driver](../../../../../tools/production_corpus/check_page_workers.cpp)
ran on an Intel Core Ultra 7 256V with all eight logical processors
available. It loaded the same EXReader
[revision](https://github.com/NoGod3524/EXReader/commit/86785e43c10941150aa59b4ab8226b031f384ecc)
and fallback font as the [four-reader experiment](../../whole-20261221/README.md).
This experiment compares two ways of using EXReader. The four-reader
tables use serial page delivery.

The [execution record](execution.json) covers the timing process from
2026-12-22 12:27:14 UTC to 2026-12-22 13:13:39 UTC and two separate
memory measurements. [Input order](input.txt) follows all 2,000 entries
in the [manifest](../../manifest.json) with no page-count cutoff.
The longest document has 2,126 pages.

For every PDF, the caller opens a document and renders page one.
In parallel mode, it then starts up to three more threads and continues
to render pages itself. The total thread count is capped at the page
count. Each additional thread opens a separate document using the shared
input bytes and a private font handle. An atomic page counter assigns
work. Workers can finish pages out of order.

Round zero in the [raw timings](pair.tsv) checks input bytes and page
output at 640 pixels wide. Each thread hashes the visible RGBA rows
of its own pages. The driver combines page hashes and dimensions in
page order, which keeps memory bounded for long books. Both modes must
match the [published regression hashes](../../regression-widefill.jsonl).
The remaining eight rounds use new document handles. Serial runs first
in rounds 1, 4, 6 and 7. Parallel runs first in rounds 2, 3, 5 and 8.

First-page timing runs from before opening the document until the first
native bitmap is ready. Whole-document timing includes thread startup,
opening all handles, rendering, bitmap release, closing documents and
joining workers. Reading files, preparing font handles, hashing and
displaying pixels are outside the timed interval. Reading only part
of a book may give a different result.

## Reproduction

Run the [offline verifier](../../../../../tools/production_corpus/check_worker_pair_20261222.py)
from the repository root. It checks the driver, recorded process
identities, document order, input and bitmap hashes, all timed pairs
and memory records. It recomputes every summary group.

```powershell
python -B -X utf8 tools/production_corpus/check_worker_pair_20261222.py
```

For a new measurement, use Windows x64 and MinGW GCC 16.2 with the same
Release DLL. Set `$build` to its directory and `$work` to the local corpus
root with the matching files and font. The executable loads the DLL
from its own directory.

```powershell
$ids = "docs/validation/blind-2/page-workers-20261222/corpus/input.txt"
$exe = "$build/worker_pair.exe"
$font = "$work/node/build/pdfjs/standard_fonts/LiberationSans-Regular.ttf"
g++ -std=c++17 -O2 -Wall -Wextra -Wpedantic -Werror -municode -pthread -static -Iinclude tools/production_corpus/check_page_workers.cpp "$build/libexreader.dll" -lpsapi -lbcrypt -o $exe
Get-Content -LiteralPath $ids | & $exe $font "$work/corpus" --pair
Get-Content -LiteralPath $ids | & $exe $font "$work/corpus" --memory serial
Get-Content -LiteralPath $ids | & $exe $font "$work/corpus" --memory lead4
```

New timings and process IDs will vary. The records here use LF line
endings. The verifier also reconstructs the original Windows CRLF
output for each process and checks its SHA-256 digest.
