# Item 17b complete 2,000-document comparison and CJK text validation

Yinuo Xu · 2026-12-20 UTC

## Scope and regression status

This directory records the independent item 17b validation of the frozen `blind-2`
corpus: all 2,000 documents and 40,280 pages at width 640, under Windows-default
scheduling and pinned to logical processor 6, comparing four resident readers:
baseline EXReader `e4cc6880c01cde709aba8a72b1aa373cf624003d` (DLL
`60f65cd53455b13b97ee2cd9c4e9743bbd4c0ecad3d7afae37c4b79dda50b057`), final
EXReader `ad756ba4828aaf22f5b29a02c002e1446857af69` (DLL
`e049ba4780104839abca139be2d94c45fd8b9b74ee39da05fd42c6b59832cd3e`), PDFium
5.15.2, and MuPDF 1.28.2. The final commit adds the reviewed CJK text correction
described below; no engine source was changed during this validation pass.

This is a **regression set**, not a fresh blind or holdout test. The corpus was
already examined during optimization. Earlier comparisons under
[whole-20261219](../whole-20261219/README.md) and the
[census index](../README.md) remain unchanged and were not mixed into these
timings. The measurements are paired point estimates on one Windows host; they
do not claim universal per-document superiority or cross-machine significance.

## Source, environment and frozen protocol

- Host/runtime: Windows 11 build 10.0.26300, Intel Core Ultra 7 256V, Python
  3.14.7, pypdfium2 5.15.2, PyMuPDF 1.28.2, NumPy 2.5.2, Pillow 12.3.0.
- Both EXReader DLLs were GCC 16.2.0 (WinLibs UCRT POSIX) Release builds with
  Ninja 1.13.2, CMake 4.4.2, `-O3 -DNDEBUG`,
  `EXR_ENABLE_DIAG_BENCH=OFF`, and `EXR_REPRODUCIBLE=OFF`, using the same
  pinned dependencies. Fallback font LiberationSans-Regular.ttf SHA-256
  `f8ace1f892b2bd9dc1792ba7f097fa7588f84fed48321480e04de5390828221f`.
- Frozen protocol: [manifest](../manifest.json) SHA-256
  `dcf2ff1bbd2f0e886a162c9c8d7c4073dd56378c4de37b3739630bb906da6e2b`,
  2,000 unique documents / 40,280 pages; one untimed warm-up followed by eight
  timed rounds per document; four resident readers rotated by document and
  round, with order reversed after round 4; Windows-default schedule first, then
  fixed logical processor 6; every document flushed and fsynced; records include
  RGBA delivery, native-bitmap and first-page details, all four pixel hashes and
  the warm-up regression digest.
- Frozen runner: `tools/production_corpus/whole_2000.py` SHA-256
  `226fcf589ed623ec7cc7c70ca3622e97db38c7fee36ccedf726c8599cb56a355`.
- The fixed schedule was not interrupted or resumed in item 17b
  (`restarts=0`, one child PID recorded). The default and fixed
  JSONL files each contain a header, 2,000 complete records and an end marker.
- Golden regression reference: [regression-widefill.jsonl](../regression-widefill.jsonl)
  SHA-256 `cfb85312133f61622bda72e5d37177e53a33f26da427c638dff5d80631e47b6c`,
  2,000 rows. It was not modified.

The runner reproduces a documented checkpoint-resume fix from the previous
comparison; the unchanged legacy
[2026-12-18 checker](../../../../tools/production_corpus/check_whole_2000.py),
[2026-12-19 checker](../../../../tools/production_corpus/check_whole_2000_regression.py)
and [resume test](../../../../tests/test_whole_2000_resume.py) continue to pass.

## Integrity and audit

Measured file identities and schedule bounds:

| Schedule | File | Bytes | Lines | SHA-256 | Start (UTC) | End (UTC) | Duration |
| --- | --- | ---: | ---: | --- | --- | --- | ---: |
| Default | [default.jsonl](default.jsonl) | 4,911,579 | 2,002 | `846bfdda89fca2116eb2293e25c04e68bf5e908076390a8ee2253312b87c0562` | 2026-12-20T01:19:15Z | 2026-12-20T05:00:46Z | 13,291 s |
| Fixed CPU6 | [fixed.jsonl](fixed.jsonl) | 4,920,414 | 2,002 | `94be2c067ce8d85eab3213e133065e213d31d06fa4bf343b85b7975ee44d5ef3` | 2026-12-20T05:00:46Z | 2026-12-20T09:06:29Z | 14,743 s |

The independent audit verified:

- exact header identity, including both DLL hashes, exact seven-file runtime
  map, versions, manifest digest, 2,000 documents, 40,280 pages, rounds 8,
  width 640, breakdown true, and schedule/cpu fields;
- 2,000 unique records in manifest order in both schedules, per-document page
  counts equal to manifest, and 40,280 pages per schedule;
- 8 rounds and 8 details per document, exactly the four readers in every run
  and detail, and exactly `{first, bitmap}` in every detail;
- 192,000 finite positive timing values per schedule (64,000 RGBA, 64,000
  first-screen, 64,000 native-bitmap; 384,000 total); observed range
  1.0086–12,804.1005 ms, with no zero, negative, NaN, infinite or boolean
  values;
- 64-lowercase-hex pixel hashes for all four readers; baseline and final EXReader
  hashes identical on all 2,000 documents in each schedule; all four reader
  hashes identical between default and fixed for all 2,000 documents;
- all 2,000 warm-up `regression_rgba` values in each schedule equal to the
  golden reference; no missing/duplicate IDs, no malformed keys, and no trailing
  junk;
- raw files contain no local paths, account names, email addresses, URLs, or
  document body text. They hold only document IDs, page counts, timings,
  version/file-name identity strings and hexadecimal digests.

The raw performance logs recorded 2,000 sequential progress lines for each
schedule matching every manifest ID and page count. Stderr contains only the
launch separator. MuPDF emitted non-fatal reference diagnostics on some
documents, but every reference operation completed and every record passed the
integrity checks above.

