# EXReader and PDF.js 6.5.438 on 500 public PDFs

[Latest compatibility results and all-page checks](../../tools/hell_corpus/wild/README.md#final-compatibility-recheck)

## Initial blind run

**906 pages sampled from 6,729 counted pages.** Native completed 376 files, WASM 376 and PDF.js 500. Completion means every sampled page produced a bitmap and the page count agreed with the independent count where available. 376 documents qualified for three-way timings.

[Sampling and replay](../../tools/hell_corpus/wild/README.md) · [Frozen URLs and page indices](../../tools/hell_corpus/wild/manifest.json) · [Per-file evidence](../../tools/hell_corpus/wild/results.json) · [Error groups and affected IDs](../../tools/hell_corpus/wild/summary.json)

**The early ACL papers account for 100 of 124 incomplete Native renders.** Across the other four sources Native completed 376/400 (94.0%). This concentration affects which files contribute to the speed and fidelity tables.

## Coverage

| Source | PDFs | Sampled pages | Native | WASM | PDF.js | PDF.js only¹ | Native only¹ |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All | 500 | 906 | 376 | 376 | 500 | 124 | 0 |
| ACL 1988–95 | 100 | 200 | 0 | 0 | 100 | 100 | 0 |
| ACL 2023 | 100 | 200 | 80 | 80 | 100 | 20 | 0 |
| Bank of Japan | 100 | 135 | 100 | 100 | 100 | 0 | 0 |
| US Supreme Court | 100 | 200 | 99 | 99 | 100 | 1 | 0 |
| IRS forms | 100 | 171 | 97 | 97 | 100 | 3 | 0 |

¹ Pairwise completion against Native. A successful call can still omit content. These five equally weighted groups share document templates within each source. The combined rate describes this sample.

| Engine | Opened | Pages captured | Text complete | Process exits² | Timeouts | Warnings³ | White pages | Complete without timing |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 500/500 (100.0%) | 681/906 (75.2%) | 398 | 0 | 0 | 0 | 0 | 0 |
| WASM | 500/500 (100.0%) | 681/906 (75.2%) | 398 | 0 | 0 | 0 | 0 | 0 |
| PDF.js | 500/500 (100.0%) | 906/906 (100.0%) | 500 | 0 | 0 | 10 | 0 | 0 |

² Abnormal worker exits are separate from handled errors and timeouts. ³ Files with recorded warnings. Only the PDF.js adapter collects console warnings.

Native and WASM agreed on 376/376 (100.0%) complete raster sets and 398/398 (100.0%) normalized text sets.

## Errors by document

A document can appear in multiple rows. Repeated errors across pages, rendering and text count once. Use the example ID with `--only`. The summary lists every affected ID. [Small paired examples](../../tools/hell_corpus/wild/README.md#diagnostic-pairs) isolate three differences outside the scored sample.

| Diagnostic | Native | WASM | PDF.js | Example |
|:---|---:|---:|---:|---:|
| PDF nonstandard simple font requires Widths | 100 | 100 | 0 | [`acl-archive/P93-1023`](https://aclanthology.org/P93-1023.pdf) |
| Invalid or unsupported PDF content operator 'RGBT' | 83 | 83 | 0 | [`acl-archive/P93-1023`](https://aclanthology.org/P93-1023.pdf) |
| Only isolated PDF groups may specify a different blending space | 11 | 11 | 0 | [`acl-modern/2023.acl-long.592`](https://aclanthology.org/2023.acl-long.592.pdf) |
| Invalid or singular canvas stroke matrix | 6 | 6 | 0 | [`acl-modern/2023.acl-long.494`](https://aclanthology.org/2023.acl-long.494.pdf) |
| PDF image exceeds 16 million pixels | 4 | 4 | 0 | [`irs/f13614ch`](https://www.irs.gov/pub/irs-pdf/f13614ch.pdf) |
| Missing, overlapping or ambiguous PDF ToUnicode codespaces/mappings | 2 | 2 | 0 | [`acl-modern/2023.acl-long.192`](https://aclanthology.org/2023.acl-long.192.pdf) |
| Dash length is below coordinate precision | 1 | 1 | 0 | [`acl-modern/2023.acl-long.904`](https://aclanthology.org/2023.acl-long.904.pdf) |
| Invalid PDF image dictionary, samples or Decode array | 1 | 1 | 0 | [`court/594us1r53_0pm1`](https://www.supremecourt.gov/opinions/20pdf/594us1r53_0pm1.pdf) |

## Visual and text agreement

PDF.js supplies the comparison output. Visual scores require complete, equally sized rasters. Text scoring is independent and excludes pairs with empty text on both sides. Cells with two values show Native / WASM.

| Source | Visual pairs | Size gaps | Mean SSIM | RGB MAE | Nonempty pairs | Exact text | Mean similarity |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All | 376 | 0 | 0.9940 | 1.09 | 398 | 167 | 99.5% |
| ACL 1988–95 | 0 | 0 | — | — | 0 | 0 | — |
| ACL 2023 | 80 | 0 | 0.9947 | 1.27 | 98 | 61 | 99.9% |
| Bank of Japan | 100 | 0 | 0.9946 | 0.77 | 100 | 31 | 99.1% |
| US Supreme Court | 99 | 0 | 0.9955 | 1.01 | 100 | 3 | 99.1% |
| IRS forms | 97 | 0 | 0.9912 | 1.34 | 100 | 72 | 100.0% |

## Speed and memory

Milliseconds per file for open plus the sampled pages. Each row uses the same files for all three engines. Failed, differently sized and unstable renders have no speed vote.

| Source | Timed | Native ms | WASM ms | PDF.js ms | Native MiB | WASM MiB | PDF.js MiB |
|:---|---:|---:|---:|---:|---:|---:|---:|
| All | 376 | 35.72 | 40.51 | 67.07 | 33.36 | 78.77 | 112.40 |
| ACL 1988–95 | 0 | — | — | — | — | — | — |
| ACL 2023 | 80 | 77.41 | 85.01 | 110.53 | 35.52 | 78.82 | 115.27 |
| Bank of Japan | 100 | 12.47 | 18.40 | 44.00 | 33.00 | 77.95 | 108.78 |
| US Supreme Court | 99 | 37.18 | 43.08 | 64.30 | 33.48 | 83.03 | 114.51 |
| IRS forms | 97 | 31.75 | 33.96 | 75.02 | 32.56 | 76.63 | 107.16 |

| Engine | Open ms | Render ms | Combined p95 ms | Relative MAD | Summed s | Max RSS MiB |
|:---|---:|---:|---:|---:|---:|---:|
| Native | 0.46 | 34.95 | 88.30 | 1.2% | 15.00 | 197.40 |
| WASM | 0.56 | 39.59 | 98.33 | 3.6% | 17.15 | 252.97 |
| PDF.js | 1.62 | 65.12 | 145.87 | 4.2% | 29.54 | 359.89 |

| Compared with PDF.js | Timed pairs | Faster | Within 1.10× | Slower | RSS pairs | Lower RSS | Within 1.10× | Higher RSS |
|:---|---:|---:|---:|---:|---:|---:|---:|---:|
| Native | 376 | 373 | 2 | 1 | 376 | 376 | 0 | 0 |
| WASM | 376 | 366 | 9 | 1 | 376 | 376 | 0 | 0 |

The last table compares each engine separately with PDF.js. RSS is peak process memory including Python or Node, input and RGBA readback. These are headless CPU measurements. Browser GPU performance and full-document latency remain unmeasured.

## Files to inspect

Each example is the lowest scoring sampled page or slowest relative file in its source group. Text examples include only documents with a nonempty comparison.

| Source | Native SSIM | Native text similarity | Largest Native / PDF.js time |
|:---|:---|:---|:---|
| ACL 1988–95 | — | — | — |
| ACL 2023 | 0.9704 · [`acl-modern/2023.acl-long.835`](https://aclanthology.org/2023.acl-long.835.pdf) p. 20 | 0.9410 · [`acl-modern/2023.acl-long.803`](https://aclanthology.org/2023.acl-long.803.pdf) p. 7 | 1.15× · `acl-modern/2023.acl-long.667` |
| Bank of Japan | 0.9752 · [`boj/mpr230530b`](https://www.boj.or.jp/mopo/mpmdeci/mpr_2023/mpr230530b.pdf) p. 1 | 0.9132 · [`boj/rel130401a`](https://www.boj.or.jp/mopo/mpmdeci/mpr_2013/rel130401a.pdf) p. 1 | 0.61× · `boj/rel160729g` |
| US Supreme Court | 0.9922 · [`court/595us2r19_8n59`](https://www.supremecourt.gov/opinions/21pdf/595us2r19_8n59.pdf) p. 10 | 0.1862 · [`court/594us1r53_0pm1`](https://www.supremecourt.gov/opinions/20pdf/594us1r53_0pm1.pdf) p. 22 | 0.79× · `court/596us1r22_4315` |
| IRS forms | 0.8906 · [`irs/f14157sp`](https://www.irs.gov/pub/irs-pdf/f14157sp.pdf) p. 3 | 0.9930 · [`irs/f8888`](https://www.irs.gov/pub/irs-pdf/f8888.pdf) p. 1 | 0.74× · `irs/f8826` |

## Run identity

Engine revision `8a5b6a8e577b0133d2b660ef01619491091a1920`, EXReader 3.42.0, Windows-11-10.0.26300-SP0, Intel(R) Core(TM) Ultra 7 256V. Node v26.0.0, canvas 1.0.13, Python 3.14.7, NumPy 2.5.2. Each worker had 60 seconds for capture and 3 timed reopens. CPU threshold at entry was 25%. Median system CPU use during the triplets was 29.0%. System load exceeded 50% on 21 triplets.

UTC 2026-12-12T22:46:07+00:00 to 2026-12-12T23:04:09+00:00.

```text
Manifest   8fdf277376aa3c6c7fc752e353e5356df00b1ba8918bce8bef0a86b1fad6f7a8
Results    770783af666e8ecec31e9b3c645612fda48878401d201e32013bd5cdabe96bcf
Outcomes   2a926d89fb9731f78fc0e8636b5a8c36877a3d2ef8dbba22f3d164d7b0e78457
Runner     d99958144640bf785f8bcea549a47ffbbca9243f5bcdf3dc4ba2e327fad5cd76
```
