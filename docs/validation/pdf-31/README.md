# PDF compatibility follow-up for the 31 incomplete documents

Yinuo Xu · 2026-12-14

The [prior census](../pdf-47/final.jsonl) completed 1,969 documents. Development used 21 diagnostic failures. The 10 remaining holdout failures were reserved for the all-page comparison. The corpus is unchanged and the holdout has been measured previously.

## Review decisions

DeepSeek Harness proposed releasing newly decoded samples and downsampling additional large preview images. The integrated change gives the preview conversion temporary ownership of fresh large Flate samples before any pointer is published in the shared cache. The allocation stays charged through conversion. Pre-existing cached samples remain borrowed. A regression test keeps a borrowed stream live across preview release. For simple rasters the expected byte count guides buffer growth after an initial prefix inflates. The existing checksum, predictor and sample-length checks still apply. No new downsampling threshold was introduced.

Repeated forms can share a resolved, resource-independent ICC transform across resource dictionaries. Large RGB figures use more color memo slots when the image-chain budget permits. Source samples and conversions still consume the existing work budgets. The diagnostic run recovered two documents with many JPEGs and a document with many forms. One many-image document still exceeded decompression work.

Fixed single-byte fonts now tolerate repeated identical targets and a null placeholder paired with a space. Other conflicts remain errors. The horizontal Japanese H mapping uses the existing Adobe-Japan1 decoder and the repository’s pinned [Adobe CMap source](https://github.com/adobe-type-tools/cmap-resources/blob/f5cf3bca7fdfeaceb77aa82847e974f2306c20b4/Adobe-Japan1-7/CMap/H). An independent expansion compared all 8,836 valid byte pairs to the source, including 6,879 assigned entries.

## Reproduction

Use the [previous environment instructions](../pdf-351/README.md) with engine b001246f1. Supply a new output path. The second command reproduces the comparison from the stored evidence.

~~~sh
python -B tools/production_corpus/native_first.py WORK NEW.jsonl b001246f15eebd75d830b5e3d43a2ebbcafdd591 --all-pages
python -B tools/production_corpus/compare_all_pages.py docs/validation/pdf-31/final.jsonl --baseline docs/validation/pdf-47/final.jsonl
~~~

Native 640 px previews, three lanes, 30 seconds per file. Build and test activity overlapped the run. Timings are unsuitable for performance comparisons. Completing all draws does not establish reference fidelity, text accuracy or browser behavior.

## Acceptance

[Full run](final.jsonl) · [Comparison](comparison.json)

| Split | Previously incomplete | Recovered | Still incomplete |
| --- | ---: | ---: | ---: |
| Diagnostic | 21 | 6 | 15 |
| Holdout | 10 | 2 | 8 |
| Total | 31 | 8 | 23 |

1,977 of 2,000 files rendered completely. All 1,969 previously complete documents retained identical raster and text hashes. No file lost successful draws or text calls. Successful draws rose from 36,158 to 36,171 of 36,245. Successful text calls rose from 36,208 to 36,212. The number of U+FFFD characters rose from 300,327 to 300,332 across the larger coverage. All 605 local tests passed and all 396 frozen ABI exports were present.

The remaining 23 files account for 74 missing draws. Four engineering drawings contain 10,200 by 6,600 JPEGs beyond the current streamed source pixel limit. Other first errors include blending spaces, filters, decompression and raster work, and unsupported font mappings. The comparison retains counts by first failure.
