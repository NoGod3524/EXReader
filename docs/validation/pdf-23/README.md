# PDF compatibility follow-up for the 23 incomplete documents

Yinuo Xu · 2026-12-14

The [prior census](../pdf-31/final.jsonl) completed 1,977 of 2,000 documents. Development used the 15 diagnostic failures. The remaining eight holdout failures were reserved for the full run. This is a regression check on a previously measured corpus.

## Engineering scan preview

Four WSDOT drawings carry a 10,200 × 6,600 JPEG, above the 64 Mi source-pixel limit for streamed pixel decoding. DeepSeek Harness proposed a separate baseline 4:2:0 coefficient preview. Review combined entropy validation and DC extraction in a single pass. An 8 × 8 luma block contributes one texel and a 16 × 16 unit shares chroma. The resulting 1,275 × 825 RGB texture uses 3,155,625 sample bytes. No full-size component or RGBA planes are allocated. All six coefficient blocks per unit count toward decompression work, including edge padding. The original pixel path, source extraction and zoom tiles keep their limits.

This new path only handles top-level unmasked DeviceRGB previews with a single DCTDecode filter and the supported scan layout. It discards high-frequency detail and cannot establish full-resolution fidelity. The fixture covers partial edge blocks, missing EOI, trailing data, a dimension mismatch, incorrect restart order and premature termination. Two drawings also needed simple-font handling of an explicit space paired with a U+FFFF placeholder.

First-page check against PyMuPDF 1.28.2 at a width of 640 pixels. Both images were compared in RGB at 640 × 415. MAE is the mean absolute difference across all pixels and channels on a 0–255 scale. Mean darkness is 255 minus mean RGB intensity. These are descriptive checks. They cannot certify that every thin stroke survived.

| Drawing | RGB MAE | EXReader darkness | MuPDF darkness |
| --- | ---: | ---: | ---: |
| wsdot-0003 | 5.81 | 9.84 | 9.89 |
| wsdot-0042 | 8.65 | 16.40 | 16.39 |
| wsdot-0057 | 6.56 | 12.26 | 12.24 |
| wsdot-0058 | 4.99 | 10.85 | 10.86 |

## Other diagnostic cases

The indexed Flate box filter averages only visible colors and stores the fraction of visible samples as alpha. Tests cover partial and fully transparent boxes. The read-only object-stream parser accepts duplicate object numbers only when a type-2 cross-reference independently selects the slot in that same stream. Reconstruction and strict parsing still reject duplicates. Tests select each slot in turn and reject a missing index.

## Reproduction

Use the [environment instructions](../pdf-351/README.md) and engine commit 66914b4c5. Run the census with a fresh output path. The second command compares the checked-in results.

~~~sh
python -B tools/production_corpus/native_first.py WORK NEW.jsonl 66914b4c53a628807d0a9bed1c7df2075097448e --all-pages
python -B tools/production_corpus/compare_all_pages.py docs/validation/pdf-23/final.jsonl --baseline docs/validation/pdf-31/final.jsonl
~~~

Native 640 px previews, three lanes, 30 seconds per file. Compilation and tests overlapped part of the run. Timings are unsuitable for performance comparisons.

## Acceptance

[Full census](final.jsonl) · [Comparison with the prior run](comparison.json)

| Split | Previously incomplete | Recovered | Still incomplete |
| --- | ---: | ---: | ---: |
| Diagnostic | 15 | 6 | 9 |
| Holdout | 8 | 1 | 7 |
| Total | 23 | 7 | 16 |

1,984 of 2,000 files completed all draws. All 1,977 previously complete files retained their raster and text hashes. No file lost successful draw or text calls. Successful draws rose from 36,171 to 36,203 of 36,245. Successful text calls rose from 36,212 to 36,239. U+FFFD counts increased from 300,332 to 300,504 across the expanded coverage. This does not establish an improvement in text accuracy. All 605 local tests passed and all 396 frozen ABI exports were present.

The remaining 16 documents account for 42 missing draws. The comparison lists first errors including group blending spaces, decompression work, stream filters, font mappings and graphics limits.
