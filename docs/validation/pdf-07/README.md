# Seven-document regression investigation

Yinuo Xu · 2026-12-14

After the [previous census](../pdf-08/final.jsonl), the project owner authorized development on all seven residual failures. The original split labels remain for historical comparison. The 400 previously held-out documents are now regression data. The [first blind census](../blind/native-all.jsonl) remains unchanged. An independent estimate will require new documents.

## First checkpoint

The [targeted rerun](targeted.jsonl) used the same three-lane reader at 640 px with Release DLL SHA-256 538ed3f017be4d99a15aba5c7af316564869a0a6efcd9a7ff69eaea12d668dec. Six of seven completed every draw, and all seven completed extraction. All six focused native tests and the 396-export compatibility check passed.

| Document | What changed | Newly drawn pages |
| --- | --- | ---: |
| boj-0059 | Compile byte-identical single-line stroke programs after successful interpretation. Reapply the live transform, alpha and width. Charge each compiled dispatch and each raster operation. | 1 |
| wsdot-0013 | Recognize an exact duplicate endpoint when selecting compact rectangular clips. | 1 |
| pmlr-0103 | Allocate the predicted scanline total after a verified prefix and release transient buffers under cache pressure. | 1 |
| pmlr-0176 and pmlr-0222 | Accept the encoder-only Quality entry for JPEG 2000. Unknown parameters still fail. | 18 |
| pmlr-0219 | Reduce indexed colors with a separate soft mask. | 2 |
| pmlr-0189 | Page 23 still hits the decompression limit at this checkpoint. | 0 |

Reference checks used PyMuPDF on the 23 newly drawn pages. The columns below are document ID, page, width, height, RGB mean absolute error on a 0–255 scale and mean darkness for EXReader and the reference. The engineering drawing retains the table, diagrams and seal, with darker fine lines. Rendering completion does not imply pixel or text equivalence.

~~~text
wsdot-0013 2 640 415 21.71 38.62 18.27
boj-0059 33 640 854 3.24 25.58 23.12
pmlr-0103 29 640 829 5.0 13.84 14.13
pmlr-0176 1 640 829 3.8 15.12 15.07
pmlr-0176 6 640 829 5.1 15.41 15.14
pmlr-0176 8 640 829 3.86 25.2 25.13
pmlr-0176 9 640 829 4.7 17.29 16.94
pmlr-0176 15 640 829 3.39 42.92 43.62
pmlr-0176 16 640 829 4.39 50.03 50.55
pmlr-0176 17 640 829 4.48 50.36 50.82
pmlr-0176 18 640 829 4.59 90.61 91.39
pmlr-0219 4 640 829 4.08 16.02 15.59
pmlr-0219 14 640 829 2.93 9.93 9.55
pmlr-0222 1 640 829 4.83 18.41 18.28
pmlr-0222 4 640 829 6.1 22.12 22.02
pmlr-0222 5 640 829 5.23 21.56 21.89
pmlr-0222 7 640 829 5.86 16.91 14.89
pmlr-0222 14 640 829 4.01 14.98 14.73
pmlr-0222 17 640 829 3.67 56.21 56.63
pmlr-0222 19 640 829 7.31 76.97 76.5
pmlr-0222 20 640 829 6.4 72.45 73.71
pmlr-0222 21 640 829 5.47 73.75 73.43
pmlr-0222 23 640 829 5.02 44.91 45.71
~~~

## Final engine

The [final engine](https://github.com/NoGod3524/EXReader/commit/df36ffa58a7b055beede81f62b0e1a26c82a142e) completed 199 draws and 199 extraction calls for the seven documents in the targeted rerun. See the [final page comparisons](reference.txt) for all 24 formerly missing draws. The highest RGB mean absolute error is 21.65 for wsdot-0013 page 2. Table rules and fine strokes are darker than in the reference. The last recovered page, pmlr-0189 page 23, measures 1.59.

DeepSeek Harness independently identified 1,211 repeated five-vertex clip paths on the engineering drawing. Integration uses exact duplicate endpoints and axis-aligned sides only. During verification the initial compact clip implementation changed some previously successful renders. The final implementation stores the same four vertical samples and float rounding as the ordinary scan converter. The canvas test compares nested compact and dense clips byte for byte. The separate grayscale JPEG and raw scan proposal was left out because the failing image was indexed Flate with a soft mask.

For pmlr-0189 the two RGB streams have different hashes. Each expands to 135,126,024 bytes, plus two 45,042,008-byte gray masks. Reducing peak memory alone cannot address cumulative work. The new decoder sums constant runs into preview boxes without expanding each repeated byte. It retains a bounded history, validates back references, checks the exact decoded extent and computes Adler-32 over the entire logical output, including constant runs. It is restricted to highly compressed, large, predictor-free, non-indexed planes.

The 256 MiB work ceiling remains in force. The unit of work changes for the new representation. The decoder charges compressed input, output storage, code-table setup, individual materialized bytes, run metadata and box accumulations. It no longer charges a separate write for each virtual byte. Compiled line programs likewise charge one dispatch on reuse while retaining per-path rendering charges. These are changes to accounting semantics. The run does not demonstrate that every document fits the prior byte and operator counting formulas.

An isolated comparison against full zlib expansion and integer box averaging matched all four page streams and 100 generated cases. For the four streams the decoder charged 219,807,355 units in total. The checked-in tests cover RGB and gray planes, partial boxes, truncation, incorrect output size and checksum damage.

## Full regression result

[Full run](final.jsonl) · [Comparison](comparison.json) · [Prior baseline](../pdf-08/final.jsonl)

| Measure | Before | Final |
| --- | ---: | ---: |
| Complete documents | 1,993 | 2,000 |
| Successful page draws | 36,221 | 36,245 |
| Successful text calls | 36,244 | 36,245 |
| U+FFFD characters | 300,504 | 300,504 |

The first full run with analytic rectangle coverage changed 20 previously successful document pixel hashes. After preserving sampled clip edges and repeating the entire census, all 1,993 previously successful documents retained both pixel and text hashes. No file lost successful calls. The final Release build passed 605 local tests and retained all 396 frozen ABI exports. All 351 original incomplete files are now complete at this resolution. Text accuracy remains a separate issue. In particular, boj-0059 still returns 6,365 replacement characters.

Follow the [benchmark build instructions](../INDEPENDENT_ENGINE_BENCHMARK.md) at the final engine revision. Use the same manifest, three lanes, 640 px width and 30-second per-document limit. Supply a new output path.

~~~sh
python -B tools/production_corpus/native_first.py WORK WORK/full.jsonl df36ffa58a7b055beede81f62b0e1a26c82a142e --all-pages
python -B tools/production_corpus/compare_all_pages.py WORK/full.jsonl --baseline docs/validation/pdf-08/final.jsonl
~~~