## Primary target 1: office 200 whole-document native bitmap

Measured over 200 office documents / 2,028 pages. Values are P50 / P95 / P99
in milliseconds and sum of document medians in seconds.

| Schedule | Reader | P50 ms | P95 ms | P99 ms | Sum s |
| --- | --- | ---: | ---: | ---: | ---: |
| Default | baseline EXReader | 44.196 | 54.305 | 58.103 | 9.0254 |
| Default | native EXReader final | 35.674 | 43.005 | 45.981 | 7.2258 |
| Default | PDFium 5.15.2 | 43.036 | 50.565 | 57.668 | 8.7548 |
| Default | MuPDF 1.28.2 | 42.308 | 48.045 | 52.108 | 8.5751 |
| Fixed CPU6 | baseline EXReader | 48.304 | 59.843 | 61.780 | 9.9246 |
| Fixed CPU6 | native EXReader final | 39.410 | 49.753 | 50.692 | 8.1057 |
| Fixed CPU6 | PDFium 5.15.2 | 47.957 | 56.201 | 61.893 | 9.7902 |
| Fixed CPU6 | MuPDF 1.28.2 | 47.636 | 54.179 | 56.195 | 9.6715 |

Measured margins for the final EXReader:

- Default vs strongest reference MuPDF: P50 −6.634 ms (−15.68%), P95 −5.040 ms
  (−10.49%), P99 −6.127 ms (−11.76%), sum −1.349 s (−15.74%).
- Default vs PDFium: P50 −7.361 ms (−17.10%), P95 −7.560 ms (−14.95%), P99
  −11.687 ms (−20.27%), sum −1.529 s (−17.47%); vs baseline: P50 −8.522 ms
  (−19.28%), P95 −11.300 ms (−20.81%), P99 −12.122 ms (−20.86%), sum −1.800 s
  (−19.94%).
- Fixed vs MuPDF: P50 −8.226 ms (−17.27%), P95 −4.426 ms (−8.17%), P99
  −5.503 ms (−9.79%), sum −1.566 s (−16.19%); vs PDFium: P50 −8.547 ms
  (−17.82%), P95 −6.448 ms (−11.47%), P99 −11.201 ms (−18.10%), sum −1.684 s
  (−17.21%); vs baseline: P50 −8.894 ms (−18.41%), P95 −10.090 ms (−16.86%),
  P99 −11.088 ms (−17.95%), sum −1.819 s (−18.33%).

Per-document results (strict wins / ties / losses; 200 documents):

| Schedule | vs baseline | vs PDFium | vs MuPDF | Beats both refs | Slower than both refs | Fastest of all four |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Default | 200/0/0 | 199/0/1 | 199/0/1 | 198/200 | 0/200 | 198/200 |
| Fixed CPU6 | 200/0/0 | 200/0/0 | 200/0/0 | 200/200 | 0/200 | 200/200 |

The two single-reference default exceptions are retained:

- `fed41-0076`: native 45.913 ms vs PDFium 43.981 ms (+1.933 ms); MuPDF
  47.208 ms and baseline 53.469 ms. Native still beats MuPDF by 1.295 ms.
- `fed41-0216`: native 41.561 ms vs MuPDF 41.107 ms (+0.453 ms); PDFium
  42.260 ms and baseline 49.032 ms. Native still beats PDFium by 0.699 ms.

There are no persistent both-schedule losses for this target against either
reference, baseline, or both references. Interpretation: this target has no
aggregate lag or blocker on both schedules; 198/200 and 200/200 documents beat
both references, but the two individual exceptions above mean it is not true
that every office PDF wins.

## Primary target 2: CJK 200 first-screen RGBA

Measured over 200 CJK documents / 6,800 pages. Values are P50 / P95 / P99 in
milliseconds and sum of document medians in seconds.

| Schedule | Reader | P50 ms | P95 ms | P99 ms | Sum s |
| --- | --- | ---: | ---: | ---: | ---: |
| Default | baseline EXReader | 19.732 | 25.553 | 26.692 | 3.9512 |
| Default | native EXReader final | 11.665 | 14.787 | 15.302 | 2.3197 |
| Default | PDFium 5.15.2 | 13.611 | 16.708 | 17.518 | 2.7606 |
| Default | MuPDF 1.28.2 | 40.563 | 57.562 | 58.788 | 8.4045 |
| Fixed CPU6 | baseline EXReader | 21.258 | 26.026 | 27.630 | 4.3401 |
| Fixed CPU6 | native EXReader final | 12.869 | 15.047 | 16.098 | 2.5370 |
| Fixed CPU6 | PDFium 5.15.2 | 15.295 | 17.573 | 19.678 | 3.0500 |
| Fixed CPU6 | MuPDF 1.28.2 | 42.500 | 61.942 | 64.189 | 9.6252 |

Measured margins for the final EXReader:

- Default vs strongest reference PDFium: P50 −1.946 ms (−14.30%), P95 −1.922 ms
  (−11.50%), P99 −2.216 ms (−12.65%), sum −0.441 s (−15.97%).
- Default vs MuPDF: P50 −28.898 ms (−71.24%), P95 −42.776 ms (−74.31%), P99
  −43.486 ms (−73.97%), sum −6.085 s (−72.40%); vs baseline: P50 −8.067 ms
  (−40.88%), P95 −10.766 ms (−42.13%), P99 −11.390 ms (−42.67%), sum −1.631 s
  (−41.29%).
- Fixed vs PDFium: P50 −2.425 ms (−15.86%), P95 −2.526 ms (−14.38%), P99
  −3.580 ms (−18.19%), sum −0.513 s (−16.82%); vs MuPDF: P50 −29.630 ms
  (−69.72%), P95 −46.896 ms (−75.71%), P99 −48.091 ms (−74.92%), sum −7.088 s
  (−73.64%); vs baseline: P50 −8.388 ms (−39.46%), P95 −10.980 ms (−42.19%),
  P99 −11.532 ms (−41.74%), sum −1.803 s (−41.55%).

