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
