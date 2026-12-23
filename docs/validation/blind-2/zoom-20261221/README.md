# Native PDF zoom, CJK text selection and full-page regression

Yinuo Xu · 2026-12-21 UTC

This is a replay of the [published PDF corpus](../manifest.json). The Office
category contains exported PDFs. The workload does not exercise DOCX or XLSX
editing. The original blind results and the [previous text audit](../whole-20261220/README.md)
are retained separately.

## What changed

* [0c2518e](https://github.com/NoGod3524/EXReader/commit/0c2518ee8c72ff99096c0f844929934142fe64e7)
  charges all four scanline passes and the active interval of wide, thin fills
  in non-isolated groups. Small local rows retain their previous charge.
* [5e19f2f](https://github.com/NoGod3524/EXReader/commit/5e19f2fc2a42d44c974844a8434e65b227da0cde)
  keeps the midline of oversized horizontal font cells and corrects overlap
  from compressed closing punctuation, backspaced blanks and empty paragraphs.
* [3207d9b](https://github.com/NoGod3524/EXReader/commit/3207d9b7ebccf29e18e235d19f1a9b89502e0a9c)
  integrates packed one-bit DeviceGray CCITT scans directly at reading sizes
  up to 2,048 pixels on both axes when the full display decoder would exceed
  its pixel cap. The ordinary 1,024-pixel preview policy stays in force for
  other images. The source, memory, cancellation and work limits still apply.
* [03d7dd0](https://github.com/NoGod3524/EXReader/commit/03d7dd0c1715f6380f525d4e39ad57ced058524f)
  measures the ink in unusually tall Type 1 cells, including marks above
  subscripts. It preserves the midpoint of large WinAnsi and CID text
  cells, and trims overprinted spaces and compressed CJK punctuation
  next to digits.
* [9eff37d](https://github.com/NoGod3524/EXReader/commit/9eff37de8ec5bf886987be07d39c461a57b20163)
  accelerates small glyph masks and thin strips on supported native builds.
  Tests compare against FreeType and the general path rasterizer. Repeated
  transformed clips can reuse their rasterized coverage while the parent
  stays live. Pattern sampling skips copies that can only touch transparent
  rows or columns. Both changes keep the original work charges.

The final Windows Release build passed all 607 CTest cases. The layer
check found no inverse references or includes. The extended WebAssembly
reader, worker and streaming checks passed. The reader and worker matched
the released color references in all 36 comparisons. The test WebAssembly
binary was 2,458,209 bytes with SHA-256
`87c91892a7783e6213e9d0511f488470cba64395266692ce686e6eab289e4831`.

## Multiple zoom levels

[zoom.tsv](zoom.tsv) covers 200 Office, 200 CJK and 150 large PDFs, plus
one paper with corrected formula parentheses. The probe opens both readers
once per document. It samples the first, middle (`1 + floor(n/2)`) and last
page, including each page once, then adds pages 26–37 of `rieti-0020` and
page 3 of `acl24-0223`. Each of the 1,665 pages is requested at widths
320 → 961 → 1,280 → 320. The final image must match the initial one exactly.

All 6,660 candidate renders succeeded on the first attempt with SDK defaults.
The earlier engine reached its work limit for the two larger widths on every
one of the 186 RIETI covers. Only the comparison reader retried these 372
renders with a bounded 2,147,483,648-unit work budget. All 6,659 comparable
RGBA images matched row by row, including the retries.

The remaining case was `rieti-0117`, page 56 at width 1,280. The baseline
hit the image limit. The source is a rotated 9,904 × 14,060 fax. PyMuPDF
decoded PDF object 199 to 17,406,280 packed bytes. A separate C++ loop
integrated all source bits with integer fractional-area weights and verified
all 1,154,560 output pixels, including alpha, at 1,280 × 902. It also required
nonblank ink. This is an independent area reference for this one image.

Columns are document ID, document pages, sampled pages, reviewed scalar
changes and baseline limits (page and width, with `scan` for the fax).
Relative to `e4cc688`, the text check preserves the 2,158 Japanese table
corrections and fourteen formula parentheses from the prior audit, including
four additional inferred line breaks in the formula document. Ten exact
queries in Japanese, Chinese, Korean and numeric text must return the right
UTF-8 range and a matching hit on the first glyph.

## Hit testing

[hits.tsv](hits.tsv) covers every page in the 200-document CJK category.
For each unflagged single-scalar region in U+3041–30FF, U+3400–4DBF,
U+4E00–9FFF or U+AC00–D7A3, the probe tests the original center against
both readers at zero tolerance. It requires unchanged UTF-8 bytes, region
order, byte offsets and flags, and matching glyph centers within 0.000001
source units. The comparison reader here is `8c34a4c`, which already has
the text mapping corrections.

| Group | Documents | Pages | Centers | Earlier region selected before | After |
| --- | ---: | ---: | ---: | ---: | ---: |
| Chinese | 6 | 39 | 26,461 | 15,579 | 0 |
| Japanese | 186 | 6,721 | 4,205,951 | 3,949 | 213 |
| Korean | 8 | 40 | 33,931 | 18,608 | 0 |
| Total | 200 | 6,800 | 4,266,343 | 38,136 | 213 |

The columns give the ID, pages, centers, both overlap counts, identical
quadrilaterals and identical text labels. Each remaining tie also existed
before the change. A separate point-in-quad check verifies that the earlier
region actually contains the center. Six Japanese PDFs have
213 remaining overlaps, including 78 pairs of identical boxes. In 73 of
those pairs the text labels are identical too. Page 50 of `rieti-0045`
accounts for 127 overlaps.
The public hit test keeps the first region in provider order on ties. These
counts measure ambiguity at centers. They do not measure OCR accuracy or
all possible clicks. The Chinese and Korean samples are small.

[digits.tsv](digits.tsv) repeats the same checks for unflagged single ASCII
digits on all 8,828 pages of the Office and CJK categories. Measurements
cover the same points before and after the change.

| Group | Documents | Pages | Digit centers | Earlier region selected before | After |
| --- | ---: | ---: | ---: | ---: | ---: |
| Office | 200 | 2,028 | 740,149 | 0 | 0 |
| Chinese | 6 | 39 | 2,083 | 939 | 0 |
| Japanese | 186 | 6,721 | 1,100,546 | 1,429 | 39 |
| Korean | 8 | 40 | 1,769 | 757 | 0 |
| Total | 400 | 8,828 | 1,844,547 | 3,125 | 39 |

Nine Japanese PDFs account for the remaining 39 ties. Twelve are on page
14 of `rieti-0058`. No new ties were observed in either test.

## Paired native rendering

[native-pair.jsonl](native-pair.jsonl) compares `8c34a4c` with `9eff37d`
on the same 400 exported Office and CJK PDFs, at width 640. After one
warm-up per reader, the two DLLs alternate first position in an ABBA BAAB
order, reversed on alternate documents. The first-page time includes opening
the document and returning the first RGBA buffer. Whole bitmap time includes
open and rendering to native bitmaps. Whole RGBA time also includes copying
the pixels, checking the buffer and releasing the bitmap. Hashing and file
I/O are outside these timers.

| Group | Measure | Earlier P50 / P95 / P99 (ms) | Candidate P50 / P95 / P99 (ms) | Median ratio | Wins |
| --- | --- | ---: | ---: | ---: | ---: |
| Office | Whole RGBA | 46.22 / 65.19 / 80.55 | 38.84 / 54.38 / 70.68 | 0.8416 | 198/200 |
| Office | Bitmap | 39.33 / 55.58 / 69.34 | 31.78 / 45.08 / 52.39 | 0.8142 | 200/200 |
| Office | First page | 8.84 / 11.94 / 15.25 | 8.14 / 11.48 / 13.74 | 0.9285 | 182/200 |
| CJK | Whole RGBA | 219.74 / 701.63 / 1,143.48 | 191.77 / 612.79 / 989.36 | 0.8624 | 197/200 |
| CJK | Bitmap | 191.94 / 636.03 / 1,045.76 | 160.42 / 548.98 / 874.55 | 0.8415 | 198/200 |
| CJK | First page | 13.57 / 18.51 / 21.55 | 13.07 / 18.00 / 20.51 | 0.9594 | 163/200 |

The median per-document reduction in whole bitmap time was 18.58% for
Office and 15.85% for CJK. Office improved on all 200 documents. Two
Japanese documents were slower on this measure. `rieti-0046` took 279.09 ms
versus 270.48 ms and `rieti-0049` took 256.56 ms versus 254.79 ms.
The first-page median paired reductions were 7.15% and 4.06% respectively.
The first page took longer in 18 Office and 37 CJK documents.

The ratio is the median of the 200 per-document ratios of eight-round
medians in each group. A win requires a strictly lower median for that
document. The process ran at idle priority on logical CPU 2 while another
timing run used CPU 6. This is a paired diagnostic. The four-reader tests
use separate full-corpus runs.

### Rechecking individual slowdowns

The 400-document table above is the original result. We took all 56 PDFs
where the newer build failed to win on at least one measure, totaling
1,611 pages, then repeated the eight-round protocol twice per file.
The [first repeat](recheck-1.jsonl) uses reverse document order and the
[second repeat](recheck-2.jsonl) restores manifest order. The columns count
only the files that were slower on that measure in the original panel.

| Group | Measure | Slower initially | Slower or tied once more | Slower or tied both times |
| --- | --- | ---: | ---: | ---: |
| Office | Whole RGBA | 2 | 0 | 0 |
| Office | Bitmap | 0 | 0 | 0 |
| Office | First page | 18 | 3 | 0 |
| CJK | Whole RGBA | 3 | 0 | 0 |
| CJK | Bitmap | 2 | 0 | 0 |
| CJK | First page | 37 | 15 | 3 |

The two whole bitmap losses reversed in both repeats. Three CJK documents
had longer first-page times in all three blocks. We kept these three in
manifest order and ran [12 additional eight-round blocks](first-96.jsonl)
with the same whole-book protocol and one warm-up per reader per block.
For each file below the medians use all 96 new first-page times per reader.
The last column counts lower candidate medians within each eight-round block.

| Document | Earlier median (ms) | Candidate median (ms) | Faster blocks |
| --- | ---: | ---: | ---: |
| `rieti-0031` | 12.825 | 12.372 | 12/12 |
| `rieti-0107` | 10.209 | 9.850 | 10/12 |
| `ssaZh-0005` | 7.741 | 7.336 | 9/12 |

In the longer follow-up, all three first-page medians were lower for the
candidate. The short runs show why a slowdown on a single file needs to
be checked again. All outputs matched the original RGBA digests.

Selection by the first result makes these repeats useful for locating
repeatable slowdowns. Retesting a selected subset cannot provide a new
overall win rate. The verifier lists the individual document IDs that
were slower or tied in the original run and both shorter repeats.

## All pages and reproduction

[regression.jsonl](regression.jsonl) records 2,000 documents and 40,280 pages
at width 640 with one draw and one text snapshot per page. All eleven stored
correctness fields per document match the last reviewed text regression,
including the bitmap and text digests. The Office, CJK and large groups have
zero U+FFFD. The full set still includes the previously documented literal
U+FFFD on page 19 of `acl24-0185` and seven white pages in six files.

The [offline checker](../../../../tools/production_corpus/check_pdf_zoom_20261221.py)
verifies the input identities, expected document rows, original regression
digests and all eight result files. Run it from the repository root.

```powershell
python -B -X utf8 tools/production_corpus/check_pdf_zoom_20261221.py
```

To repeat the [C++ probe](../../../../tools/production_corpus/check_pdf_zoom.cpp)
with the external corpus, use a local Windows x64 GCC 16.2 Release build,
PowerShell 7.4 or later, and PyMuPDF 1.28.2 for the optional preparation step.
Supply the same Liberation Sans fallback, baseline, text-corrected and final
DLLs. Each build uses the [same dependency pins](../../../../cmake/deps.cmake).
The table lists the SHA-256 values from this run.

| Input | SHA-256 |
| --- | --- |
| Baseline `e4cc688` | `60f65cd53455b13b97ee2cd9c4e9743bbd4c0ecad3d7afae37c4b79dda50b057` |
| Text baseline `8c34a4c` | `3a265157b77ed7dfc27abe665b6eca0f11b977081f5310a9285f3ccd1da6fcad` |
| Candidate `9eff37d` | `369e53c639fdee5145b8fb36be564d971f7a7a026fd66846936296dd20e2de3b` |
| LiberationSans-Regular.ttf | `f8ace1f892b2bd9dc1792ba7f097fa7588f84fed48321480e04de5390828221f` |
| Packed fax | `25a24e2e40aa20644b4870641e36f8402f5aba09354e39475823fc34780341b6` |

```powershell
python -B -X utf8 tools/production_corpus/check_pdf_zoom_20261221.py --prepare "$work/corpus" $out
g++ -std=c++17 -O2 -Wall -Wextra -Werror -municode -Iinclude tools/production_corpus/check_pdf_zoom.cpp -o "$out/probe.exe"
Get-Content "$out/zoom-input.txt" | & "$out/probe.exe" $base $final $font "$work/corpus" "$out/reference-fax.raw" > "$out/zoom.tsv"
Get-Content "$out/hits-input.txt" | & "$out/probe.exe" --hits $textBase $final $font "$work/corpus" > "$out/hits.tsv"
Get-Content "$out/digits-input.txt" | & "$out/probe.exe" --digits $textBase $final $font "$work/corpus" > "$out/digits.tsv"
python -B -X utf8 tools/production_corpus/check_pdf_zoom_20261221.py --native-pair $work $textBase $final "$out/native-pair.jsonl"
python -B -X utf8 tools/production_corpus/check_pdf_zoom_20261221.py --recheck $work $textBase $final $out
```

The repeat command selects its panel from the checked-in initial timings.
Both timing commands expect new output files. To match the diagnostic setup,
use an idle-priority process. The runner pins itself to logical processor 2.
Normalize CRLF to LF when comparing the three ASCII tables. For the all-page
replay, put the candidate at `$work/native/libexreader.dll`, use the fallback
under `$work/node/build/pdfjs/standard_fonts` and run the following at the
engine revision. The JSONL includes host timings and timestamps, so a new
run should be compared on its correctness fields.

```powershell
$hash = (Get-FileHash "$work/native/libexreader.dll").Hash.ToLowerInvariant()
python -B -X utf8 tools/production_corpus/native_first.py $work "$out/regression.jsonl" $hash --fresh --all-pages
```