Per-document results (strict wins / ties / losses; 200 documents):

| Schedule | vs baseline | vs PDFium | vs MuPDF | Beats both refs | Slower than both refs | Fastest of all four |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Default | 199/0/1 | 183/0/17 | 200/0/0 | 183/200 | 0/200 | 182/200 |
| Fixed CPU6 | 200/0/0 | 199/0/1 | 200/0/0 | 199/200 | 0/200 | 199/200 |

The default single-reference losses are all listed here so they remain visible:

- `ssaZh-0004` (Chinese): native 9.580 ms vs baseline 8.235 ms (+1.345 ms);
  still beats PDFium 11.691 ms and MuPDF 16.373 ms.
- 17 Japanese `rieti-*` documents are slower than PDFium only (all still beat
  baseline and MuPDF in the default schedule): `rieti-0097` +2.226 ms,
  `rieti-0168` +1.944, `rieti-0196` +1.515, `rieti-0134` +1.398, `rieti-0114`
  +1.228, `rieti-0207` +0.947, `rieti-0103` +0.571, `rieti-0125` +0.546,
  `rieti-0052` +0.542, `rieti-0092` +0.421, `rieti-0096` +0.337, `rieti-0035`
  +0.269, `rieti-0068` +0.264, `rieti-0118` +0.255, `rieti-0060` +0.233,
  `rieti-0199` +0.120, `rieti-0116` +0.088 ms.
- The only fixed-schedule loss is `rieti-0168`: native 17.187 ms vs PDFium
  16.822 ms (+0.365 ms); it still beats baseline 28.449 ms and MuPDF 59.467 ms.

Persistent both-schedule loss sets:

- `rieti-0168` is slower than PDFium in both schedules (default +1.944 ms,
  fixed +0.365 ms). It is the only persistent PDFium loss.
- No document is persistently slower than both references, MuPDF, or baseline.

Interpretation: there is no aggregate lag against either independent reference
under either schedule; 183/200 and 199/200 documents beat both references.
The single persistent `rieti-0168` PDFium exception and the transient default
17-document PDFium tail are real residual gaps, not an aggregate blocker.

### CJK language subgroups

Ranks for zh (6 documents / 39 pages) and ko (8 documents / 40 pages) are
too small for population tail claims: their P95/P99 values equal the observed
sample maximum by construction. The 200-document CJK aggregate is dominated by
Japanese (186 documents / 6,721 pages). Values are P50 / P95 / P99 in ms;
`both-ref wins` means native strictly beats both PDFium and MuPDF.

| Schedule | Group (docs/pages) | Baseline | Native | PDFium | MuPDF | Native sum s | Both-ref wins |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Default | zh 6/39 | 9.346/10.568/10.568 | 8.170/9.766/9.766 | 11.940/13.759/13.759 | 14.496/16.373/16.373 | 0.0508 | 6/6 |
| Default | ko 8/40 | 9.289/10.256/10.256 | 7.457/9.196/9.196 | 12.350/13.403/13.403 | 13.785/18.849/18.849 | 0.0618 | 8/8 |
| Default | ja 186/6721 | 20.115/25.645/27.618 | 11.792/14.885/16.312 | 13.749/16.826/17.539 | 47.157/57.788/58.862 | 2.2071 | 169/186 |
| Fixed CPU6 | zh 6/39 | 9.807/11.244/11.244 | 8.762/10.007/10.007 | 12.991/14.591/14.591 | 14.609/17.290/17.290 | 0.0538 | 6/6 |
| Fixed CPU6 | ko 8/40 | 9.881/12.762/12.762 | 8.925/11.440/11.440 | 13.197/14.886/14.886 | 15.877/18.900/18.900 | 0.0727 | 8/8 |
| Fixed CPU6 | ja 186/6721 | 23.627/26.045/28.449 | 13.128/15.121/16.904 | 15.441/17.605/19.834 | 57.797/61.993/64.905 | 2.4105 | 185/186 |

`zh` is 5/6 vs baseline on default (`ssaZh-0004`) and 6/6 vs both references;
on fixed it is 6/6 against every reader. `ko` is 8/8 against every reader in
both schedules. `ja` is 169/186 vs PDFium on default and 185/186 on fixed,
with 186/186 wins against every other reader and both schedules' other
comparisons. These subgroup values are descriptive, not population estimates.

## Change from whole-20261219

This is a comparison of published final values from two separate runs, not a
paired item17b measurement; old timings were not read into the new raw records.
The source builds differ additionally (`27ae38f...` before vs `ad756ba...`
now), so the change combines the later optimizations and run-state variation.
Values are final EXReader P50 / P95 / P99 in ms and sum in seconds.

| Focus and schedule | whole-20261219 final | whole-20261220 final | Change P50/P95/P99/sum | Old vs strongest ref | New vs strongest ref |
| --- | ---: | ---: | ---: | ---: | ---: |
| Office bitmap, default | 44.332/54.771/59.971, 9.1073 s | 35.674/43.005/45.981, 7.2258 s | −19.53%/−21.48%/−23.33%/−20.66% | slower than MuPDF +4.28%/+9.90%/+14.00% | faster −15.68%/−10.49%/−11.76% (sum −15.74%) |
| Office bitmap, fixed | 49.998/62.322/64.342, 10.2868 s | 39.410/49.753/50.692, 8.1057 s | −21.18%/−20.17%/−21.21%/−21.20% | slower than MuPDF +1.34%/+10.22%/+8.98% | faster −17.27%/−8.17%/−9.79% (sum −16.19%) |
| CJK first-screen, default | 19.825/25.119/25.978, 3.9126 s | 11.665/14.787/15.302, 2.3197 s | −41.16%/−41.14%/−41.10%/−40.71% | slower than PDFium +46.23%/+50.78%/+39.05% | faster −14.30%/−11.50%/−12.65% (sum −15.97%) |
| CJK first-screen, fixed | 21.744/27.369/28.726, 4.5127 s | 12.869/15.047/16.098, 2.5370 s | −40.82%/−45.02%/−43.96%/−43.78% | slower than PDFium +37.37%/+53.67%/+48.35% | faster −15.86%/−14.38%/−18.19% (sum −16.82%) |

