# Public PDF comparison tables

[Study notes](../../../docs/validation/PDFJS_FULL_AND_HOLDOUT.md) · [Full results](final-6729.json) · [Blind results](holdout/blind-500.json)

Each source contributes 100 files per cohort. EXReader and PDF.js columns in the source tables count rendered pages. A single EXReader value applies to both builds when they agree. Otherwise Native comes first. Visual metrics compare files with all rasters and matching dimensions. Exact text and similarity use complete, nonempty pairs. Each file has equal weight.

## First 500 PDFs, every page

| Engine | Open | All targets rendered | Pages rendered | Text complete | White pages | Exits | Timeouts |
|:---|---:|---:|---:|---:|---:|---:|---:|
| Native | 500/500 | 500/500 | 6729/6729 | 500/500 | 2 | 0 | 0 |
| WASM | 500/500 | 500/500 | 6729/6729 | 500/500 | 2 | 0 | 0 |
| PDF.js | 500/500 | 500/500 | 6729/6729 | 500/500 | 2 | 0 | 0 |

Native and WASM match on 500/500 complete raster sets and 500/500 complete normalized text sets.

| Source | Pages | EXReader | PDF.js | Visual pairs | SSIM | RGB MAE | Exact text | Similarity % |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| All | 6729 | 6729 | 6729 | 500 | 0.9889 | 1.98 | 101/500 | 99.35 |
| ACL 1988–95 | 714 | 714 | 714 | 100 | 0.9696 | 5.30 | 0/100 | 98.00 |
| ACL 2023 | 1755 | 1755 | 1755 | 100 | 0.9951 | 1.13 | 0/100 | 99.69 |
| Bank of Japan | 184 | 184 | 184 | 100 | 0.9947 | 0.77 | 31/100 | 99.11 |
| US Supreme Court | 3739 | 3739 | 3739 | 100 | 0.9937 | 1.38 | 1/100 | 99.97 |
| IRS forms | 337 | 337 | 337 | 100 | 0.9914 | 1.32 | 69/100 | 99.98 |

Outcome digest `31b3d67039ee88ce88acba1ea62894abe539b02f76204afff2f79c7a38ff1a7c`

## Next 500 PDFs, blind sample

| Engine | Open | All targets rendered | Pages rendered | Text complete | White pages | Exits | Timeouts |
|:---|---:|---:|---:|---:|---:|---:|---:|
| Native | 500/500 | 497/500 | 906/909 | 498/500 | 0 | 0 | 0 |
| WASM | 500/500 | 497/500 | 906/909 | 498/500 | 0 | 0 | 0 |
| PDF.js | 500/500 | 500/500 | 909/909 | 500/500 | 0 | 0 | 0 |

Native and WASM match on 497/497 complete raster sets and 498/498 complete normalized text sets.

| Source | Pages | EXReader | PDF.js | Visual pairs | SSIM | RGB MAE | Exact text | Similarity % |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| All | 909 | 906 | 909 | 497 | 0.9889 | 1.99 | 179/498 | 99.29 |
| ACL 1988–95 | 199 | 199 | 199 | 100 | 0.9687 | 5.48 | 0/100 | 97.45 |
| ACL 2023 | 200 | 197 | 200 | 97 | 0.9943 | 1.29 | 69/98 | 99.92 |
| Bank of Japan | 132 | 132 | 132 | 100 | 0.9939 | 0.89 | 38/100 | 99.16 |
| US Supreme Court | 200 | 200 | 200 | 100 | 0.9955 | 1.00 | 2/100 | 99.93 |
| IRS forms | 178 | 178 | 178 | 100 | 0.9925 | 1.24 | 70/100 | 99.98 |

