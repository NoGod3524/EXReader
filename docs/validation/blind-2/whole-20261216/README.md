# Whole-document timing checkpoint

Yinuo Xu · 2026-12-16 UTC

The timed comparison stopped after **388 documents (6,040 pages)** on logical processor 6 and **240 documents (3,982 pages)** under default Windows scheduling. The latter 240 documents are a subset of the 388. Only those matched documents contribute to the table. The separate [correctness run](../regression-edgefill.jsonl) covered all 2,000 documents and 40,280 pages. These are regression measurements on the [published corpus](../README.md).

## Matched results

Whole-document RGBA P95 and P99 were lower for EXReader than for both reference adapters under both scheduling settings. With default scheduling, PDFium had the lowest bitmap P95 and first-page P95. On the 24 price tables, EXReader delivered RGBA first on all 24 under default scheduling, but never produced the native bitmap ahead of both other readers.

Each entry gives **P95 / P99 in milliseconds**. Lower is faster. The last column counts individual documents by median time.

| Scheduling | Output | Earlier EXReader | Current EXReader | PDFium | MuPDF | Current EXReader faster than both |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Windows default | Whole document, RGBA | 650.96 / 1293.20 | 486.60 / 869.51 | 536.34 / 1098.97 | 604.75 / 1091.29 | 204 / 240 |
| Windows default | Whole document, native bitmap | 633.95 / 1261.90 | 461.48 / 838.52 | 451.53 / 955.44 | 494.98 / 944.28 | 90 / 240 |
| Windows default | First page, RGBA | 52.35 / 86.71 | 41.90 / 77.74 | 35.39 / 98.11 | 57.46 / 70.18 | 188 / 240 |
| Processor 6 | Whole document, RGBA | 730.41 / 1465.06 | 529.19 / 952.29 | 610.87 / 1266.75 | 687.92 / 1154.32 | 203 / 240 |
| Processor 6 | Whole document, native bitmap | 706.84 / 1443.59 | 507.08 / 931.11 | 550.03 / 1149.04 | 586.81 / 1032.49 | 98 / 240 |
| Processor 6 | First page, RGBA | 62.36 / 93.96 | 51.07 / 79.48 | 38.50 / 120.85 | 66.48 / 79.26 | 190 / 240 |

The earlier revision was [2cb5d6415](https://github.com/NoGod3524/EXReader/commit/2cb5d6415a1332305eeecf329908d0b9bda22f9e) and the current revision was [3a814a339](https://github.com/NoGod3524/EXReader/commit/3a814a339a1ac948385e106e374d539bbbb8598d). The Windows x64 Release builds ran on an Intel Core Ultra 7 256V at a page width of 640 pixels. The [fresh-process panel](native-overall.jsonl) records the input manifest, build and library fingerprints, versions and text checks. The panel covers the original 40 documents and is excluded from the repeated timings below.

The [timing runner](../../../../tools/hell_corpus/repeat_whole.py) rotates the order of all four readers for eight timed passes after a warm-up. Each document contributes the median of its eight times. P95 and P99 are nearest ranks 228 and 238 of 240. The bitmap time includes opening, page geometry and rendering. RGBA delivery also includes the adapter's conversion and copy. The PDFium and MuPDF adapters use Pillow for conversion. The first-page time includes opening the document.

## Saved measurements

| Documents | Pages | Default scheduling | Processor 6 |
| ---: | ---: | --- | --- |
| 40 | 595 | [Original panel](repeat-overall.jsonl) | [Original panel](fixed-overall.jsonl) |
| 200 | 3,387 | [Extension](repeat-extended.jsonl) | [Extension](fixed-extended.jsonl) |
| 80 | 1,044 | No run | [Block 00](fixed-block-00.jsonl) |
| 68 | 1,014 | No run | [Block 01, incomplete](fixed-block-01.partial.jsonl) |

Block 01 contains the first 68 of its planned 80 documents, ending at `register39-0321`. Each saved document has all eight timed passes. The runner was stopped before `register39-0254` was recorded. The file retains its original header and has no completion footer. Both extra blocks are excluded from the matched comparison.

The two EXReader builds produced matching pixel hashes on every saved document. All four readers reproduced their respective image hashes across the two schedules on the matched set. The current build's regression hash for each document also matches the [full regression](../regression-edgefill.jsonl). [SHA-256 checksums](SHA256SUMS) cover all seven JSONL files with LF line endings.