The old run had 82/200 office documents persistently slower than both
references across both schedules and 186/200 CJK documents persistently slower
than PDFium across both schedules. In item 17b those persistent counts are
0/200 for office and 1/200 for CJK (`rieti-0168`). Across the full 2,000
documents, the final native bitmap P50/P95/P99/sum also fell versus
whole-20261219 in both overall segments: default −11.66%/−5.20%/−7.78%/−10.17%,
fixed −13.97%/−8.38%/−7.52%/−11.96%. This supports an improvement in observed
point estimates, not a claim about unseen corpora.

## Overall and per-category performance

### Full corpus (2,000 documents / 40,280 pages)

P95 / P99 in milliseconds:

| Schedule and output | Baseline | Native | PDFium | MuPDF |
| --- | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 424.48 / 751.44 | 407.67 / 685.17 | 550.87 / 1105.15 | 558.37 / 1090.43 |
| Default, native bitmap | 404.21 / 690.85 | 387.67 / 659.42 | 479.43 / 918.04 | 461.65 / 854.06 |
| Default, first page RGBA | 25.90 / 44.95 | 23.79 / 43.59 | 31.95 / 51.33 | 50.35 / 61.57 |
| Processor 6, whole-document RGBA | 468.17 / 824.19 | 448.22 / 779.86 | 635.14 / 1271.38 | 630.17 / 1208.79 |
| Processor 6, native bitmap | 451.88 / 785.95 | 429.10 / 759.74 | 571.31 / 1072.15 | 534.91 / 1003.81 |
| Processor 6, first page RGBA | 27.83 / 51.81 | 25.95 / 47.21 | 35.07 / 58.57 | 59.25 / 71.36 |

P50 in milliseconds:

| Schedule and output | Baseline | Native | PDFium | MuPDF |
| --- | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 75.60 | 63.56 | 116.78 | 120.92 |
| Default, native bitmap | 66.10 | 57.58 | 74.97 | 79.36 |
| Default, first page RGBA | 9.85 | 8.39 | 13.94 | 16.69 |
| Processor 6, whole-document RGBA | 86.02 | 72.12 | 126.33 | 133.98 |
| Processor 6, native bitmap | 74.30 | 66.51 | 84.26 | 89.67 |
| Processor 6, first page RGBA | 10.32 | 9.13 | 15.65 | 17.77 |

Sums of document medians:

| Schedule and output | Baseline | Native | PDFium | MuPDF | Native vs baseline |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 281.97 s | 249.48 s | 403.29 s | 416.59 s | −11.53% |
| Default, native bitmap | 255.82 s | 229.82 s | 291.78 s | 297.99 s | −10.17% |
| Default, first page RGBA | 25.66 s | 22.29 s | 32.71 s | 41.01 s | −13.12% |
| Processor 6, whole-document RGBA | 311.42 s | 279.22 s | 448.57 s | 462.78 s | −10.34% |
| Processor 6, native bitmap | 287.18 s | 261.67 s | 337.81 s | 342.98 s | −8.88% |
| Processor 6, first page RGBA | 27.84 s | 24.26 s | 36.61 s | 46.09 s | −12.86% |

The final EXReader has the lowest point estimate in all 18 displayed overall
P50/P95/P99 cells and all six summed-median rows. This is an aggregate point
estimate, not universal dominance:

| Schedule and output | vs baseline | vs PDFium | vs MuPDF | Beats both refs | Fastest of all four |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default, whole-document RGBA | 1,895 | 1,934 | 1,969 | 1,916 | 1,822 |
| Default, native bitmap | 1,856 | 1,723 | 1,785 | 1,585 | 1,481 |
| Default, first page RGBA | 1,651 | 1,881 | 1,950 | 1,857 | 1,549 |
| Processor 6, whole-document RGBA | 1,981 | 1,929 | 1,978 | 1,919 | 1,901 |
| Processor 6, native bitmap | 1,973 | 1,759 | 1,818 | 1,645 | 1,620 |
| Processor 6, first page RGBA | 1,854 | 1,904 | 1,974 | 1,892 | 1,750 |

Native bitmap beats both references on only 1,585/2,000 default and
1,645/2,000 fixed documents; whole-document RGBA loses to both references on
13 default / 12 fixed documents, and first-screen loses to both on 26 default /
14 fixed. Worst median deficits against the best reference are `acl24-0208`
(+273.13 ms default / +340.34 ms fixed RGBA; +313.56 / +385.22 ms bitmap),
`acl24-0006` (+237.92 / +259.36 ms RGBA; +293.69 / +314.85 ms bitmap),
`acl24-0139` (+185.45 / +144.24 ms RGBA), `acl24-0316` (+183.19 / +233.31 ms
bitmap), and first-screen `congress116-0008` (+30.02 / +35.10 ms). These losses
are retained, not excluded.

### Other categories

Each cell is **P50 / P95 / P99 in milliseconds**; the sum is native EXReader's
sum of document medians in seconds; `wins` counts documents where native
strictly beats both PDFium and MuPDF. Full precision and all statistics are in
[summary.json](summary.json).

**Default, whole-document RGBA**

