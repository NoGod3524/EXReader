# Scan previews, Standard 14 fonts and colour groups

## Archived papers

Mean SSIM rose from **0.9691 to 0.9902**. All 1,404 per-page scores increased. Mean absolute RGB error fell from 5.38 to 2.93 levels on a 0–255 scale, a 45.6% reduction. These scores measure agreement with PDF.js. The analytic coverage test below checks preservation of fine lines independently.

The [scan comparison](area-scans.json) includes all 1,404 pages of the 200 ACL archive documents in the two frozen cohorts. The [first](first.json) and [second](second.json) all-page runs supply the earlier scores and PDF.js raster hashes. The replay checks the same file digests, dimensions, page counts and PDF.js output. It requires Native and WASM to agree on the complete RGBA digest of every document. Scores weight pages equally within each document, then documents equally. These are visual comparisons at 640 pixels wide.

An overview can show a full 2,550 × 3,300 page in fewer than 640 × 830 pixels. Four point samples per pixel can miss a thin vertical stem or a horizontal rule. The new path integrates the area of black and white pixels directly from packed rows. It allocates a row of sums and the small result instead of expanding the entire scan into RGBA. Each axis must shrink by at least 1.5×. The preview must fit within 1,024 pixels per edge. Both edges round to the nearest device boundary, so integer tile offsets retain the same sample grid.

The optimization applies to unmasked one-bit DeviceGray images with standard or inverted samples and axis-aligned placement, including reflections and quarter turns. Interpolated images, custom colour transforms, stencils, shear and full-resolution output keep the existing path. [Native tests](../../../../tests/test_pdf_content_reads.py) calculate source and destination overlaps independently, including odd dimensions and nonzero row padding. [Web tests](../../../../tests/test_wasm_reader.mjs) reuse the same object at different sizes, zoom in on a tile and return to the overview.

## Viewer fonts

The [14-face comparison](standard-fonts.json) checks each font against PDF.js on the same generated page with a single general fallback and then with the complete local set. All 14 pages matched between Native and WASM. Thirteen page scores increased. Regular Helvetica retained its original fallback. For these four pages the SSIM scores were

| Face | One fallback | Full set |
| --- | ---: | ---: |
| Helvetica Bold Oblique | 0.90570 | 0.98987 |
| Times Bold Italic | 0.89412 | 0.99979 |
| Symbol | 0.92870 | 0.99957 |
| ZapfDingbats | 0.95965 | 0.99960 |

The [reader and comparison workers](../../../../showcase/fonts.mjs) and [native workbench](../../../../showcase/native.py) load the same licensed assets before timing. No system font search is required. Historical benchmarks and the public scan comparison still use the single fallback. Applications using the SDK choose their own faces.

## Colour and transparency

[ISO 32000-1](https://opensource.adobe.com/dc-acrobat-sdk-docs/standards/pdfstandards/pdf/PDF32000_2008.pdf) §8.6.5.6 describes device-colour substitution. The reader resolves `DefaultGray`, `DefaultRGB` and `DefaultCMYK` in the current resources for paths, text, images and underlying colour spaces. Device samples keep their original values before range clamping. A soft-mask image supplies coverage independently of a page's grey profile (§11.6.5.3, Table 145).

The [ICC tests](../../../../tests/test_pdf_color.c) construct linear RGB, linear grey and four-input CMYK profiles. The [page tests](../../../../tests/test_pdf_content_reads.py) compare explicit and implicit colour spaces and draw a cached image inside and outside a Form with its own default. Page groups retain their knockout flag. Isolated DeviceGray and DeviceCMYK groups can be nested in either order. Non-isolated groups must keep their parent's space. The viewer still uses display RGB for accepted isolated ICC RGB groups. General profile-defined blending and document OutputIntents remain outside this change.

## Replay

Use the [public study setup](../README.md) with both cohorts and the pinned Node dependencies. The scan run performs untimed captures. The final command only reads saved evidence.

```powershell
python -B tools/hell_corpus/wild_scans.py --library build/rel/libexreader.dll --out build/wild/area-scans.json
python -B tools/hell_corpus/wild_fonts.py --library build/rel/libexreader.dll --symbols --out build/wild/standard-fonts.json
python -B tests/check_wild_corpus.py
```
