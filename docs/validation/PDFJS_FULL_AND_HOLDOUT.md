# EXReader full-document and blind PDF checks

[Source tables and diagnostics](../../tools/hell_corpus/wild/tables.md) · [Inputs and replay commands](../../tools/hell_corpus/wild/README.md) · [Original blind study](PDFJS_WILD_500.md)

## Raw text recovery

The [paired audit](../../tools/hell_corpus/wild/unicode/README.md) compares raw UTF-8 separately from normalized edit distance. Across all 13,550 pages, replacement characters fell from 12,363 to 968 with the same fallback. NULs fell from 2,110 to 2. All 801 documents without either defect kept their original raw text digest. Sparse ToUnicode entries can now use a known glyph name, including [TeX extension symbols](https://www-archive.mozilla.org/projects/mathml/fonts/encoding/cmex) and the [Adobe Dingbats mapping](https://github.com/adobe-type-tools/agl-aglfn/blob/master/zapfdingbats.txt). Type 3 glyph-index names must agree across the printable entries before the reader recovers ASCII.

With caller-supplied reference fonts, 527 replacements remain on 44 pages in 34 files. For example, a SimHei subset used arbitrary one-byte codes with an empty ToUnicode table. The supplied SimHei face recovered 358 characters from exact matching outlines. Matching is bounded to two reference faces, 16 subsets and 131,072 glyph loads per page. The reader skips ambiguous outlines, including shapes shared by characters from different scripts. It leaves the paint path untouched. Both Native and WASM reproduced the same raw text in all three audit runs.

## Full replay of both cohorts

The [three-engine results](../../tools/hell_corpus/wild/full/README.md) cover every page at 640 pixels wide. The 909-page sample and the 47-page replay of three papers overlapped by six pages. Subtracting those 950 distinct pages from the 6,821-page cohort left 5,871 pages across 354 files.

On the first full pass, EXReader rendered 6,812 pages and completed text extraction in 499 files. The remaining nine pages were in five PDFs. After the image, Type 3, text positioning and path fixes, all three readers completed both the 6,729-page original cohort and the 6,821-page second cohort. This measures completion. The tables report text and visual differences separately. The blind and targeted results below describe the earlier builds.

## Gradient sampling after the holdout repairs

The [integrated reader comparison](../../tools/hell_corpus/wild/speed/reader.md#desktop-changes-since-the-holdout-repairs) revisits the 12 gradients, all 28 vector cases, the CMYK tensor mesh and the constant function. It uses the same files and host as this historical run. The [full timing report](../../tools/hell_corpus/wild/speed/reader.md) also covers Chrome and Firefox.

The [before](../../tools/hell_corpus/wild/gradient-before.json) and [after](../../tools/hell_corpus/wild/gradient-after.json) runs used the same 33 inputs on one Windows host. They compare the engine at `affac94be` with the gradient optimization built on that commit. The JSON records both binary digests. Each file contributes the median of five open-plus-render trials after an untimed capture. Times below are medians across files in milliseconds.

| Selection | Native before → after | WASM before → after | PDF.js before → after |
|:---|---:|---:|---:|
| 6 axial gradients | 15.21 → 10.25 | 20.59 → 9.12 | 3.14 → 3.44 |
| 6 radial gradients | 24.39 → 12.68 | 21.13 → 12.21 | 2.86 → 3.07 |
| All 12 gradients | 22.64 → 10.41 | 21.01 → 11.75 | 2.96 → 3.29 |
| All 28 vector controls | 11.54 → 7.84 | 16.49 → 9.36 | 3.21 → 3.44 |

Opaque RGB gradients reuse the transformed half-pixel offsets for four samples. Nested expanding circles can share the same quadratic coefficients. Near extension boundaries, unstable roots and byte rounding thresholds, the renderer uses the original sampler. Both engines kept all 33 original raster hashes. PDF.js still had the lowest median on these controls.

The Native median improved on all 12 gradients and WASM improved on 11. WASM's `axial-power-ft` measured 116.37 ms during the second run, with 74.18% host CPU use across that file's three readers. Its earlier median was 19.82 ms. A [separate nine-trial check](../../tools/hell_corpus/wild/gradient-repeat.json) measured 7.46 ms with 26.82% CPU use and identical pixels. The table retains the 116.37 ms observation.

The [68 additional checks](../../tests/check_pdf_gradients.py) cover skew, reflection, fractional clips, several shading functions, short axes and concentric circles. The previous WASM build differed from Native on seven pixels in two of these cases. Normalized axis lengths now use the same arithmetic on both platforms. Both builds reproduce the original Native pixels in all 68 cases.

## Follow-up on the three incomplete papers

After these repairs, [the same 500-file sample](../../tools/hell_corpus/wild/holdout/recheck-500.json) completed **909/909 pages** and text extraction in **500/500 files** across all three engines. The 497 previously successful EXReader raster sets and 498 successful text digests stayed identical. Native and WASM agreed on every file. Mean SSIM against PDF.js was 0.9890 and text similarity averaged 99.29%. Normalized text matched exactly on 180 files. This is a post-repair measurement.

The [separate replay](../../tools/hell_corpus/wild/holdout/full-3.json) covered every page in each of the three papers. All 47 pages rendered and returned text on Native, WASM and PDF.js. Native and WASM produced identical hashes. The [blind results](../../tools/hell_corpus/wild/holdout/blind-500.json) below still refer to the earlier build.

| ACL 2023 paper | Pages | SSIM | Text similarity | Change |
|:---|---:|---:|---:|:---|
| 567 | 15/15 | 0.9937 | 99.89% | Reduce the large RGB image and gray soft mask in bands for small display previews. |
| 843 | 17/17 | 0.9955 | 99.92% | Select Cambria Math in the embedded collection. Map two glyphs directly and five script alternates through the font's OpenType table. |
| 528 | 15/15 | 0.9961 | 99.92% | Normalize vertical bounds for an axis-aligned, vertically reflected Type 3 font. |

The page 1 math test recovered all seven characters in the affected mapping without inserting replacement characters on that page. Other pages can still contain replacements. The image fix preserves the full-resolution extraction limit and restricts the larger display path to small previews. [Reproduction instructions](../../tools/hell_corpus/wild/README.md#after-the-blind-run) cover both the targeted replay and the sample recheck.

## What the build used for the blind run completed

| Test | Native and WASM, each | PDF.js 6.5.438 | EXReader mean SSIM | Mean text similarity |
|:---|:---|:---|---:|---:|
| Original 500, every page | 500 files, 6,729/6,729 pages | 500 files, 6,729 pages | 0.9889 | 99.35% |
| New 500, sampled pages | 497 files, 906/909 pages | 500 files, 909/909 pages | 0.9889 | 99.29% |

The first cohort informed repairs. The second used the same five sources and a disjoint set of PDF hashes. Neither run measures speed. The binaries, reference archive and benchmark code were the same across these two checks. Run metadata identifies the base revision and the exact binary hashes.

All three engines rendered every page of the first cohort and returned text for every page with zero timeouts or unexpected exits. Native and WASM matched each other on all 500 raster and normalized text hashes. The same two pages were white in all three engines, pages 2 and 30 of IRS form `f656bsp`. Text matched PDF.js exactly in 101 of the 500 files.

### What failed on unseen files

All three readers opened the 500 held-out documents. EXReader completed text extraction on 498 and PDF.js on 500. Native and WASM agreed on 497 complete raster sets and 498 complete text sets. For 179 of the 498, normalized text also matched PDF.js exactly. Every reader finished without a timeout or unexpected exit.

All three incomplete renders occurred on page 1 of ACL 2023 papers. Their middle pages rendered. The [original results](../../tools/hell_corpus/wild/holdout/blind-500.json) retain the failures.

| Paper | Observation | Effect |
|:---|:---|:---|
| [567](https://aclanthology.org/2023.acl-long.567.pdf) | Image `/Im1` is 7,566 × 5,200 pixels, above the 33,554,432-pixel display limit. | Rendering failed. Both text targets matched PDF.js. |
| [843](https://aclanthology.org/2023.acl-long.843.pdf) | Cambria Math resource `/FT14` maps seven codes to a lone UTF-16 high surrogate `D835`. | Rendering and text extraction failed. |
| [528](https://aclanthology.org/2023.acl-long.528.pdf) | Type 3 resource `/F15` has a reversed vertical bounding box `[33 22 758 -705]` and a negative vertical scale. | Rendering and text extraction failed. |

[Selection](../../tools/hell_corpus/wild/holdout/manifest.json) took 100 more files per source in the pre-existing seeded order, excluding the first 500 URLs and all earlier content digests, including the 472-file suite. Three candidates exceeded 8 MiB before engine evaluation. The 500 selected files contain 6,821 pages. Sampling page 1 and the zero-based index `floor(page_count / 2)` once each produced 909 targets. The 5,912 unmeasured pages remain outside this result.

The inputs share publishers and templates with the first study. In the 100 older ACL scans, EXReader rendered all 199 targets but no complete normalized text string matched PDF.js. Average text similarity was 97.45% there. A successful extraction can still have errors in spacing, order or individual characters.

## How the first cohort changed

1. The [text audit before repair](../../tools/hell_corpus/wild/text-before.json) found 25 failed pages in 19 files. The reader can now disambiguate a simple font's placeholder and real mapping, use an embedded Type 1 charmap when the font omits a base encoding, and recover isolated surrogates when an identity-mapped embedded font identifies a supplementary character. All [25 targeted pages](../../tools/hell_corpus/wild/text-pages-after.json) rendered and returned text in each engine.
2. The [first complete sweep](../../tools/hell_corpus/wild/all-6729.json) found 22 more render failures in 16 PDFs outside the earlier 906-page check. Group color spaces, clipped path work, preview caching, image padding, matching JPEG transforms and a Pattern array alias accounted for the failures. The [targeted replay](../../tools/hell_corpus/wild/fixed-16.json) covered all 409 pages in those 16 PDFs. The final sweep ran all 500 again.
3. Native's [last text audit](../../tools/hell_corpus/wild/text-audit.json) counted 6,398 U+FFFD characters on 463 pages of 100 ACL papers, down from 78,976 across 501 successfully extracted pages. In court opinion `594us1r53_0pm1` alone the count fell from 72,642 to zero across 89,167 characters. Earlier failed pages had no counts. These totals cannot measure incorrect characters that happen to be valid Unicode.

Between the first full sweep and the [final run](../../tools/hell_corpus/wild/final-6729.json), all 500 EXReader text hashes held. Of the 484 originally complete raster sets, 482 stayed identical. The other two, ACL 2023 papers 761 and 165, both improved slightly in SSIM. Every PDF.js text and raster hash stayed the same.

## Rendering cost and reader features

The [33 controlled files](../../tools/hell_corpus/wild/tables.md#gradient-controls) isolate the gradient changes before the reader feature work. They include 28 vector tests, four shading examples and one font control. The median of the vector tests went from 20.04 to 13.22 ms on Native and 18.04 to 15.01 ms on WASM. PDF.js measured 3.52 ms in the second run. Five timed trials per file followed an untimed capture. The reference also varied between runs, so the timings describe this host and selection only.

- A single regular affine CMYK patch uses display-density sampling with a 256-texel floor. For `shading-mesh7-cmyk`, Native went from 278.32 to 38.57 ms and WASM from 307.25 to 46.37 ms. PDF.js measured 6.91 ms. This was the only changed EXReader raster in the 33 controls. Its SSIM rose from 0.97086352 to 0.97086837.
- Function shadings batch color conversion. Ordinary RGB axial and radial gradients share a four-sample lookup path. Degenerate cases retain the general solver.
- With [12 supplied Latin faces](../../tools/hell_corpus/wild/host-fonts.json), Times Bold Italic rose from 0.8941 to 0.9998 SSIM. The test used the reference bundle's fonts as host inputs. The public-file checks still used just Liberation Sans. The SDK ships no additional font programs.
- [Layer overrides](../../wasm/README.md#font-families-and-optional-content) affect subsequent page and tile paints and clear on reopen. Extracted text includes hidden layers. The reader supports the four membership policies and leaves visibility expressions unsupported. Signature snapshots expose structure only.
- The [truncation controls](../../tools/hell_corpus/wild/recovery.json) returned identical normalized text in all three engines. `flate-tail-2` retained 25 characters. `flate-tail-6` recovered a 12-character prefix. A malformed complete stream or a bad checksum still fails in the [negative controls](../../tests/test_pdf_content_reads.py).

## Interpretation

The headless runs rendered opaque pages at 640 pixels wide. Some oversized Flate previews use a box filter capped at 2,048 pixels on the long side, so these results do not establish high-zoom fidelity. PDF.js is a comparison reference. SSIM and RGB error average the pages of each fully paired file before averaging files. Text comparison uses NFC, collapsed whitespace and page-bounded edit distance on complete nonempty pairs. [Offline tests](../../tests/check_wild_corpus.py) recompute the denominators, source membership, measurements and published tables from local evidence. The downloaded PDFs stay outside version control.
