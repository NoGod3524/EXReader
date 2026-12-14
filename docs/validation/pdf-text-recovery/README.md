# PDF text recovery

Yinuo Xu · 2026-12-14

The [previous run](../pdf-07/final.jsonl) counted 300,504 occurrences of U+FFFD across 313 documents. This is a known regression set. Replacement counts measure missing mappings, not spelling or semantic accuracy.

## Japanese Identity fonts

Some producers preserve glyph IDs but omit ToUnicode and label the ordering Adobe Identity. A name alone does not establish which glyph order is embedded. Text collection checks the family and program type, then verifies two independent outline fingerprints at their original indices. Explicit ToUnicode, remapped CIDToGID, vertical fonts and unrelated registries are excluded. IPAex uses the existing Japan1 collection after verification. Two MS Gothic and Mincho orderings use separate sparse tables. The same hiragana の occurs at ID 2025 in one and 2146 in the other.

Regenerate the numeric tables with PyMuPDF 1.28.2 and the public documents using the command below. The offline inspector reads explicit mappings from other subsets. Conflicting pairs are omitted. No source PDFs, font programs or outlines are included. Coverage is partial, and inferred mappings may be incorrect if the rest of an ordering differs despite matching anchors.

~~~sh
python -B tools/production_corpus/identity_concordance.py WORK/corpus src/pdf_identity_data.h
~~~

The five native tests for CJK, CMaps, font loading, text and content reads passed. In a separate local check, eight MS Mincho subsets with explicit mappings were repackaged as test inputs without ToUnicode. All 7,199 non-space entries in the check matched their original values. These fonts contributed to table generation. Negative controls retained U+FFFD with an unrelated registry or family, and a supplied mapping took precedence.

Re-extracting all 313 affected documents left 102,912 replacements. Only the five files below changed. Existing non-space text runs were present in the same order. Whitespace can change when a missing glyph resolves to a space.

| File | Before | After |
| --- | ---: | ---: |
| boj-0151 | 56,177 | 939 |
| boj-0034 | 52,328 | 2,175 |
| boj-0024 | 46,402 | 681 |
| boj-0114 | 26,728 | 1,252 |
| boj-0139 | 21,826 | 822 |

## Simple and bitmap fonts

The second targeted run recorded 31,750 replacements across the same 313 files. Of those, 74 no longer contained replacements. Compared with the original text, 116 files changed, none increased in replacement count, and every previously readable non-whitespace run remained present in order on its page.

- Incomplete Type 1 ToUnicode tables may be supplemented by the embedded custom encoding and recognized glyph names. The supplemental scalar is used only in text collection.
- DeepSeek Harness proposed comparing Microsoft Symbol and Apple Roman charmaps. Integration further restricts this to known Latin-capable families, printable ASCII, matching glyph indices across the entire symbol map and no declared Unicode or PDF encoding. Negative tests cover conflicting, incomplete, out-of-range and unrelated inputs.
- The math changes include integral and parenthesis variants. For anonymous Type 3 stencils we inspected individual glyphs and checked generated name sequences, metrics, matrices and mask headers. Only recognized subsets and supported codes are inferred. This remains heuristic, particularly where a bitmap contains no Unicode evidence.
- The separate proposed changes to suppress glyph runs based on ActualText and interpret new CMap stream formats were not part of this checkpoint. No replacement was removed solely because the source did not identify a character.

All five focused tests passed again. The final corpus run below is the measurement of record.

## Office math and additional text checks

DeepSeek Harness independently reviewed the distinction between the Cambria and Cambria Math names and the Microsoft Symbol charmap. The offline generator accepts only original glyph indices whose simple outlines match a local reference. The runtime compares the index, advance and a 64-bit fingerprint of relative points, tags and contour boundaries. The fingerprint is a heuristic, not proof of identity. The generator excludes competing labels for identical outlines and advances. It uses only direct Unicode mappings, script-size alternates and complete MATH variants. Assembly fragments without verified character mappings remain unresolved. SymbolMT uses the verified symbol byte and the existing Adobe encoding table.

For Cambria converted to Type 1C, the reader instead requires the original numeric glyph name in the PDF and embedded CFF, matching family and design grid, and consistent advances. The additional Japanese profiles cover proportional and UI forms with independently checked identifiers. The TeX update recognizes named delimiters, circled subtraction and brace components. A check on two files found 12 newly introduced private-use bracket pieces during development. Their final representations use the Unicode technical bracket components.

