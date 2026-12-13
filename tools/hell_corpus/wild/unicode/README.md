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

The first two runs use the same Liberation Sans fallback. The third run also supplies SimHei, Calibri Light, Cambria Math (face 1 of its collection) and Calibri. The JSON files record hashes and face indices. Reference font files are supplied locally and are not distributed.

The reader uses explicit glyph names when a simple font has a gap in ToUnicode. It recognizes selected TeX operator and Dingbats names and checks for Type 3 writers that encoded glyph indices in place of Unicode. A matching host font can supply a missing character when its name, design units and a single outline agree exactly. Ambiguous shapes and missing mappings remain unresolved. Lower counts alone cannot establish the intended reading order or the correctness of every valid Unicode character.

The remaining rows use one-based page numbers. Each entry in `problems` lists the page, replacement count and NUL count.

| Remaining document with reference fonts | U+FFFD | U+0000 |
|:---|---:|---:|
| acl-modern/2023.acl-long.117 | 3 | 0 |
| acl-modern/2023.acl-long.149 | 6 | 0 |
| acl-modern/2023.acl-long.166 | 33 | 0 |
| acl-modern/2023.acl-long.197 | 26 | 0 |
| acl-modern/2023.acl-long.199 | 52 | 0 |
| acl-modern/2023.acl-long.211 | 2 | 0 |
| acl-modern/2023.acl-long.216 | 135 | 0 |
| acl-modern/2023.acl-long.234 | 2 | 0 |
| acl-modern/2023.acl-long.30 | 3 | 0 |
| acl-modern/2023.acl-long.312 | 0 | 2 |
| acl-modern/2023.acl-long.339 | 1 | 0 |
| acl-modern/2023.acl-long.36 | 84 | 0 |
| acl-modern/2023.acl-long.395 | 2 | 0 |
| acl-modern/2023.acl-long.405 | 2 | 0 |
| acl-modern/2023.acl-long.436 | 1 | 0 |
| acl-modern/2023.acl-long.437 | 2 | 0 |
| acl-modern/2023.acl-long.448 | 5 | 0 |
| acl-modern/2023.acl-long.451 | 39 | 0 |
| acl-modern/2023.acl-long.510 | 28 | 0 |
| acl-modern/2023.acl-long.607 | 2 | 0 |
| acl-modern/2023.acl-long.609 | 1 | 0 |
| acl-modern/2023.acl-long.678 | 2 | 0 |
| acl-modern/2023.acl-long.682 | 2 | 0 |
| acl-modern/2023.acl-long.705 | 3 | 0 |
| acl-modern/2023.acl-long.707 | 20 | 0 |
| acl-modern/2023.acl-long.724 | 3 | 0 |
| acl-modern/2023.acl-long.765 | 25 | 0 |
| acl-modern/2023.acl-long.785 | 1 | 0 |
| acl-modern/2023.acl-long.80 | 1 | 0 |
| acl-modern/2023.acl-long.800 | 3 | 0 |
| acl-modern/2023.acl-long.803 | 2 | 0 |
| acl-modern/2023.acl-long.805 | 2 | 0 |
| acl-modern/2023.acl-long.810 | 15 | 0 |
| acl-modern/2023.acl-long.904 | 15 | 0 |
| acl-modern/2023.acl-long.94 | 4 | 0 |
