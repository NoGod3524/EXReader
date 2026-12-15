# Fresh public PDF census

Yinuo Xu · 2026-12-14

The [protocol](PROTOCOL.md) and [2,000 input hashes](manifest.json) were committed at 8c4848167 before EXReader was run. The [original attempts](native-all.jsonl) and [summary](summary.json) retain every selected file. Use [the summary checker](../../../tools/production_corpus/fresh_report.py) on this directory to reproduce the counts. No first-pass outcome was used to change the selection.

| Split | Documents | Complete render and extraction | Observed U+FFFD |
| --- | ---: | ---: | ---: |
| Diagnostic | 1,600 | 1,497 (93.56%) | 51,620 |
| Holdout | 400 | 382 (95.50%) | 2,676 |
| Combined | 2,000 | 1,879 (93.95%) | 54,296 |

Of 40,280 expected pages, 34,738 returned raster data and 34,773 returned text. 94 inputs were rejected at open with an invalid Standard security dictionary error, one timed out, and 26 opened but failed at least one draw. Errors on the latter included invalid font names, work limits, singular stroke matrices and oversized images. Completion is independent of text accuracy. 126 documents returned one or more replacement characters. The count covers only returned text. The seven all-white raster pages require inspection before classification.

All 250 archival issues, 250 financial reports, 200 Office reports, 100 forms and 150 large reports completed. CJK documents accounted for 96 of the 121 incomplete attempts. The CJK group included 186 Japanese papers, eight Korean and six Simplified Chinese publications. Shared report layouts, publishing templates and access limits constrain generalization. 596 candidates were excluded from the final selection. See the manifest for their reasons.

Use only the 1,600 diagnostic documents for targeted work. The initial holdout results remain separate from any later retests. The earlier [zero-replacement regression census](../pdf-text-zero/README.md) measures different documents.