The supplementary tables are offline artifacts. They do not change the fonts supplied to the runtime. Regeneration used PyMuPDF 1.28.2, fontTools 4.63.0, Cambria Math 6.99 and SymbolMT 5.01. The reference fonts are not included. Other versions may yield different coverage.

~~~sh
python -B tools/production_corpus/math_concordance.py WORK/corpus FONT_DIRECTORY src/pdf_math_data.h
~~~

| Reference input | SHA-256 |
| --- | --- |
| cambria.ttc | 84e70ccc1664482f4a960442c7a166c91a1b2cf98ff88c33cb73f79403f66d7b |
| symbol.ttf | bbf1192965e5266fbf23370416337d2861fc1e8bd349def93f2994ba67382fc3 |

## Reproduction

Use the [benchmark setup](../INDEPENDENT_ENGINE_BENCHMARK.md), the original manifest and a fresh output filename. Run the capture command with each engine in turn using the same baseline report to select the original 313 files. The captures contain document text and should remain outside the repository. The comparison checks page hashes against both census logs before reporting results.

~~~sh
python -B tools/production_corpus/text_recovery.py capture BASE_WORK docs/validation/pdf-07/final.jsonl BASE_WORK/old-text.jsonl
python -B tools/production_corpus/native_first.py WORK WORK/final-text.jsonl cb3f0e5174723dcf056c56cb6c77aac51055eda1 --all-pages
python -B tools/production_corpus/text_recovery.py capture WORK docs/validation/pdf-07/final.jsonl WORK/new-text.jsonl
python -B tools/production_corpus/text_recovery.py compare docs/validation/pdf-07/final.jsonl WORK/final-text.jsonl BASE_WORK/old-text.jsonl WORK/new-text.jsonl
python -B tools/production_corpus/compare_all_pages.py WORK/final-text.jsonl --baseline docs/validation/pdf-07/final.jsonl
~~~

## Final regression results

[Whole-document run](final.jsonl) · [Comparison](comparison.json) · [Text audit and remaining files](text-audit.json) · [Serial recheck](serial.jsonl) · [Page diagnostics](pages.jsonl)

| Measure | Before | After |
| --- | ---: | ---: |
| U+FFFD in the original 313 affected documents | 300,504 | 8,491 |
| Documents with replacements | 313 | 209 |
| Documents within the 30-second deadline | 2,000 | 1,997 |

The 313 affected documents contain 6,639 pages. All completed. Of these, 104 cleared all replacements and 164 changed text hashes. There were no increases in replacement count. Every original contiguous run of non-whitespace, non-replacement characters was found in order on its page, with no increase in any private-use character count on any page. These checks cannot establish whether every inferred symbol is correct. The largest unresolved file is pmlr-0205, with 1,566 replacements. Its anonymous Type 3 glyphs include explicit replacement mappings. Other outstanding cases include missing Unicode evidence and ambiguous math fragments.

All 605 local tests and the 396-export ABI check passed. An initial run alongside the build and tests was stopped after a timeout on plaw-0002. A new three-lane census after those jobs completed covered all 2,000 inputs. It completed 33,228 draws and text calls within the deadline, including all 243 pages of plaw-0002. The other 3,017 pages belonged to plaw-0058, plaw-0081 and plaw-0103. These three files also timed out in a single-lane recheck. They had met the deadline in the previous release run. Timing parity remains unresolved.

The comparison JSON counts only returned records. Its remaining field refers to the original failure cohort, which was empty. The lost array and first_draw_error fields record the three timeouts. The separate page diagnostic opens the original document for each 128-page chunk and combines the page hashes in reading order. It does not replace the timed results.

~~~sh
python -B tools/production_corpus/text_recovery.py recheck WORK WORK/final-text.jsonl WORK/serial.jsonl
python -B tools/production_corpus/page_diagnostics.py WORK WORK/final-text.jsonl docs/validation/pdf-07/final.jsonl WORK/pages.jsonl
~~~

All 3,017 diagnostic pages completed, with zero replacements. Their combined pixel and text hashes matched the previous run for each document. The other 1,997 documents also retained identical pixel hashes. Across the timed and diagnostic checks, the observed reduction was 292,013 replacement characters (97.17%). The three deadline failures remain open.
