# PDF compatibility follow-up

Yinuo Xu · 2026-12-14

The [original census](../blind/native-all.jsonl) recorded 351 incomplete PDFs. The development runs include only the 286 diagnostic failures. The 65 incomplete holdout documents were reserved for the final census. A complete render does not establish visual or text fidelity.

Follow the [build and download instructions](../INDEPENDENT_ENGINE_BENCHMARK.md) at each engine SHA. Windows x64 Core Ultra 7 256V, GCC 16.2.0, CMake 4.4.2, Ninja Release and cmake/deps.cmake pins. Place libexreader.dll and CMakeCache.txt under WORK/native and run `python -B tools/production_corpus/native_first.py WORK NEW.jsonl ENGINE_SHA --all-pages --diagnostic-failures`. Three lanes, 30 seconds per document, 640 px, one Liberation Sans fallback. The first record includes binary, manifest, script and font hashes. Subsequent rows retain stage failures.

## CIDSystemInfo

[Run 1](run-1.jsonl), ee268806f. Recognize internal def only for Registry, Ordering and Supplement entries in top-level ToUnicode CIDSystemInfo. Keep ordinary PDF dictionaries and nested values strict. PDF object, font and CMap tests passed, 396 frozen exports present. 78 documents rendered completely. Draws increased from 2,829 to 3,567 and text calls from 2,974 to 3,726. No document lost a successful page count. Twenty documents now expose a further UTF-16 or range error.

## Fixed-width engineering text

[Run 2](run-2.jsonl), 8677a070c. DeepSeek Harness suggested normalizing the split at 256. Review of the diagnostic files showed one-byte WinAnsi sources and two-byte Identity sources including 0003. Keep only uniform mappings confirmed by a simple or Identity font and the exact numeric partition. Variable-width and standalone parsing stay strict. An Identity font may select a glyph outside a partial Unicode map. Unused aligned identity surrogate blocks now defer UTF-16 validation until lookup, which still rejects invalid scalars.

Object, font and CMap CTests passed and 396 frozen exports were present. Another 101 documents completed, including 63 FDOT drawings. Totals reached 179 of 286 files, 3,970 successful draws and 4,136 successful text calls. The previously recovered 78 documents retained their raster digests. No lower per-file draw or text count.

## Large images, scans and gradients

| Diagnostic run | Engine | Newly complete | Complete out of 286 | Pages drawn | Text calls |
| --- | --- | ---: | ---: | ---: | ---: |
| [3](run-3.jsonl) | 3426b3583 | 20 | 199 | 3,998 | 4,136 |
| [4](run-4.jsonl) | 6f08c395e | 30 | 229 | 4,054 | 4,193 |
| [5](run-5.jsonl) | 5c792d534 | 15 | 244 | 4,110 | 4,193 |

Each step retained all previously completed diagnostic renders and their pixel hashes. No document lost successful draws or text calls in these three comparisons.

DeepSeek Harness contributed the JPEG reduction approach. The decoder still needs JPEG component planes. It accumulates RGB rows into box averages without allocating a full RGBA frame. Tests compare every output channel against a full decode, including partial edge blocks, on baseline, progressive and wrapped JPEGs. Indexed Flate reduction looks up colors before averaging. The red and blue test palette would incorrectly yield green if averaged as indices.

Aligned one-bit scans can use bounded preview dimensions with 64-bit final scaling. Read-only CFF recovery accepts one observed duplicate marker fragment after ASCIIHex EOD. Stencil and palette streams can carry a single final LF. Stitched gradients support up to 256 segments under the existing depth, aggregate node and payload limits. Larger tables incur additional evaluation work.

The final engine also handles stencil coverage and two-color scan palettes, interior gradient stops at the same location, and a final LF after sampled functions. Source-level checks cover inverted stencils, palette endpoints, exact gradient boundaries, invalid tails and the segment limit. Two interrupted diagnostic attempts during a desktop update were excluded. The final census includes the complete diagnostic set.

## Final all-page census

[Raw results](final.jsonl) and [comparison](comparison.json) for f02b0c675. All 605 local CTests passed and the ABI check found all 396 required exports. The full corpus ran alongside local tests for part of the run. Timings are unsuitable for speed comparisons.

| Split | Original failures | Recovered | Remaining | Complete now |
| --- | ---: | ---: | ---: | ---: |
| Diagnostic | 286 | 252 | 34 | 1,566 / 1,600 |
| Holdout | 65 | 52 | 13 | 387 / 400 |
| Combined | 351 | 304 | 47 | 1,953 / 2,000 |

All 1,649 previously complete documents retained identical raster and text hashes. No file lost successful draw or text calls. Successful draws rose from 34,477 to 36,098 of 36,245 pages. Text calls rose from 34,672 to 36,195. Total U+FFFD counts rose from 282,832 to 300,327 across different coverage. Text accuracy remains unresolved. The check does not assess reference fidelity on newly completed pages, tile zoom, or WASM.

The 47 remaining documents missed 147 draws. First reported blockers include nine unsupported oversized sample formats, five stream cache limits, four image dimension limits and four image dictionary or sample errors. The comparison includes all first-error counts. Preserve holdout separation when developing the next fixes.

Run the same command without --diagnostic-failures for a full census. Reproduce the summary with the following command from the repository root.

~~~sh
python -B tools/production_corpus/compare_all_pages.py docs/validation/pdf-351/final.jsonl
~~~
