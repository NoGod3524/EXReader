# Rendering PDF pages in parallel on Windows

Yinuo Xu · December 22, 2026 UTC

The [latest full-corpus test](images/README.md) uses `98e9c8e` with the
image changes. Across 2,000 PDFs, up to four workers after page one
gave a median 1.78× whole-document speedup. The parallel mode finished
1,807 PDFs faster. The reader's default scheduling stays unchanged.

The [earlier full-corpus test](corpus/README.md) compares serial rendering
with four workers after page one across 2,000 PDFs and 40,280 pages.
It includes 313 documents with only one or two pages.

This [C++17 experiment](study.cpp) measures the time to the first bitmap and the time to render all pages with EXReader [`86785e4`](https://github.com/NoGod3524/EXReader/commit/86785e43c10941150aa59b4ab8226b031f384ecc). It uses 40 public PDFs with 944 pages. The ordinary reader and the four-reader comparison keep their existing scheduling.

Across the 40 PDFs, starting eight workers together gave a median 3.42× whole-document speedup. The first page took 24.05% longer at the median. Starting the other seven workers after the first page gave a median 2.40× speedup. The first-page difference in that test (-2.96%) is subject to scheduling noise.

For interactive reading, a useful starting point on this machine is to render the first page and then use four workers. This gave a 2.28× median speedup while the peak working set stayed at 361.9 MiB. The delayed eight-worker run used 140.1 MiB more. Reading a few pages can have a different cost from finishing a book.

### Results

| Workers | First page (ms) | First page change | Whole PDF (ms) | Speedup | Wins | Peak working set (MiB) | Peak commit (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 10.60 | — | 116.51 | 1.00× | — | 146.7 | 141.1 |
| 2 | 11.25 | +3.32% | 69.96 | 1.70× | 40/40 | 219.7 | 230.2 |
| 4 | 11.58 | +8.29% | 42.14 | 2.68× | 40/40 | 367.3 | 379.2 |
| 8 | 13.07 | +24.05% | 31.28 | 3.42× | 40/40 | 491.2 | 509.0 |
| 1 then 2 | 10.62 | -1.07% | 74.43 | 1.55× | 40/40 | 206.5 | 215.3 |
| 1 then 4 | 10.28 | -1.45% | 47.95 | 2.28× | 40/40 | 361.9 | 370.7 |
| 1 then 8 | 10.23 | -2.96% | 40.42 | 2.40× | 40/40 | 502.0 | 517.0 |

The worker count includes the calling thread. In the last three rows, the caller completes page one before starting any other workers. Each timing cell is the median of 40 per-document medians. Changes and speedups are the medians of paired ratios, so they can differ from ratios of table cells. A win means less time than serial rendering on the same document.

### Whole-document speedup by group

| Workers | Office (8) | Price tables (10) | CJK (12) | Papers (10) |
| --- | ---: | ---: | ---: | ---: |
| 2 | 1.64× | 1.78× | 1.73× | 1.63× |
| 4 | 2.55× | 2.91× | 2.72× | 2.42× |
| 8 | 3.27× | 4.39× | 3.80× | 3.01× |
| 1 then 2 | 1.40× | 1.64× | 1.60× | 1.42× |
| 1 then 4 | 1.77× | 2.58× | 2.30× | 1.94× |
| 1 then 8 | 2.08× | 3.41× | 2.99× | 2.19× |

### How the comparison works

The [input list](workers-input.txt) takes eight documents per group at equally spaced mid-quantiles after sorting by page count and ID. These 32 selections exclude files over 64 pages and the eight follow-ups. The follow-ups cover two price tables, two Japanese reports, two science papers and one document each in Chinese and Korean. All inputs come from the [published regression corpus](../manifest.json). This small panel was selected for diagnosis.

The Windows 11 host has an Intel Core Ultra 7 256V and eight logical processors. The [run record](workers.json) identifies the reader DLL, fallback font, input list, executable and source code. The prototype loads input bytes and prepares eight separate fonts before timing. Each worker opens a private document because a single document and its font cannot be used concurrently. The caller renders page one. An atomic counter assigns later pages. At most one worker starts per page.

Each document starts with an untimed serial render. The six parallel configurations must match that reference byte for byte on every visible RGBA row at a target width of 640 pixels. The prototype releases the reference images before timing. In each of [14 rounds](workers.tsv), all seven modes render the whole document with new handles. The order rotates seven times, then repeats those orders in reverse. Each mode occupies each position twice. The 3,920 measured runs include thread startup, document opening, bitmap release, document teardown and thread joins. First-page timing stops when the first bitmap is ready. File I/O, reference checks and display are outside the timed region.

The [process memory measurements](workers-memory.tsv) start one process per mode and render all 944 pages once without holding reference images. The two columns record the process high-water marks for resident memory and committed memory. They include input and font storage. These are separate measurements from the timings.

### Reproduction

Run the [offline checker](../../../../tools/production_corpus/check_page_workers_20261222.py) from the repository root to verify the records, sample order and reader identity and recompute the tables.

```powershell
python -B -X utf8 tools/production_corpus/check_page_workers_20261222.py
```

To measure again, use the matching 64-bit Windows Release build and MinGW GCC 16.2. Set `$build` to the folder with the DLL and import library, `$work` to the prepared corpus root, and keep the executable beside the DLL. The sample uses the same Liberation Sans input as the four-reader test.

```powershell
$ids = "docs/validation/blind-2/page-workers-20261222/workers-input.txt"
$font = "$work/node/build/pdfjs/standard_fonts/LiberationSans-Regular.ttf"
$exe = "$build/check_page_workers.exe"
g++ -std=c++17 -O2 -Wall -Wextra -Wpedantic -Werror -municode -pthread -static -Iinclude docs/validation/blind-2/page-workers-20261222/study.cpp "$build/libexreader.dll.a" -lpsapi -o $exe
Get-Content -LiteralPath $ids | & $exe $font "$work/corpus"
foreach ($mode in "serial","2","4","8","lead2","lead4","lead8") {
  Get-Content -LiteralPath $ids | & $exe $font "$work/corpus" --memory $mode
}
```
