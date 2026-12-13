# Every page in the two public PDF cohorts

All three engines rendered **13,550 pages** and completed text extraction in **1,000 PDFs**. This includes 5,871 previously untested pages in 354 files from the second cohort. The [blind sample](../tables.md) retains its original results.

Each run checked the frozen source digests and independent page counts. Pages were rendered at 640 pixels wide. Some oversized images use 2,048-pixel previews. A successful text read can be empty or contain replacement characters. Pixel similarity uses PDF.js as a reference. The averages weight each fully paired file equally. These parallel runs have no timing trials.

The first all-page pass of the second cohort exposed progressive JPEG workspace pressure, oversized images with PNG predictors, an empty Type 3 glyph with inverted bounds, scaled text offsets, repeated accounting for partial Flate output and inactive edges, and dash endpoints rounded onto a vertex. The second pass keeps the original work and memory limits.

## First 500 after repairs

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

Outcome digest `01d947f8fea7217f5e83604f89fd9a86c427d4146e7a46efc8c103a38905deba`

## Second 500 after repairs

| Engine | Open | All targets rendered | Pages rendered | Text complete | White pages | Exits | Timeouts |
|:---|---:|---:|---:|---:|---:|---:|---:|
| Native | 500/500 | 500/500 | 6821/6821 | 500/500 | 2 | 0 | 0 |
| WASM | 500/500 | 500/500 | 6821/6821 | 500/500 | 2 | 0 | 0 |
| PDF.js | 500/500 | 500/500 | 6821/6821 | 500/500 | 2 | 0 | 0 |

Native and WASM match on 500/500 complete raster sets and 500/500 complete normalized text sets.

| Source | Pages | EXReader | PDF.js | Visual pairs | SSIM | RGB MAE | Exact text | Similarity % |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| All | 6821 | 6821 | 6821 | 500 | 0.9887 | 2.01 | 101/500 | 99.37 |
| ACL 1988–95 | 690 | 690 | 690 | 100 | 0.9686 | 5.46 | 0/100 | 97.97 |
| ACL 2023 | 1853 | 1853 | 1853 | 100 | 0.9948 | 1.13 | 0/100 | 99.76 |
| Bank of Japan | 256 | 256 | 256 | 100 | 0.9940 | 0.88 | 37/100 | 99.18 |
| US Supreme Court | 3649 | 3649 | 3649 | 100 | 0.9937 | 1.40 | 1/100 | 99.97 |
| IRS forms | 373 | 373 | 373 | 100 | 0.9926 | 1.20 | 63/100 | 99.98 |

Outcome digest `66f40179142002c6e1118d9dc1c786e8450449b80e5fe6de2f09f1e6d8f90513`

## Second 500 before all-page repairs

| Engine | Open | All targets rendered | Pages rendered | Text complete | White pages | Exits | Timeouts |
|:---|---:|---:|---:|---:|---:|---:|---:|
| Native | 500/500 | 495/500 | 6812/6821 | 499/500 | 2 | 0 | 0 |
| WASM | 500/500 | 495/500 | 6812/6821 | 499/500 | 2 | 0 | 0 |
| PDF.js | 500/500 | 500/500 | 6821/6821 | 500/500 | 2 | 0 | 0 |

Native and WASM match on 495/495 complete raster sets and 499/499 complete normalized text sets.

| Source | Pages | EXReader | PDF.js | Visual pairs | SSIM | RGB MAE | Exact text | Similarity % |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| All | 6821 | 6812 | 6821 | 495 | 0.9887 | 2.02 | 101/499 | 99.38 |
| ACL 1988–95 | 690 | 690 | 690 | 100 | 0.9686 | 5.46 | 0/100 | 97.97 |
| ACL 2023 | 1853 | 1847 | 1853 | 96 | 0.9949 | 1.13 | 0/99 | 99.80 |
| Bank of Japan | 256 | 253 | 256 | 99 | 0.9939 | 0.89 | 37/100 | 99.18 |
| US Supreme Court | 3649 | 3649 | 3649 | 100 | 0.9937 | 1.40 | 1/100 | 99.97 |
| IRS forms | 373 | 373 | 373 | 100 | 0.9926 | 1.20 | 63/100 | 99.98 |