| Category (docs/pages) | Baseline | Native | PDFium | MuPDF | Native sum s | Wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| archive (250/3734) | 254.40/630.50/839.91 | 249.11/622.15/809.40 | 337.30/884.31/1032.40 | 308.13/773.99/915.11 | 73.01 | 237/250 |
| cjk (200/6800) | 225.19/685.62/1225.11 | 184.12/584.20/987.66 | 262.28/848.02/1414.49 | 320.58/900.61/1422.44 | 44.71 | 197/200 |
| engineering (150/463) | 28.02/312.91/485.22 | 25.23/287.55/452.24 | 35.11/338.17/809.88 | 34.63/430.78/693.42 | 9.70 | 107/150 |
| financial (250/5537) | 42.88/61.27/70.02 | 33.20/52.23/54.66 | 89.17/101.33/110.09 | 84.05/96.21/100.58 | 8.92 | 250/250 |
| forms (100/387) | 14.70/51.96/122.22 | 12.68/45.41/88.51 | 24.26/82.37/111.65 | 32.03/135.36/171.06 | 1.72 | 100/100 |
| government (250/7757) | 8.74/90.85/2862.15 | 7.94/68.84/2205.57 | 13.18/169.75/5638.70 | 16.66/171.05/5593.47 | 16.24 | 250/250 |
| large (150/5341) | 182.82/242.56/273.68 | 163.82/218.24/255.44 | 264.11/321.56/458.46 | 261.90/338.08/491.41 | 24.35 | 150/150 |
| office (200/2028) | 50.02/61.24/64.86 | 39.89/48.30/50.82 | 68.32/80.80/88.81 | 68.48/80.82/85.46 | 8.13 | 200/200 |
| science (300/5379) | 152.34/422.45/676.75 | 136.51/405.05/625.10 | 203.75/507.52/1179.11 | 251.28/582.26/1327.14 | 51.30 | 275/300 |
| textbooks (150/2854) | 79.20/199.49/245.33 | 59.97/172.75/235.73 | 125.26/287.17/346.96 | 124.05/293.61/399.12 | 11.40 | 150/150 |

**Default, whole-document native bitmap**

| Category (docs/pages) | Baseline | Native | PDFium | MuPDF | Native sum s | Wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| archive (250/3734) | 246.66/612.96/816.28 | 242.55/605.45/787.79 | 298.85/781.48/919.18 | 267.09/684.29/798.06 | 70.83 | 162/250 |
| cjk (200/6800) | 201.80/664.46/1063.13 | 168.96/560.59/876.59 | 165.03/634.21/1036.24 | 214.27/661.47/984.21 | 40.92 | 102/200 |
| engineering (150/463) | 27.07/306.81/481.46 | 24.70/282.18/447.87 | 31.61/311.79/772.53 | 31.39/413.51/668.78 | 9.52 | 96/150 |
| financial (250/5537) | 34.01/51.49/57.13 | 26.40/44.06/47.21 | 52.18/58.69/60.74 | 46.92/52.99/55.26 | 7.16 | 241/250 |
| forms (100/387) | 12.99/45.83/111.34 | 11.03/43.95/81.29 | 16.84/60.07/87.57 | 23.22/111.17/159.66 | 1.55 | 96/100 |
| government (250/7757) | 7.54/72.04/2147.80 | 7.05/50.99/1699.64 | 7.88/79.34/2599.52 | 10.64/72.90/2231.81 | 12.58 | 223/250 |
| large (150/5341) | 160.35/215.78/247.58 | 147.48/202.07/239.05 | 161.26/225.86/365.62 | 138.71/227.67/387.07 | 21.71 | 116/150 |
| office (200/2028) | 44.20/54.30/58.10 | 35.67/43.00/45.98 | 43.04/50.57/57.67 | 42.31/48.04/52.11 | 7.23 | 198/200 |
| science (300/5379) | 139.60/402.99/654.99 | 127.65/390.02/609.26 | 150.38/436.71/1022.35 | 189.92/466.89/1230.35 | 48.39 | 235/300 |
| textbooks (150/2854) | 65.10/180.34/226.17 | 49.26/158.20/222.12 | 72.37/192.93/241.89 | 63.63/197.91/308.13 | 9.94 | 116/150 |

**Default, first-screen RGBA**

| Category (docs/pages) | Baseline | Native | PDFium | MuPDF | Native sum s | Wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| archive (250/3734) | 20.49/23.57/25.94 | 19.56/23.17/25.27 | 29.53/33.63/37.29 | 24.24/34.77/37.11 | 4.91 | 235/250 |
| cjk (200/6800) | 19.73/25.55/26.69 | 11.67/14.79/15.30 | 13.61/16.71/17.52 | 40.56/57.56/58.79 | 2.32 | 183/200 |
| engineering (150/463) | 19.01/52.06/77.92 | 17.00/44.02/68.14 | 22.13/60.14/204.59 | 23.74/69.11/215.35 | 3.08 | 103/150 |
| financial (250/5537) | 4.86/5.66/6.20 | 4.60/5.34/5.52 | 7.31/9.26/10.07 | 9.78/11.05/11.57 | 1.11 | 250/250 |
| forms (100/387) | 7.08/10.97/14.32 | 6.25/9.67/11.94 | 11.54/15.17/16.92 | 15.04/31.77/63.40 | 0.64 | 99/100 |
| government (250/7757) | 5.94/7.16/7.73 | 5.52/6.53/6.83 | 8.39/9.55/10.15 | 11.18/12.93/13.65 | 1.31 | 249/250 |
| large (150/5341) | 10.70/19.06/20.83 | 9.07/16.82/18.83 | 12.73/23.91/25.43 | 14.15/24.52/26.36 | 1.55 | 147/150 |
| office (200/2028) | 9.52/10.64/11.08 | 7.47/8.23/8.72 | 14.99/16.57/17.50 | 16.17/17.86/18.56 | 1.47 | 200/200 |
| science (300/5379) | 12.58/36.90/69.67 | 11.92/34.52/69.38 | 18.20/41.21/85.91 | 23.20/46.20/76.66 | 4.98 | 246/300 |
| textbooks (150/2854) | 5.69/13.88/17.99 | 5.17/12.28/14.41 | 8.62/14.38/21.29 | 8.93/17.04/23.74 | 0.94 | 145/150 |

**Fixed processor 6, whole-document RGBA**

