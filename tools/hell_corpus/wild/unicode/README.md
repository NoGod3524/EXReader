# Unicode extraction on the 1,000 public PDFs

Native and WASM read all 13,550 pages. Each document records a SHA-256 of raw UTF-8, prefixing each page with its four-byte little-endian length. The two readers had to produce the same digest for every document before each file was written.

| Run | Files with U+FFFD | Affected pages | U+FFFD | U+0000 |
|:---|---:|---:|---:|---:|
| [Before, first](first-original.json) | 100 | 463 | 6,398 | 1,182 |
| [Before, second](second-original.json) | 99 | 410 | 5,965 | 928 |
| **Before, both** | 199 | 873 | 12,363 | 2,110 |
| [After, first](first-repaired.json) | 18 | 25 | 255 | 0 |
| [After, second](second-repaired.json) | 18 | 24 | 713 | 2 |
| **After, both** | 36 | 49 | 968 | 2 |
| [With reference fonts, first](first-fonts.json) | 17 | 23 | 241 | 0 |
| [With reference fonts, second](second-fonts.json) | 17 | 21 | 286 | 2 |
| **With reference fonts, both** | 34 | 44 | 527 | 2 |
| [With reference fonts and glyph variants, first](first-variants.json) | 12 | 17 | 157 | 0 |
| [With reference fonts and glyph variants, second](second-variants.json) | 15 | 17 | 85 | 2 |
| **With reference fonts and glyph variants, both** | 27 | 34 | 242 | 2 |

The first two runs use the same Liberation Sans fallback. The third run also supplies SimHei, Calibri Light, Cambria Math (face 1 of its collection) and Calibri. The JSON files record hashes and face indices. Reference font files are supplied locally and are not distributed.

The reader uses explicit glyph names when a simple font has a gap in ToUnicode. It recognizes selected TeX operator and Dingbats names and checks for Type 3 writers that encoded glyph indices in place of Unicode. A matching host font can supply a missing character when its name, design units and outline agree exactly and the mapping is unique. Ambiguous mappings remain unresolved. Lower counts alone cannot establish the intended reading order or the correctness of every valid Unicode character.

The final run uses exactly the same five supplied faces. It follows one validated [OpenType script-style lookup](https://learn.microsoft.com/en-us/typography/opentype/spec/features_pt#tag-ssty) from a math alternate back to its encoded base. If multiple characters share a shape, it also compares complete simple TrueType [glyph records](https://learn.microsoft.com/en-us/typography/opentype/spec/glyf) through the [location table](https://learn.microsoft.com/en-us/typography/opentype/spec/loca). The subset must preserve the hint instructions and identify just one Unicode value. Short and long offsets, changed instructions and indistinguishable candidates are exercised in the [synthetic tests](../../../../tests/test_pdf_content_reads.py).

Of the 285 additional recoveries, 150 came from the script lookup and 135 from record comparison. Only previously unresolved positions changed in the paired check over 13 affected pages in ten documents. The ordinary fallback produced the same raw digests as before. The 84 unresolved entries in ACL 2023 paper 36 use the [ArabTeX xnsh14 font](https://ftp.up.pt/pub/CTAN/language/arabic/arabtex/doc/pdf/arabdoc.pdf#page=18), which assembles Arabic letters from fragments.

## Remaining characters

A separate diagnostic build counted the 244 UTF-8 regions below in [collect_text](../../../../src/pdf_document.c) after reference-font lookup. It grouped U+FFFD and NUL by font kind and base name without the six-letter subset tag. The 242 U+FFFD regions lack an explicit Unicode mapping. Both NULs come from an explicit ToUnicode entry for CID 166 in the source PDF.

| Font or program | U+FFFD | U+0000 |
|:---|---:|---:|
| ArabTeX xnsh14 | 84 | 0 |
| Mangal | 52 | 0 |
| Unnamed Type 3 fonts (a49, a82, a69, a175) | 35 | 0 |
| FontAwesome5Free-Solid | 33 | 0 |
| LINE10 | 21 | 0 |
| Cambria Math | 12 | 0 |
| SimSun and its Chinese name with GBK-EUC-H | 4 | 0 |
| Calibri | 1 | 0 |
| Roboto Regular | 0 | 2 |
| **Total** | **242** | **2** |

The remaining rows use one-based page numbers. Each entry in `problems` lists the page, replacement count and NUL count.

| Remaining document with reference fonts | U+FFFD | U+0000 |
|:---|---:|---:|
| acl-modern/2023.acl-long.117 | 3 | 0 |
| acl-modern/2023.acl-long.149 | 6 | 0 |
| acl-modern/2023.acl-long.166 | 33 | 0 |
| acl-modern/2023.acl-long.199 | 52 | 0 |
| acl-modern/2023.acl-long.211 | 2 | 0 |
| acl-modern/2023.acl-long.30 | 3 | 0 |
| acl-modern/2023.acl-long.312 | 0 | 2 |
| acl-modern/2023.acl-long.339 | 1 | 0 |
| acl-modern/2023.acl-long.36 | 84 | 0 |
| acl-modern/2023.acl-long.395 | 2 | 0 |
| acl-modern/2023.acl-long.405 | 2 | 0 |
| acl-modern/2023.acl-long.436 | 1 | 0 |
| acl-modern/2023.acl-long.437 | 2 | 0 |
| acl-modern/2023.acl-long.448 | 5 | 0 |
| acl-modern/2023.acl-long.510 | 1 | 0 |
| acl-modern/2023.acl-long.607 | 2 | 0 |
| acl-modern/2023.acl-long.609 | 1 | 0 |
| acl-modern/2023.acl-long.678 | 2 | 0 |
| acl-modern/2023.acl-long.682 | 2 | 0 |
| acl-modern/2023.acl-long.707 | 8 | 0 |
| acl-modern/2023.acl-long.724 | 3 | 0 |
| acl-modern/2023.acl-long.785 | 1 | 0 |
| acl-modern/2023.acl-long.80 | 1 | 0 |
| acl-modern/2023.acl-long.800 | 3 | 0 |
| acl-modern/2023.acl-long.803 | 2 | 0 |
| acl-modern/2023.acl-long.805 | 2 | 0 |
| acl-modern/2023.acl-long.810 | 15 | 0 |
| acl-modern/2023.acl-long.904 | 3 | 0 |