| File | Engine | Diagnostic |
|:---|:---|:---|
| [acl-modern/2023.acl-long.12](https://aclanthology.org/2023.acl-long.12.pdf) | native | render p7 / Image decoding exceeds the working budget |
| [acl-modern/2023.acl-long.12](https://aclanthology.org/2023.acl-long.12.pdf) | native | render p9 / Image decoding exceeds the working budget |
| [acl-modern/2023.acl-long.12](https://aclanthology.org/2023.acl-long.12.pdf) | wasm | render p7 / Error: Image decoding exceeds the working budget |
| [acl-modern/2023.acl-long.12](https://aclanthology.org/2023.acl-long.12.pdf) | wasm | render p9 / Error: Image decoding exceeds the working budget |
| [acl-modern/2023.acl-long.405](https://aclanthology.org/2023.acl-long.405.pdf) | native | render p14 / Oversized PDF image needs plain FlateDecode |
| [acl-modern/2023.acl-long.405](https://aclanthology.org/2023.acl-long.405.pdf) | wasm | render p14 / Error: Oversized PDF image needs plain FlateDecode |
| [acl-modern/2023.acl-long.561](https://aclanthology.org/2023.acl-long.561.pdf) | native | render p8 / Invalid or unsupported PDF content operator 'd1' |
| [acl-modern/2023.acl-long.561](https://aclanthology.org/2023.acl-long.561.pdf) | wasm | render p8 / Error: Invalid or unsupported PDF content operator 'd1' |
| [acl-modern/2023.acl-long.860](https://aclanthology.org/2023.acl-long.860.pdf) | native | render p6 / Invalid or unsupported PDF content operator 'TD' |
| [acl-modern/2023.acl-long.860](https://aclanthology.org/2023.acl-long.860.pdf) | native | render p13 / PDF decompression work budget exceeded |
| [acl-modern/2023.acl-long.860](https://aclanthology.org/2023.acl-long.860.pdf) | native | text p6 / Invalid or unsupported PDF content operator 'TD' |
| [acl-modern/2023.acl-long.860](https://aclanthology.org/2023.acl-long.860.pdf) | wasm | render p6 / Error: Invalid or unsupported PDF content operator 'TD' |
| [acl-modern/2023.acl-long.860](https://aclanthology.org/2023.acl-long.860.pdf) | wasm | render p13 / Error: PDF decompression work budget exceeded |
| [acl-modern/2023.acl-long.860](https://aclanthology.org/2023.acl-long.860.pdf) | wasm | text p6 / Error: Invalid or unsupported PDF content operator 'TD' |
| [boj/k160921b](https://www.boj.or.jp/mopo/mpmdeci/mpr_2016/k160921b.pdf) | native | render p37 / Vector raster work budget exceeded |
| [boj/k160921b](https://www.boj.or.jp/mopo/mpmdeci/mpr_2016/k160921b.pdf) | native | render p40 / Dash length is below coordinate precision |
| [boj/k160921b](https://www.boj.or.jp/mopo/mpmdeci/mpr_2016/k160921b.pdf) | native | render p43 / Dash length is below coordinate precision |
| [boj/k160921b](https://www.boj.or.jp/mopo/mpmdeci/mpr_2016/k160921b.pdf) | wasm | render p37 / Error: Vector raster work budget exceeded |
| [boj/k160921b](https://www.boj.or.jp/mopo/mpmdeci/mpr_2016/k160921b.pdf) | wasm | render p40 / Error: Dash length is below coordinate precision |
| [boj/k160921b](https://www.boj.or.jp/mopo/mpmdeci/mpr_2016/k160921b.pdf) | wasm | render p43 / Error: Dash length is below coordinate precision |

Outcome digest `64bc0270397366d98d4e8ae07784c1bfb7750a5b9c6b5c5a1ce35b910cc3674c`