| Category (docs/pages) | Baseline | Native | PDFium | MuPDF | Native sum s | Wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| archive (250/3734) | 278.91/704.86/899.52 | 274.43/694.77/889.47 | 386.64/1014.62/1192.37 | 352.32/858.04/1052.25 | 81.05 | 245/250 |
| cjk (200/6800) | 243.34/754.07/1355.17 | 209.11/652.84/1093.58 | 283.19/918.69/1499.28 | 348.43/995.81/1609.46 | 50.18 | 196/200 |
| engineering (150/463) | 31.04/360.65/546.86 | 27.13/326.60/507.69 | 41.71/464.60/1015.70 | 40.32/487.80/818.33 | 10.78 | 107/150 |
| financial (250/5537) | 49.55/68.58/70.36 | 39.02/58.43/60.28 | 96.76/102.29/107.56 | 96.34/102.67/104.81 | 10.46 | 250/250 |
| forms (100/387) | 15.96/52.01/133.09 | 13.78/48.69/94.39 | 28.12/95.78/124.08 | 36.17/158.66/222.99 | 1.93 | 100/100 |
| government (250/7757) | 9.51/102.42/3302.54 | 8.77/85.66/2644.59 | 14.06/183.35/6107.72 | 17.93/179.78/6098.72 | 18.98 | 250/250 |
| large (150/5341) | 199.86/252.32/272.29 | 183.36/231.37/258.20 | 285.58/350.22/510.33 | 281.31/368.99/531.84 | 26.88 | 150/150 |
| office (200/2028) | 53.79/65.97/68.08 | 43.35/53.91/55.15 | 73.60/85.71/94.17 | 75.11/85.48/90.61 | 8.91 | 200/200 |
| science (300/5379) | 168.86/471.06/769.49 | 150.89/452.39/696.92 | 223.36/570.47/1331.77 | 277.58/668.42/1567.17 | 57.21 | 271/300 |
| textbooks (150/2854) | 87.14/220.07/284.24 | 71.27/189.65/255.11 | 134.39/305.90/365.88 | 134.35/311.69/449.78 | 12.84 | 150/150 |

**Fixed processor 6, whole-document native bitmap**

| Category (docs/pages) | Baseline | Native | PDFium | MuPDF | Native sum s | Wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| archive (250/3734) | 271.55/687.99/878.63 | 267.96/678.86/870.12 | 348.67/913.13/1072.15 | 307.96/773.37/937.13 | 79.05 | 170/250 |
| cjk (200/6800) | 224.71/715.68/1220.69 | 194.82/642.59/1035.44 | 189.10/728.64/1313.53 | 242.16/753.03/1147.87 | 46.94 | 95/200 |
| engineering (150/463) | 30.43/351.56/541.50 | 26.36/319.99/501.59 | 38.30/439.97/972.96 | 36.08/467.13/790.98 | 10.59 | 105/150 |
| financial (250/5537) | 39.40/58.05/59.15 | 31.88/51.14/52.25 | 59.55/62.93/64.13 | 56.48/59.70/60.73 | 8.64 | 250/250 |
| forms (100/387) | 14.30/48.45/122.43 | 12.45/47.79/87.71 | 19.48/69.22/99.19 | 25.47/136.82/210.35 | 1.77 | 96/100 |
| government (250/7757) | 8.31/81.93/2613.88 | 7.85/71.12/2151.93 | 8.59/89.48/2977.35 | 11.68/79.68/2622.45 | 15.72 | 250/250 |
| large (150/5341) | 181.59/230.88/252.51 | 169.53/217.34/243.68 | 187.85/254.17/421.30 | 163.89/263.72/432.27 | 24.60 | 122/150 |
| office (200/2028) | 48.30/59.84/61.78 | 39.41/49.75/50.69 | 47.96/56.20/61.89 | 47.64/54.18/56.19 | 8.11 | 200/200 |
| science (300/5379) | 156.65/458.08/757.99 | 143.25/440.93/681.04 | 172.87/504.88/1159.33 | 219.64/590.31/1466.54 | 54.67 | 237/300 |
| textbooks (150/2854) | 73.68/201.70/267.32 | 62.09/177.78/242.77 | 82.29/225.39/259.58 | 74.49/221.04/345.85 | 11.59 | 120/150 |

**Fixed processor 6, first-screen RGBA**

| Category (docs/pages) | Baseline | Native | PDFium | MuPDF | Native sum s | Wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| archive (250/3734) | 22.06/24.54/27.02 | 21.65/24.39/26.74 | 33.11/35.70/38.43 | 26.85/38.65/40.40 | 5.35 | 247/250 |
| cjk (200/6800) | 21.26/26.03/27.63 | 12.87/15.05/16.10 | 15.29/17.57/19.68 | 42.50/61.94/64.19 | 2.54 | 199/200 |
| engineering (150/463) | 21.38/57.39/82.22 | 18.54/49.50/77.02 | 25.86/73.26/235.59 | 26.66/76.02/285.61 | 3.38 | 105/150 |
| financial (250/5537) | 5.36/5.75/5.89 | 5.12/5.49/5.60 | 7.93/10.21/10.53 | 10.92/11.48/11.81 | 1.22 | 250/250 |
| forms (100/387) | 7.54/11.66/15.41 | 6.91/10.45/12.26 | 12.69/16.60/18.94 | 16.61/36.79/70.67 | 0.71 | 99/100 |
| government (250/7757) | 6.44/7.15/7.69 | 5.95/6.72/7.55 | 8.92/9.64/9.90 | 12.19/13.16/13.70 | 1.42 | 248/250 |
| large (150/5341) | 11.22/19.90/20.82 | 9.52/17.61/18.58 | 13.83/26.09/27.22 | 15.46/27.79/28.47 | 1.65 | 148/150 |
| office (200/2028) | 9.95/10.45/10.80 | 7.94/8.41/8.78 | 16.16/16.86/18.41 | 17.49/18.02/18.90 | 1.58 | 200/200 |
| science (300/5379) | 13.54/40.56/69.13 | 12.77/40.83/73.52 | 20.01/45.17/101.63 | 24.75/51.16/90.22 | 5.40 | 251/300 |
| textbooks (150/2854) | 6.17/15.35/18.42 | 5.69/14.05/16.70 | 9.25/15.34/21.09 | 9.56/18.36/24.23 | 1.02 | 145/150 |

