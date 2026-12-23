# PDF compatibility follow-up for the 16 incomplete documents

Yinuo Xu · 2026-12-14

The [previous census](../pdf-23/final.jsonl) completed 1,984 of 2,000 files. Development used the nine outstanding diagnostic documents. Seven holdout failures were reserved for the all-page run. This is a regression check on a previously measured corpus.

## Review decisions

DeepSeek Harness proposed evicting least-recently-used fonts. Review identified lifetime dependencies in graphics state, deferred glyphs, paint faces and text recovery. The integrated change keeps cached fonts alive and reuses identical TrueType subsets. On the failing MIT page, 139 font dictionaries included many duplicates with separate but identical ToUnicode streams. The bounded comparison checks dictionary keys in order, short scalar values, singleton integer arrays, reference identities and decoded ToUnicode bytes. Tests cover 129 equivalent fonts and 129 different widths. The 128-entry limit remains enforced.

The renderer uses an isolated four-channel ICC Form’s explicit DeviceCMYK alternate for group compositing. This is an approximation for embedded print profiles. A nonisolated knockout Form declaring CMYK over an RGB backdrop inherits RGB. Isolated ICC RGB soft masks now use the same profile validation as other groups.

A large rectangle that completely encloses an active Form clip has no further effect when the transform is unchanged and the next operations are W or W* followed by n. The regression test retains the original Form boundary and checks that oversized painted or partially covering paths remain errors.

## Reference check

Ten previously incomplete diagnostic pages rendered at 640 × 829. The reference used PyMuPDF 1.28.2 at 640 px width. MAE is the mean absolute difference across RGB channels and pixels on a 0–255 scale. This measures differences from another renderer. Thin strokes, glyph selection and profile accuracy still need independent review.

| Document | Page | RGB MAE |
| --- | ---: | ---: |
| mit-0004 | 11 | 1.85 |
| mit-0004 | 24 | 1.66 |
| mit-0040 | 12 | 2.20 |
| mit-0040 | 14 | 2.71 |
| mit-0040 | 27 | 2.32 |
| mit-0040 | 30 | 1.13 |
| mit-0040 | 32 | 0.86 |
| pmlr-0178 | 6 | 4.99 |
| pmlr-0178 | 13 | 3.67 |
| pmlr-0270 | 22 | 3.54 |

## Reproduction

Use the [environment instructions](../pdf-351/README.md) with engine commit 75d15f914 and a new output path. The comparison uses the checked-in run.

~~~sh
python -B tools/production_corpus/native_first.py WORK NEW.jsonl 75d15f914f0322f6064c325a596d09a2796f41e6 --all-pages
python -B tools/production_corpus/compare_all_pages.py docs/validation/pdf-16/final.jsonl --baseline docs/validation/pdf-23/final.jsonl
~~~

Native previews at 640 px, three lanes and 30 seconds per file. Local tests overlapped the run. These timings cannot establish performance.

## Acceptance

[Full census](final.jsonl) · [Comparison with the prior run](comparison.json)

| Split | Previously incomplete | Recovered | Still incomplete |
| --- | ---: | ---: | ---: |
| Diagnostic | 9 | 4 | 5 |
| Holdout | 7 | 1 | 6 |
| Total | 16 | 5 | 11 |

1,989 of 2,000 files rendered completely. All 1,984 previously complete documents retained their raster and text hashes. No file lost successful draw or text calls. Draws rose from 36,203 to 36,214 of 36,245. Text calls rose from 36,239 to 36,240. U+FFFD counts remained at 300,504. All 605 local tests passed and all 396 frozen ABI exports were present.

The remaining 11 files account for 31 missing draws. Two first errors concern decompression work and two concern unsupported stream filters or parameters. Other first errors include an unknown composite encoding, raster and paint work, content operations, decoded stream cache, image samples and integer range.
