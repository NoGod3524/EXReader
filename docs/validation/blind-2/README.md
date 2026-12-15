# Fresh public PDF census

Yinuo Xu · 2026-12-14

## Regression follow-up · 2026-12-15

After publication, the owner authorized targeted work on the entire second census, including the 400 former holdouts. All subsequent results are regression evidence. The split labels below preserve the original selection. The first-pass records remain unchanged.

[Engine c1c1ec978](https://github.com/NoGod3524/EXReader/commit/c1c1ec978c747c6eefe7d446991f6d10fdc9c8bf) completed [all 121 previously incomplete files](regression-121.jsonl), including the 18 former holdouts. It drew and extracted all 6,004 pages at width 640 on three worker lanes with the original 30-second timeout. The slowest file, congress116-0008, took 27.77 seconds for 2,126 pages. The one all-white page, alg-0007 page 26, also returned all-white RGB and empty text in an independent MuPDF check. Completion measures API success. Visual fidelity and text accuracy require separate checks.

The new run counted 182 replacement characters. Two files already contributed 93 to the original count of 54,296. Substituting the new results for those 121 files gives a combined triage list of 54,385 across 137 unique files. This combines two builds. A full rerun is needed for a single-build total.

The Windows Release build passed 605/605 CTest cases. Six targeted comparisons against MuPDF at width 640 had mean absolute differences of 2.83–7.81 per RGB channel on a 0–255 scale. Pages sampled were acl24-0235 p13, acl24-0304 p5, congress116-0008 p90, speech-0022 p4, rieti-0202 p21 and acl24-0139 p15. Dense markers use analytic subpixel coverage and small embedded Type1C text uses quarter-pixel positions on the display bitmap. These changes affect pixels.

The worker now hashes the RGBA rows before freeing the native bitmap and compares every byte for white pages. The previous copying path produced identical digests and white-page results on 30 checks across five documents and two widths. To rerun with the same inputs, place the Release DLL and CMake cache in WORK/native, alongside the original WORK/corpus and WORK/node trees. Use a new output file.

```sh
python -B tools/production_corpus/native_first.py WORK OUT ENGINE_SHA --fresh --all-pages --regression-failures
python -B tools/production_corpus/check_second_regression.py OUT
```

## Original census

The [protocol](PROTOCOL.md) and [2,000 input hashes](manifest.json) were committed at 8c4848167 before EXReader was run. The [original attempts](native-all.jsonl) and [summary](summary.json) retain every selected file. Use [the summary checker](../../../tools/production_corpus/fresh_report.py) on this directory to reproduce the counts. No first-pass outcome was used to change the selection.

| Split | Documents | Complete render and extraction | Observed U+FFFD |
| --- | ---: | ---: | ---: |
| Diagnostic | 1,600 | 1,497 (93.56%) | 51,620 |
| Holdout | 400 | 382 (95.50%) | 2,676 |
| Combined | 2,000 | 1,879 (93.95%) | 54,296 |

Of 40,280 expected pages, 34,738 returned raster data and 34,773 returned text. 94 inputs were rejected at open with an invalid Standard security dictionary error, one timed out, and 26 opened but failed at least one draw. Errors on the latter included invalid font names, work limits, singular stroke matrices and oversized images. Completion is independent of text accuracy. 126 documents returned one or more replacement characters. The count covers only returned text. The seven all-white raster pages require inspection before classification.

All 250 archival issues, 250 financial reports, 200 Office reports, 100 forms and 150 large reports completed. CJK documents accounted for 96 of the 121 incomplete attempts. The CJK group included 186 Japanese papers, eight Korean and six Simplified Chinese publications. Shared report layouts, publishing templates and access limits constrain generalization. 596 candidates were excluded from the final selection. See the manifest for their reasons.

Use only the 1,600 diagnostic documents for targeted work. The initial holdout results remain separate from any later retests. The earlier [zero-replacement regression census](../pdf-text-zero/README.md) measures different documents.
