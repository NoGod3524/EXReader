# PDF compatibility follow-up for the eight incomplete documents

Yinuo Xu · 2026-12-14

[Previous census](../pdf-11/final.jsonl) · [Full run](final.jsonl) · [Comparison](comparison.json)

The previous run left two diagnostic and six holdout files incomplete. Only the two diagnostic files were used for investigation. The holdout was evaluated as part of the full census. This is a regression measurement on a previously measured corpus.

## Changes

- The reader accepts a single filter paired with a single parameter dictionary even if only one side uses an array. An explicit null parameter acts like an omitted parameter. Multi-filter arity and writer checks remain in place. Review narrowed the DeepSeek Harness proposal to avoid changing how unrelated streams without filters are handled. Tests exercise mismatched arrays, invalid entries and empty Form XObjects.
- Preview rendering can reduce eligible 1-bit Flate scans in packed form, including a singleton filter array. The image test checks a 5,104 × 3,360 gray scan reduced to 10 × 10.
- Ten more predefined Japanese CMaps use [Adobe Japan1 data](https://github.com/adobe-type-tools/cmap-resources/tree/f5cf3bca7fdfeaceb77aa82847e974f2306c20b4/Adobe-Japan1-7/CMap). Tests check mapping hashes for V, EUC-H/V, 90msp-RKSJ-H/V, 90pv-RKSJ-H, Add-RKSJ-H/V and Ext-RKSJ-H/V.

## Diagnostic limits

- On page 33 of boj-0059 the content stream contains over 1.6 million operators, including 131,844 strokes. Both drawing and extraction reach the 1,048,576 operation limit. Repeated line shapes occur under different transformations. Dropping repeated marks would change the page.
- On page 23 of pmlr-0189 two distinct 9,559 × 4,712 RGB images each expand to 135,126,024 bytes. Their combined output exceeds the 268,435,456-byte decompression budget by 1,816,592 bytes before soft masks. Independent inflation confirmed different RGB hashes. Sharing the identical masks alone cannot bring this page under the limit.

## Reproduction

Use the [benchmark build instructions](../INDEPENDENT_ENGINE_BENCHMARK.md) at engine revision 4b840a26e61c9e2c1e7371617e44efb6cdde42c1. Run the following with a fresh output path. The JSONL header records the environment and input hashes.

~~~sh
python -B tools/production_corpus/native_first.py WORK WORK/final08.jsonl 4b840a26e61c9e2c1e7371617e44efb6cdde42c1 --all-pages
python -B tools/production_corpus/compare_all_pages.py WORK/final08.jsonl --baseline docs/validation/pdf-11/final.jsonl
~~~

## Acceptance

All 605 local tests passed. All 396 frozen ABI exports were present. The 640 px full-page run used three lanes and the existing 30-second timeout per document.

| Split | Previously incomplete | Recovered | Still incomplete |
| --- | ---: | ---: | ---: |
| Diagnostic | 2 | 0 | 2 |
| Holdout | 6 | 1 | 5 |
| Total | 8 | 1 | 7 |

1,993 of 2,000 files completed every draw. Draws increased from 36,218 to 36,221 of 36,245 pages. Successful extraction calls increased from 36,241 to 36,244. No file lost successful calls. All 1,992 previously complete documents retained identical pixel and text hashes. The count of U+FFFD remained 300,504. These measurements establish completion and regression status only. The newly recovered pages have no independent visual or text fidelity check.

The unknown composite CMap error disappeared from the first draw errors. The seven remaining files account for 24 missing draws. First errors comprise two stream filter or parameter cases and one each for vector raster work, content operations, stream cache, oversized image sample format and decompression work. Holdout files remain reserved for evaluation.