Interpretation of the category tables: every category has no aggregate
P50/P95/P99/sum lag versus either reference for whole-document RGBA or
first-screen RGBA. In whole-document native bitmap, two category P50 values
still trail one reference: `cjk` (168.96 vs PDFium 165.03 ms default; 194.82 vs
189.10 fixed) and `large` (147.48 vs MuPDF 138.71 ms default; 169.53 vs
163.89 fixed). All other category bitmap quantiles and summed medians beat both
references. Per-document bitmap wins remain mixed (for example science
235/300 default and 271/300 fixed; archive 162/250 and 170/250; cjk 102/200
and 95/200). These are real limits on any universal claim.

## Text, pixel and release validation

### Full final-DLL regression

After both item 17b schedules completed, an independent all-page bitmap + text
regression was run with the exact item 17b final DLL (`e049ba...`) on the same
frozen 2,000-document / 40,280-page corpus. It is recorded in
[regression-final.jsonl](regression-final.jsonl) (689,424 B, SHA-256
`dd72176b965825149c98b881711803e97823e5723b7ab96877e3acf15fd18a9e`) and ran
from 2026-12-20T09:10:40Z to 2026-12-20T09:12:35Z (115 s). Its timing fields
are not used for the performance results above.

Measured against the unchanged golden
[regression-widefill.jsonl](../regression-widefill.jsonl):

- 2,000 unique documents / 40,280 pages; all opened, rendered, and matched page
  counts; zero failed documents.
- Exactly two field differences across all 2,000 documents and 11 audited
  fields, both `text`, with every other field (including all RGBA hashes) equal
  to golden:

| Document | Golden text SHA-256 | Final text SHA-256 |
| --- | --- | --- |
| `rieti-0020` | `6d56186c022f41223a823411ec1f75cb1c9243a5818fb1296160cb895883129c` | `38ccaaf4ed386ddfde9aa48f9457b2ac13c5590673ff0ae349b70c6655c7e612` |
| `acl24-0223` | `326f5f14df8ca001e8a867db717bd80a3a64dddca34200bc1d5a38bb2e5a9a42` | `33928e908866fcbfd95f0764b71112709954702847132bbbd8270786de20ce25` |

- Six documents contain seven white pages, unchanged from golden:
  `alg-0001` page 18, `alg-0007` page 26, `alg-0022` pages 22 and 26,
  `alg-0024` page 50, `ostep-0014` page 2, and `ostep-0049` page 2.
- One literal U+FFFD remains in `acl24-0185` page 19, unchanged from golden.

All 11 audited fields match the preserved final item 17a regression record
(SHA-256 `0c0cad34fcfdcc5e28c17e630f34d5c9af5235090613892ec5a6d807dee6b437`)
exactly. The original golden file was not rewritten; the new record is additive
evidence. The checker validates this record together with both performance
schedules.

### Verified CJK text corrections

The baseline and final item 17b DLLs were independently compared on the two
changed documents at width 640:

- `rieti-0020` pages 26–37 (12 Meiryo CIDFontType2 Identity-H subset pages):
  observed scalar changes per page are 141, 164, 133, 156, 212, 268, 118, 139,
  186, 234, 159, and 248, totaling **2,158** corrections, exactly matching the
  glyph-evidence pair counts. Every changed old scalar was printable ASCII; the
  final text has zero U+FFFD, zero NUL, zero other C0/C1 controls, and zero
  private-use characters. Page 37 corrected content checks (for example
  `従属変数：`, `従業者50~299人ダミー`, `2,715,256`, `p<0.1`, fullwidth Japanese
  parentheses), search, document search and character-location checks pass.
  All 12 width-640 old/new PNG hashes are identical.
- `acl24-0223` page 3 (CambriaMath Type0/Identity-H with embedded TTC): the PDF
  ToUnicode stream maps both CIDs 0x123A and 0x123B to U+0020, while the
  embedded CambriaMath face maps them to `parenleft` / `parenright`
  (cmap U+0028 / U+0029), and the nested form contains seven of each CID. The
  final extraction adds **7 `(` and 7 `)` = 14 parenthesis corrections**
  (spaces 518→504, `(` 9→16, `)` 12→19, newlines 103→107, characters
  3855→3859); formula/find checks pass and old/new page renders match.

The source guard is intentionally narrow: it resolves only single-scalar
printable ASCII (`0x20..0x7E`) explicit mappings on horizontal embedded
composite CIDFontType2 Identity-H fonts whose exact family, advance and unique
reviewed outline match. It rejects ambiguous duplicate scalars and preserves
explicit non-ASCII, multi-scalar, U+FFFD, vertical-font, space-glyph,
unrelated-family and other mappings. Production
`src/pdf_verified_text.inc` contains 54 families / 852 shape rows / 18 run rows
(152 Meiryo shape rows), no test-only family or fixture hash, no conflicting
exact key, and the documented Meiryo colon hash shared at advances 880/2048
(U+003A / U+FF1A). The single documented scalar ambiguity is the Meiryo tilde
outline (U+007E chosen for `50~299` context; U+223C is the other reference
interpretation). `tests/test_pdf_cjk_fonts.c` exercises 12 boundary scenarios
with a project-owned font patched in memory.

### Explanations for unchanged source exceptions

- `acl24-0185` page 19: font object 1518 (`AMVVAA+Roboto-Regular`, Type0
  Identity-H) has ToUnicode stream 1548 with `<01C4> <01C4> <FFFD>`. The
  embedded glyph is the visible replacement mark; final EXReader returns
  exactly one U+FFFD on that page. There is no source evidence of an earlier
  intended letter, so the source-faithful character is retained.
- All seven blank pages above were independently rendered at width 640 with
  both PyMuPDF 1.28.2 and pypdfium2 5.15.2: each has zero text characters and
  zero non-white RGB pixels in both engines. They are source-blank pages, not
  EXReader omissions; none belongs to the CJK or office category.

### Source, test and release-size gates