| File | Engine | Diagnostic |
|:---|:---|:---|
| [acl-modern/2023.acl-long.567](https://aclanthology.org/2023.acl-long.567.pdf) | native | render p1 / PDF image exceeds display or source limits |
| [acl-modern/2023.acl-long.567](https://aclanthology.org/2023.acl-long.567.pdf) | wasm | render p1 / Error: PDF image exceeds display or source limits |
| [acl-modern/2023.acl-long.843](https://aclanthology.org/2023.acl-long.843.pdf) | native | render p1 / Invalid PDF ToUnicode UTF-16 target or range overflow |
| [acl-modern/2023.acl-long.843](https://aclanthology.org/2023.acl-long.843.pdf) | native | text p1 / Invalid PDF ToUnicode UTF-16 target or range overflow |
| [acl-modern/2023.acl-long.843](https://aclanthology.org/2023.acl-long.843.pdf) | wasm | render p1 / Error: Invalid PDF ToUnicode UTF-16 target or range overflow |
| [acl-modern/2023.acl-long.843](https://aclanthology.org/2023.acl-long.843.pdf) | wasm | text p1 / Error: Invalid PDF ToUnicode UTF-16 target or range overflow |
| [acl-modern/2023.acl-long.528](https://aclanthology.org/2023.acl-long.528.pdf) | native | render p1 / Invalid PDF Type3 FontBBox dimensions |
| [acl-modern/2023.acl-long.528](https://aclanthology.org/2023.acl-long.528.pdf) | native | text p1 / Invalid PDF Type3 FontBBox dimensions |
| [acl-modern/2023.acl-long.528](https://aclanthology.org/2023.acl-long.528.pdf) | wasm | render p1 / Error: Invalid PDF Type3 FontBBox dimensions |
| [acl-modern/2023.acl-long.528](https://aclanthology.org/2023.acl-long.528.pdf) | wasm | text p1 / Error: Invalid PDF Type3 FontBBox dimensions |

Outcome digest `7d902fe7010833fcc893e9cc529c126264a9fcf0add71b71ac99b46529aa4ad8`

## Gradient controls

[Before](perf-before.json) · [After](perf-after.json)

Median open plus render time in milliseconds. Each file contributes the median of five paired sums. Axial and radial rows are subsets of the vector group. PDF.js ran in both rounds.

| Control | Files | Native before | After | WASM before | After | PDF.js before | After |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All vectors | 28 | 20.04 | 13.22 | 18.04 | 15.01 | 2.55 | 3.52 |
| Axial and radial | 12 | 32.51 | 21.65 | 28.23 | 21.04 | 2.55 | 3.79 |
| Axial | 6 | 28.16 | 21.65 | 23.40 | 20.94 | 2.48 | 3.67 |
| Radial | 6 | 37.79 | 21.69 | 51.80 | 21.18 | 2.80 | 4.00 |
| CMYK tensor patch | 1 | 278.32 | 38.57 | 307.25 | 46.37 | 6.71 | 6.91 |
| Function shading | 1 | 80.46 | 11.50 | 88.89 | 18.08 | 4.29 | 7.14 |

## Gradient sampling after holdout repairs

[Before](gradient-before.json) · [After](gradient-after.json)

Median open plus render time in milliseconds. Each file contributes the median of five paired sums. Axial and radial rows are subsets of the vector group. PDF.js ran in both rounds.

| Control | Files | Native before | After | WASM before | After | PDF.js before | After |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All vectors | 28 | 11.54 | 7.84 | 16.49 | 9.36 | 3.21 | 3.44 |
| Axial and radial | 12 | 22.64 | 10.41 | 21.01 | 11.75 | 2.96 | 3.29 |
| Axial | 6 | 15.21 | 10.25 | 20.59 | 9.12 | 3.14 | 3.44 |
| Radial | 6 | 24.39 | 12.68 | 21.13 | 12.21 | 2.86 | 3.07 |
| CMYK tensor patch | 1 | 39.40 | 38.86 | 45.54 | 49.97 | 6.46 | 7.92 |
| Function shading | 1 | 15.58 | 15.87 | 17.96 | 17.66 | 6.52 | 4.84 |

## Reproduction

Run `python tools/hell_corpus/wild_scorecard.py --out build/wild/tables.md` from the repository root. The command reads the published JSON files offline.

- Native DLL SHA-256 `b73c77137049b48269d31f2d0dd552e9e16d91c3446c306c161ca94c0d2f0f06`
- WASM SHA-256 `719a497b3e0d11daff2c5755ba9f29a9ba901f3faddec2f0e67ffcc5212e25d4`
- PDF.js archive SHA-256 `459e1217df43ab22096ec9dcf85c4bd580fc958b40b4ed4e1a4ff5d561e8fec8`
- Holdout manifest SHA-256 `900176bd5060997c311d517e6bc89788a0f4248f79415f2753da467b047c57b1`
