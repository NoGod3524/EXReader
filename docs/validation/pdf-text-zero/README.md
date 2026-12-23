# PDF text extraction regression census

Yinuo Xu · 2026-12-14

Engine [57cc4a2eb](https://github.com/NoGod3524/EXReader/commit/57cc4a2eb4a63c3840f92a51f0ecf082c31ef305) includes the [Type 3 work](https://github.com/NoGod3524/EXReader/commit/723dcd210). This is a regression set. Previously published holdout results were available during development. The original blind records remain unchanged.

## Coverage

| Stage | Documents | Pages | Documents with U+FFFD | U+FFFD |
| --- | ---: | ---: | ---: | ---: |
| [Earlier census](../pdf-07/final.jsonl) | 2,000 | 36,245 | 313 | 300,504 |
| [Previous text recovery](../pdf-text-recovery/README.md) | 2,000 | 36,245 | 209 | 8,491 |
| Type 3 checkpoint, affected subset only | 209 | 3,814 | 192 | 5,568 |
| Current census | 2,000 | 36,245 | 0 | 0 |

All 2,000 documents completed within the unchanged 30-second per-document limit, using three lanes and a render width of 640 pixels. The three previously timed-out laws completed in 19.82, 17.06 and 22.52 seconds. No segmented result was needed for the current run. Of 3,814 locally compared pages, 714 changed in text extraction.

The [raw run](final.jsonl) records timing and SHA-256 digests. [Verification](verification.json) compares the current page totals and pixel hashes with the earlier census. It checks the 209 affected documents against separate local captures, including their per-page text hashes. The other 1,791 documents retain their previous text hashes. No extracted page text or font programs are included here.

## How to interpret the count

Zero measures occurrences of U+FFFD in this corpus. It does not measure transcription accuracy. Shape matches, symbol assembly and structural inference have different sources of uncertainty.

- The Type 3 pass compares contours or verified stencil profiles. Repeated blank outlines need additional evidence. Numeric plot glyph names and eight-digit glyph IDs can otherwise yield false Unicode, including embedded NULs.
- The [outline index](../../../src/pdf_reviewed_outlines.inc) stores 684 numerical entries for 493 scalars. The labels come from local reference fonts, corroborating Unicode maps and visual review of individual glyphs. FreeType supplies the unscaled outline. The key includes contour count, each point relative to the first, curve tags and contour ends. Advance widths must match. Reused delimiter strokes require a matching slot as well. This is a sparse index. Different font revisions may need additional evidence.
- XY-pic uses separate strokes for the two sides of an arrowhead. The paired shapes share an origin. Their angles yield 287 arrows from 574 fragments. Eight directions approximate the original orientations. MnSymbol extenders inside three complete underbraces were combined. Text ranges and marked-content boundaries are updated during compaction.
- In engineering drawings, 450 invisible Identity-H occurrences of CID 65535 refer to visible paths. The same code denotes different symbols, including center lines, subscripts and angles. The extractor compares the text slots with the following path sequences. A plotter-specific degree sign is interpreted in numeric context.
- **One inferred subscript** occurs in `mit-0066`, PDF page 25, Figure 12.4.3. The embedded program has no character for WinAnsi byte 31. Its ToUnicode entry is U+FFFD and the page shows a missing-glyph box. The opposite column shows the complete sequence λ1, λ2, λ3, λn. Matching row geometry, variables, smaller index glyphs and three agreeing rows support λ1 for the damaged label. The source glyph remains unavailable. The original PDF and the rendered box remain unchanged. The synthetic tests retain the replacement for inconsistent numbering or displaced rows and preserve an explicit alternative mapping.

## Text review

The ordered-run check keeps three exceptions visible. The previous run split valid runs at U+FFFD and whitespace. Correcting adjacent invalid bytes can change those runs.

- `pmlr-0033` page 8 contained 296 embedded NULs in plot labels. The revised text reads “Total number of grad.” and “Average distance to opt” in the corresponding plots. No NUL remains in the affected captures.
- `wsdot-0065` page 2 had incomplete byte sequences mixed with separate polygonal digits. Checking the contours recovered angle labels including 270°, 90°, 180°, 0° and 45°.
- `wsdot-0070` page 1 included UTF-8 in a simple hidden face. Two BOM sequences now decode to U+FEFF. The diameter-like symbol uses the source U+2205. The numeric suffixes agree with the drawn degree signs.

No affected page gained private-use characters. Existing unrelated extraction problems, including wrong but valid Unicode in source maps, can escape this metric.

## Checks

The full Windows CTest suite passed 605 of 605 before the last underbrace change. The rebuilt PDF and ABI selection passed 64 of 64, including the new paired-column controls. The DLL exports all 396 required ABI symbols. The release SHA-256 is in the first record of the raw run.

Run the census with the original manifest and the release library under `WORK/native`. Use a new output path. Keep local text captures outside the repository.

~~~sh
python -B tools/production_corpus/native_first.py WORK WORK/final.jsonl 57cc4a2eb4a63c3840f92a51f0ecf082c31ef305 --all-pages
python -B tools/production_corpus/verify_text_census.py docs/validation/pdf-text-zero
python -B tools/production_corpus/verify_text_census.py docs/validation/pdf-text-zero --before-capture WORK/zbase.jsonl --after-capture WORK/zlatest.jsonl
~~~
