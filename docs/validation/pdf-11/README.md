# PDF compatibility follow-up for the 11 incomplete documents

Yinuo Xu · 2026-12-14

The [previous run](../pdf-16/final.jsonl) recorded 1,989 complete files. Development used the five diagnostic failures. Six holdout failures stayed reserved for the full census. This is a regression check on a previously measured corpus.

## Changes and scope

DeepSeek Harness examined radial paint costs and Flate allocation hints in an isolated copy. Review of the actual failing pages showed that small transparency groups were rasterizing full-page masks and repeated image objects had identical compressed data. The integrated changes address these costs while keeping the work limits.

- For a bounded group the renderer builds its soft mask in local coordinates and includes the translated origin and dimensions in the cache key. A full-device mask was previously built and then cropped.
- Display paths can use a known raster size to guide Flate allocation. Separate RGB image objects may share a cached texture only if their scalar dictionaries, compressed data and gray soft masks match. Comparison is bounded and charged. The test changes mask bytes and interpolation independently.
- One document writes LaTeXiT equation source as invisible text at an unrepresentable coordinate. The reader recognizes a narrowly constrained metadata-only run without installing that matrix or emitting XML as page text. Tests reject visible text, ordinary strings and incomplete metadata at the same coordinate. The document's original bytes are unchanged.

## Reference check

Four newly rendered diagnostic pages were compared at 640 × 829 with PyMuPDF 1.28.2. MAE is mean absolute RGB channel error on a 0–255 scale. The check does not certify individual glyphs or text extraction.

| Document | Page | RGB MAE |
| --- | ---: | ---: |
| pmlr-0042 | 3 | 4.79 |
| pmlr-0052 | 5 | 4.47 |
| pmlr-0052 | 14 | 2.82 |
| pmlr-0262 | 4 | 5.21 |

## Reproduction

Follow the [environment instructions](../pdf-351/README.md) at engine commit cef6bbf64. Use a fresh output path. The second command compares the stored evidence.

~~~sh
python -B tools/production_corpus/native_first.py WORK NEW.jsonl cef6bbf6451facbf7eabd5583804bf603728efcd --all-pages
python -B tools/production_corpus/compare_all_pages.py docs/validation/pdf-11/final.jsonl --baseline docs/validation/pdf-16/final.jsonl
~~~

Native 640 px previews, three lanes, 30 seconds per document. Local tests overlapped the census. Timings are unsuitable for performance comparisons.

## Acceptance

[Full census](final.jsonl) · [Comparison with the previous run](comparison.json)

| Split | Previously incomplete | Recovered | Still incomplete |
| --- | ---: | ---: | ---: |
| Diagnostic | 5 | 3 | 2 |
| Holdout | 6 | 0 | 6 |
| Total | 11 | 3 | 8 |

1,992 of 2,000 documents completed every draw. The 1,989 previously complete files retained identical pixel and text hashes. No file lost successful draw or text calls. Draws rose from 36,214 to 36,218 of 36,245. Text calls rose from 36,240 to 36,241. U+FFFD counts remained at 300,504. All 605 local tests passed and all 396 frozen exports were present.

Eight files still account for 27 missing draws. First errors include two unsupported stream filter or parameter configurations, one unknown composite encoding, one unsupported oversized image format and four resource limits. The two remaining diagnostic documents hit the operation and decompression budgets. Holdout coverage did not improve in this round.
