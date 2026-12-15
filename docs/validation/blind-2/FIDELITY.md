# Text, mathematical symbols and rendering

Yinuo Xu · 2026-12-15

The first, middle and last distinct pages of 1,600 diagnostic files yielded 4,393 pages. The 400 holdout documents were excluded. [Counts and exclusions](fidelity-summary.json) cover all scheduled pages. EXReader returned text on 4,150 and pixels on 4,147. Open failures affected 240 sampled pages, with three additional text failures and six raster failures. The two independent engines returned both on all 4,393 pages. Native output contained 3,335 replacement characters and five NULs.

Eight known strings passed, including combined marks, ligatures, multilingual text, repeated tokens and mathematical alphabets. All 51 glyphs passed UTF-8 range, selection and hit checks. On real pages a search and selection of the first eligible region reproduced its byte range and finite quad on 4,007 pages. No probe failed and 386 pages had no probe result. This checks internal consistency. It cannot establish whether the extracted word is correct or visibly aligned.

| Pair | Ordered text similarity | Symbol similarity | Matching raster grids | Mean SSIM | Mean RGB MAE |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native / PDFium | 98.7316% | 96.3702% | 4,045 | 0.93602 | 5.132 |
| Native / MuPDF | 99.3503% | 96.5372% | 4,108 | 0.96461 | 3.390 |
| PDFium / MuPDF | 98.9884% | 99.1797% | 4,328 | 0.92760 | 5.294 |

Text similarity subtracts summed Levenshtein edits divided by summed longer lengths from one after NFC and whitespace normalization. Both-empty pairs and pairs exceeding 32,768 characters are excluded (one over budget per native comparison). Symbols include Unicode math operators, Greek, super/subscripts and mathematical alphanumerics. Ordinary digits and formula structure can escape this measure. Where references match exactly, native matches 629 of 955 comparable nonempty text pages and 1,362 of 1,393 comparable symbol pages. Semantic equivalence and formula layout remain unverified outside inspected cases.

Raster measures use width 640, 8×8 luminance SSIM and absolute RGB channel error on a 0–255 scale. Each comparable page gets equal weight. Grid differences exclude 102, 39 and 65 pairs respectively without rescaling.

## Inspected examples

* In speech-0016, page 3, the displayed equation includes five summation signs retained by EXReader and omitted in both reference extractions. Reference consensus alone can miss a real symbol.
* In networks-0012, page 39, the visible preference ordering uses ≻. MuPDF returns twelve such signs. Native returns twelve U+FFFD and no such signs. This is a confirmed extraction defect.
* In rieti-0020, page 37, the Japanese heading is readable but the table yielded 969 replacement characters. The comparison text from MuPDF also contains control codes. Copying the reference output would leave unreadable data.
* In ssaZh-0007, page 13, all 26 excess normalized characters were spaces. In mndot-0133, page 1, the table and drawings occupy similar positions but the native lines and lettering are visibly heavier than in MuPDF. In fed8-0115, page 22, fine type looks different even where layout matches.

## Reproduction

Use the [census setup](PROTOCOL.md), the same Liberation Sans fallback and the DLL from a5bba1dfc (Windows 11, Intel Core Ultra 7 256V, GCC 16.2.0 Release -O3). The [census header](native-all.jsonl) identifies the host, runtime and hashes. The [audit header and records](fidelity.jsonl) pin the manifest, library and Python dependencies. Use Python 3.14 with pypdfium2 5.15.2, PyMuPDF 1.28.2, NumPy 2.5.2 and Pillow 12.3.0. Each engine runs in a separate process, restarted every 100 documents, with a shared 60-second deadline per document. Use a fresh directory OUT with copies of manifest.json and native-all.jsonl.

~~~sh
python -B tools/production_corpus/fidelity_controls.py WORK DLL
python -B tools/production_corpus/diagnostic_fidelity.py WORK DLL OUT/fidelity.jsonl
python -B tools/production_corpus/fidelity_report.py OUT
~~~

The summary checks the complete ordered list of sampled pages and the native library identity. No extracted passages, input files or page images are distributed.
