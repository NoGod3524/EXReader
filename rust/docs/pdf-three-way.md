# Three-engine PDF comparison

[Replay tool](../../tools/hell_corpus/wild_three.py) · [First 500 files](../../tools/hell_corpus/wild/manifest.json) · [Second 500 files](../../tools/hell_corpus/wild/holdout/manifest.json) · [Synthetic fixtures](pdf-compatibility.md)

The replay checks all 13,550 pages in the two disjoint public cohorts. Each has
100 documents from each of five sources. The full replay deliberately discards
the old page sampling lists. The manifests still fix the page counts, byte
lengths and SHA-256 digests. The harness rejects a replacement edition even if
the URL still works. A changed IRS revision has a [frozen source](https://www.irs.gov/pub/irs-prior/f8882--2017.pdf)
with the original digest.

## Results

Full replay on 2026-12-31, Windows x64, width 640, two parallel jobs. The
native library is the pinned build of `51116ec0d`. Every engine opened,
rendered and extracted all 1,000 documents without an error.

| Pair | Identical text, pages | Character similarity | Identical pixels, pages | Mean page SSIM | Lowest page SSIM |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rust and native | 13,545 of 13,550 | 0.99999949 | 2,217 | 0.999975 | 0.9859 |
| Native and PDF.js | 5,808 | 0.995749 | 4 | 0.991324 | 0.8906 |
| Rust and PDF.js | 5,807 | 0.995749 | 4 | 0.991306 | 0.8917 |

Text identity is after the normalization described below. Rust and native
also agree on the raw UTF-8 of the same 13,545 pages. Most PDF.js differences
(6,761 pages) are in spacing only.

| Median per document | Native | Rust | PDF.js |
| --- | ---: | ---: | ---: |
| Open, ms | 0.62 | 1.30 | 51.3 |
| Open and first page, ms | 13.0 | 39.4 | 236.7 |
| All render calls, ms | 93.2 | 320.5 | 778.2 |
| Peak memory, MiB | 36.8 | 39.9 | 155.9 |

These are single cold passes with two jobs competing for the processor. They
show the order of magnitude, not a fine comparison.

Differences between Rust and native in that replay:

* Text on five pages, 19 edits in total. `acl-long.212` page 3, `acl-long.357`
  page 4 and `acl-long.803` page 5 have 16 characters that only native
  identifies. `acl-long.831` page 8 and `irs/f940` page 2 differ in spacing.
* 11,333 pages are not pixel-identical. They differ in 0.1% of all pixels,
  with a mean absolute error of 0.0036 on the 0–255 scale.
* Rust takes about three times as long as native to render a document.

### Changes since the replay

The tables above describe commit `a1a3060bc`. Later changes were compared with
that commit by [the paired benchmark](../../tools/hell_corpus/ab_library.py) on
all 1,000 documents, 2027-01-01. Every pixel is identical. The text differs only
in the three papers above, where Rust now identifies all 16 characters: a slash
of a TeX extension font, and Cambria Math letters whose map holds half of a
surrogate pair. The comparison with native and PDF.js has not been repeated.

| Rust, all documents | `a1a3060bc` | Current | Median ratio |
| --- | ---: | ---: | ---: |
| First pages, s | 40.1 | 38.8 | 0.96 |
| All render calls, s | 404.9 | 376.3 | 0.92 |
| Text, s | 77.5 | 76.3 | 0.98 |

Pages of a document now share glyph masks and font checks, a page keeps the
outlines of all its fonts, and hidden text behind a scan builds no outlines.

All 200 IRS forms have the same XFA values, field count and layout snapshot in
both libraries (34,561 fields, no errors).

## Measurements

* Each document runs in three separate processes. The six orderings rotate
  across inputs. The EXReader libraries use the same C ABI, ICC support and
  Liberation Sans fallback. PDF.js 6.5.438 uses the bundled archive, its own
  resources and the Node canvas backend. The default width is 640 pixels.
* Output is opaque RGBA on white. The parent validates each image before
  consuming it and discards the raw files after comparing one document.
  Image identity requires the same dimensions and all bytes. For differences
  the report counts affected pixels, mean absolute RGB error on a 0–255 scale
  and luminance SSIM over 8 × 8 windows. A missing or differently sized page
  contributes to coverage counts separately. `ssim` weights each complete
  document equally. `page_ssim` weights every comparable page equally.
* The raw UTF-8 comparison hashes each page independently. The second check
  uses NFC and folds runs of whitespace to one space. The edit distance counts
  Unicode code points within each page. The report splits out spacing-only
  differences, entirely blank rendered pages and empty text. Agreement between
  two engines alone cannot establish the correct reading order or appearance.
* The timer covers document open and bitmap export. `first_ms` includes the
  open and first render. `render_ms` sums only the render calls of one document.
  Process startup, hashing, writing captures and text extraction are outside
  both. Values are medians of one cold pass per successfully rendered document.
  Use repeated, paired runs for fine-grained speed comparisons.

## Reproduction

From a Windows x64 checkout use Python with NumPy, Requests and optionally
RapidFuzz. Set `EXR_NATIVE` and `EXR_RUST` to two built release libraries.
For a source build, put both builds and the replay inside the same guarded
command. The Windows guard manages the Cargo target, captures and downloads.

```powershell
$replay = {
    $q = $env:EXR_QA_DIR
    $js = Join-Path $q node
    $env:npm_config_cache = Join-Path $q npm-cache
    npm.cmd install --prefix $js --ignore-scripts --no-bin-links --no-audit --no-fund --no-package-lock @napi-rs/canvas@1.0.13 node-win-x64@26.15.1
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    python -B tools/hell_corpus/wild_three.py --work $q --runtime $js `
        --native $env:EXR_NATIVE --rust $env:EXR_RUST --fetch --resume `
        --jobs 2 --timeout 480 --output "$q/full.json" `
        --receipt "$env:EXR_REPORT_DIR/three.json"
    exit $LASTEXITCODE
}
python -I -B tools/exr_guard.py run --agent three -- pwsh -NoProfile -Command $replay.ToString()
```

`--resume` only reuses temporary checkpoints with matching SDK hashes,
renderer scripts, manifests, runtime and selection. The detailed JSON stays
inside the run. The compact receipt keeps the engine, pair, cohort and source
totals. The test parameters also support a separate `--focus` file. For
example, put `{"acl-modern/2023.acl-long.405":[14]}` in a JSON file inside
the run and add `--focus <path> --width 6000 --region 2360 1523 1279 1197`
to reproduce a [large-image control](../../tools/hell_corpus/wild/zoom.md).
Page labels are one-based. The region uses device pixels at the target width.

To check a change against an earlier build, compare the two libraries without
the JavaScript runtime. The second form needs only the restored PDFs. It lists
every document whose pixels or text changed.

```powershell
python -B tools/hell_corpus/ab_library.py $old $new paper.pdf form.pdf --rounds 7
python -B tools/hell_corpus/ab_library.py $old $new --corpus $env:EXR_QA_DIR
```

For a separate interactive-form check, run
[the XFA audit](../../tools/hell_corpus/wild_layout.py) inside the same run.
Use `--work` and `--runtime` as above, `--library` for the Rust DLL,
`--reference` for the native DLL, `--web-sdk` for the built Rust package
containing `pdf.mjs`, and `--out` for a temporary JSON file. This audit adds
pypdf, playwright-core and a local Chromium executable (`CHROME`). The browser
serves the pinned PDF.js archive and inputs locally with XFA enabled. It
compares pagination and control counts on pure XFA forms. Hybrid widgets
are checked against the template paths and page rectangles in the PDF.