The following final acceptance evidence is for the same unmodified
`ad756ba4828aaf22f5b29a02c002e1446857af69` source tree (source files and
release WASM hashes were independently re-hashed for this publication):

- Native build and CTest: a fresh publication-audit rebuild of test targets on
  the frozen `ad756ba` source with the exact `e049ba` DLL passed **607/607**
  tests in 233.68 s (completed 2026-12-20T09:22:42Z; log SHA-256
  `23a1eb3c22fa4371180af0c47b5911282d58dbc15c22ed6006cfd73154361b3e`);
  the direct CJK rerun at 2026-12-20T09:22:47Z passed **831,637** checks (log
  SHA-256 `f52b9fc071a940545d7026010bced953e6d6fdd452c8ba441be490bb87ae97d8`).
  The preserved final item 17a acceptance log for the same source/DLL lineage
  independently recorded 607/607 in 285.67 s (log SHA-256
  `8afd6794602aae63e78832ae93b28f20f5d14a83578f5ef4794b8a9c0d5f7fe9`) and
  831,637 CJK checks (`fccceaf6463f39c08752053b0fa86e18ad27f69b095c479679ab07bb708e2733`);
  layer check: 154 objects, 2,084 symbol references, 0 remaining inverse
  references, 0 new, 1,622 source/header dependencies, 0 inverse includes.
- Clean WASM build with the original strict assertions unchanged (raw
  ≤ 2.35 MiB = 2,464,153 B; Brotli < 1 MiB = 1,048,576 B): raw 2,459,509 B
  (headroom 4,644 B), gzip 1,235,722 B, Brotli 1,043,404 B (headroom 5,172 B).
  Candidate WASM SHA-256
  `deaf6e9de7fb16a0fb3270304c061dcf0c722500b9098e4951935a23a7c3e2c4`;
  strict reader tests passed both engine modes, streaming/worker-pool tests
  passed, and 18 comparisons in each mode produced identical pixel digest
  `6d9e2d75283046802616e1913ad3e3a539f8aba43c54080c4ea60d8bf60997fe`.
  Isolated staging compared 2,282 test/fixture files with 0 mismatches.
- Tracked release WASM was not modified:
  `wasm/exreader.wasm` 2,462,659 B SHA-256
  `245585b4b2ef1d0ce8ef7e2e1761a3635bf2701bbf20ed7e2888d1de28882bc1`;
  `wasm/exreader.js` 27,874 B SHA-256
  `0d81d69c71469e5b978ae6f8c9582c7b5af81c124155491bd2b6c10655488ae6`.
- Source hashes for the published final commit:
  `src/pdf_document.c` 74,322 B
  `2d2482b16472f3a16ee6228bbe742cab88703cb0559b637a853bc47cdc33f892`;
  `src/pdf_verified_text.inc` 44,138 B
  `37e100ef91eda918021a9f8862eb3e4c5130d17faa57dba2b9cc899e1eff5f47`;
  `tests/test_pdf_cjk_fonts.c` 67,191 B
  `74ffc38161812b939b355cb9c898610cdcbe0583fc86c7c7484e5a122fab80d7`.

The CTest/CJK rerun and citation of the preserved WASM build distinguish fresh
checks performed during this publication audit from unchanged final-acceptance
evidence for the WASM size/streaming/color gates.

ActualText replacement remains unimplemented (a pre-existing limitation,
documented in `docs/NATIVE_VALIDATION.md`); this change adds no ActualText
path. The CJK repair is deliberately scoped to reviewed glyph evidence and is
not an exhaustive semantic proof of every PDF/font.

## Verification and reproduction

From the repository root, the committed evidence and summary reproduce with:

```sh
python -B tools/production_corpus/check_whole_2000_20261220.py
python -B tools/production_corpus/check_whole_2000_regression.py
python -B tools/production_corpus/check_whole_2000.py
python -B tests/test_whole_2000_resume.py
```

The new checker validates both performance schedules, manifest order and page
counts, all timing values, all four hashes, cross-schedule equality, golden
regression digests, the two expected text changes in the final regression
record, the six-document/seven-page white set, and the single source U+FFFD.
Use `--summary-json <path>` to regenerate the machine-readable summary. The old
checkers retain their original defaults and continue to validate
`whole-20261219` and `whole-20261218`; the resume test retains 46 checks.

Files in this directory:

- [default.jsonl](default.jsonl) and [fixed.jsonl](fixed.jsonl): original
  per-document, per-round, per-reader performance records and hashes.
- [regression-final.jsonl](regression-final.jsonl): hash-only all-page native
  bitmap + text regression record for the final DLL; no extracted text content.
- [summary.json](summary.json): complete machine-readable schedule, category and
  focus statistics, counts, loss lists and persistent-loss sets.
- [audit.txt](audit.txt): output of the new checker.
- [SHA256SUMS](SHA256SUMS): SHA-256 digests of the data files in this directory.

The public PDFs themselves are not redistributed here; [manifest.json](../manifest.json)
records their public sources, page counts and input SHA-256 values. The local
corpus is required only to rerun page extraction/rendering; the full regression
and performance outputs above can be audited from the committed records.

## Limitations

- One frozen regression corpus that was already examined during optimization;
  not a fresh blind/holdout test. Shared layouts/templates and publisher
  concentration limit generalization.
- One Windows host and one eight-round schedule per document; point estimates
  without cross-machine confidence intervals. Absolute times can drift with
  thermal/background state; comparisons above use within-run references only.
- Width 640 only. Hash parity demonstrates output stability at this width, not
  visual correctness at other scales or platforms.
- P50/P95/P99 and sums use document medians; they do not imply every document
  wins. Individual losses and category bitmap P50 lags are retained explicitly.
- `zh` (6 documents) and `ko` (8 documents) are too small for population tail
  claims; the CJK aggregate is dominated by 186 Japanese `rieti` documents.
- The text repair targets reviewed printable-ASCII conflicts only; source
  ToUnicode defects outside that scope, ActualText, and unrelated extraction
  heuristics remain separate limits.
- The 24-hour reading test remains deferred.

Yinuo Xu
