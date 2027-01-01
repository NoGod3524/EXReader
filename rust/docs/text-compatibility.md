# Text Shaping, BiDi, Font Formats, and Hyphenation Compatibility

This note documents the behavior and verification results for the text segmentation, Unicode 17 BiDi, OpenType shaping, variable/color/SVG/WOFF font loading, and hyphenation layers in `exreader-reflow` (`src/text.rs`, `src/text/`, `src/render/{colr,svg}.rs`) and `exreader-abi` (`src/{fonts,hyphen}.rs`).

## Implemented behaviors and contracts

- **WOFF 1.0 host font loading (`exreader-reflow/src/text/woff.rs`, `FontSet::create*`, `exr_font_open`)**:
  - Validates WOFF 1.0 headers, directory bounds, 4-byte alignment, and declared `totalSfntSize` against the active font byte budget (`EXR_LIMIT` before decompression when oversized, `EXR_FONT` when malformed or mismatched).
  - Decompresses zlib-compressed SFNT tables with bounded output length into a canonical SFNT container so shaping, metrics, outlines, and rasterization match the source TrueType/OpenType face identically.

- **Unicode 17 text boundaries and BiDi (`exreader-reflow/src/text.rs`, `src/text/linebreak.rs`, `exreader-abi/src/fonts.rs`)**:
  - `exr_text_analyze` and `exr_bidi_analyze` reject `NULL` text pointers with `EXR_ARGUMENT` (including `(NULL, 0)`), enforce `Limits::MAX_TEXT` (`EXR_LIMIT`) and UTF-8 validation (`EXR_ENCODING`), while `exr_shape` continues to accept `(NULL, 0)` as an empty run.
  - `BidiAnalysis` and `bidi_mirror` use `icu_properties` (Unicode 17 `BidiClass` and `BidiMirroringGlyph` / `BidiPairedBracketType`) via a `unicode_bidi::BidiDataSource` adapter, covering Unicode 17 `@missing` unassigned ranges, UAX #9 paired bracket canonical equivalences (`U+2329`/`U+232A`), X9 control removal, and non-mutating line-slice L1/L2 reordering.
  - UAX #29 extended grapheme clusters and UAX #14 default line breaking pass the full Unicode 17 `GraphemeBreakTest.txt` (766 cases) and `LineBreakTest.txt` (19,338 cases) conformance suites.

- **OpenType shaping and variations** (`src/text/opentype.rs`, `src/text/shaping.rs`, `src/text/variation.rs`)
  - The direct lookup path applies the selected script's features or the `DFLT` fallback to the supplied scalar sequence. It handles substitution before attachment, respects lookup order, and preserves the UTF-8 spans of ligatures, combining marks and default-ignorable controls. RTL cursive attachment uses the final advances. The public font source retains the original SFNT or TTC bytes.
  - Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil, Telugu, Kannada and Malayalam use per-syllable substitution. The consonant and virama probes in `src/text/opentype/indic.rs` consult the active GSUB lookups, including contextual lookups. The legacy and modern script tags select their own feature order. Khmer and Myanmar share the bounded syllable machinery and use their own sign ordering in `indic/southeast.rs`.
  - A run can select one script and contain a vowel sign from another. `indic/side.rs` follows the Unicode 17 position of the sign, including when the font lacks that glyph. The selected script determines how that position affects the order of the syllable.
  - Script selection also covers Lao, Thai, Tibetan, Sinhala, Hangul and supplementary scripts. Scripts outside the direct path use HarfRust. The fallback applies the script feature filters, corrects horizontal GPOS vertical adjustments and converts visual positions to logical cluster offsets. `src/text/kerning.rs` handles legacy pairs.
  - Synthetic styles and vertical layout preserve fractional pen movement within a cluster. A negative component advance can move the following mark left even when the whole cluster advances to the right.
  - **OpenType `FeatureVariations` (`text/variation.rs`)**:
    - Validates `GDEF` `ItemVariationStore`, `GSUB`/`GPOS` `FeatureVariations`, and GPOS `VariationIndex` references (`EXR_FONT` on malformed offsets, out-of-range axes/indices, or inverted ranges).
    - Compacts out `FeatureVariationRecord` entries containing unknown `Condition` formats (`!= 1`) so later matching records take effect per OpenType specification, and bakes matched `FeatureTableSubstitution` records when all variation coordinates are at default (`0`) so `NULL` ConditionSets apply unconditionally.
  - The interpreter prepares TrueType control values at full 16.16 scale before grid fitting. Its bounded correction applies only to entries whose 26.6 result would differ after truncating the scale. The size probe and the outline renderer use the same preparation. Tests cover the Noto Sans dash at 17.5 px and variable-font control values.
  - For a variable TrueType face with one non-default axis, the renderer can supply 16.16 shared-tuple weights directly to the outline loader. This preserves the precision of the `fvar` and `avar` mapping. Layout and the program's own 2.14 coordinates stay unchanged. A glyph that cannot take the direct path can still use the regular scaler.
  - Diagonal projection and freedom vectors use the FreeType 2.15 movement calculation. The renderer inspects font programs and individual glyphs, including components. The interpreter shares setup by face and size. Each glyph gets a work limit covering instructions, skipped code and operations across many points.
  - Automatic fitting checks nearby serif edges against intervening edges. The correction applies only when replaying the original hint plan reproduces the drawn outline. `compare_glyphs.py --font-dir` selects affected glyphs by Unicode, including Cyrillic К in Haettenschweiler and Latin M in SimSun ExtG.
  - The default feature cache and edit pager are exercised separately. The layout tests also cover reuse across edits to a line containing reordered marks.
  - **Cache statistics (`exr_font_cache_stats_get`)**: Preserves `struct_size` when validating and rejecting null font handles so subsequent calls with the same struct succeed.

- **Color and SVG fonts (`exreader-reflow/src/text/strikes.rs`, `src/render/colr.rs`, `src/render/svg.rs`)**:
  - `sbix` bitmap glyphs compute outline origin bounds from unscaled outline contours (`Size::unscaled()`) in double precision matching `FT_Outline_Get_CBox`, treat zero-contour `glyf` entries as empty origins, detect `dupe` cycles (`EXR_FONT`), and enforce the 16-level `dupe` depth cap (`EXR_LIMIT`).
  - `COLR` v1 checks root paint validity on v1+ tables in `color_info_with_control` (`EXR_FONT` for unknown root paint formats without regressing COLR v0 tables). Before drawing, `src/render/colr/validate.rs` validates raw `ColorLine`/`VarColorLine` stop counts (`<= 256`, `EXR_LIMIT`), stop monotonicity/bounds (`[0.0, 1.0]`, `EXR_FONT`), extend modes, composite modes (`EXR_UNSUPPORTED`), and paint cycles (`EXR_FONT`) vs. depth limits (`EXR_LIMIT`).
  - A COLR v0 glyph can reference at most 256 layers. A COLR v1 paint path can contain 64 nodes and 16 nested glyphs, counting the root. Siblings reuse the depth budget. For a linear gradient, either `p1` or `p2` may be the origin. When both points are known to be the origin at the selected coordinates, validation returns `EXR_FONT`. The renderer preserves repeated stop offsets.
  - OpenType SVG coverage validates the directory once per face and locates a glyph by binary search. The table limit is 8 MiB, with at most 4,096 ordered, non-overlapping ranges and 4 MiB per document. Painting limits the XML tree to 65,536 nodes. Percentage and whitespace-padded opacity attributes are converted to decimals before rendering.
  - A glyph smaller than 1/64 pixel contributes no ink. Plain outline cache entries use the 26.6 character size. Embedded strikes and color glyphs retain their full scale for placement and sampling.
  - Bitmap-only glyphs without a strike and invalid COLR clip boxes return `EXR_FONT`. A root COLR box selects outward-rounded surface bounds. The surface is placed once on the page pixel grid. Embedded bitmap strikes keep their fractional origin and scale.
  - SVG paths and COLR glyph clips share the scan converter used by PDF paths. It integrates horizontal spans on four subpixel rows. Page ink uses truncating byte alpha before source-over for both gray and RGBA output.

- **Hyphenation (`exreader-reflow/src/text.rs`, `src/text/patterns.rs`, `exreader-abi/src/hyphen.rs`)**:
  - Full Liang pattern dictionaries, case-preservation policies, discretionary replacements, and built-in English (`en-US`) patterns with language gating and joiner guards.

## Verification

Run the following commands inside a managed verification script. The guard supplies the build, scratch and report directories. For the Rust tests, change to the `rust/` directory first.

```powershell
cargo test --locked -p exreader-reflow --test script_reference --test text_shaping_compat --test unicode_text_tests --test color_font_tests --test hyphen_builtin_tests --test hyphen_patterns_tests --test font_manager_tests
cargo test --locked -p exreader-reflow --lib text::
cargo test --locked -p exreader-abi --test font_abi
cargo clippy --locked -p exreader-reflow -p exreader-abi --no-deps --all-targets -- -D warnings
cargo build --locked -p exreader-abi
```

### Rust regressions (Windows x64 MSVC)

- `unicode_text_tests` checks all 861,948 cases of the Unicode 17 `BidiTest.txt` and `BidiCharacterTest.txt`.
- `script_reference` compares glyphs, clusters, advances and offsets with the HarfBuzz 14.6.0 table of `test_wp7_scripts` for Bengali, Tamil, Telugu, Kannada, Malayalam, Thai, Khmer and Myanmar. All 800 cases match.
- `color_font_tests` includes damaged COLR v1 color lines, child offsets, cycles, composite modes, nested glyph and paint limits, and coincident gradient stops.

### Paired SDK comparisons

Use the same two release libraries and a new output name for each check. The commands below run from the repository root inside the guard. `$ref` and `$new` are absolute paths to the native and Rust SDKs.

```powershell
$tools = 'rust/crates/exreader-abi/tools'
$shared = @('--reference', $ref, '--candidate', $new)
python -I -B "$tools/compare_shaping.py" @shared --output "$env:EXR_QA_DIR/shaping.json"
python -I -B "$tools/compare_shaping.py" @shared --font-dir "$env:WINDIR/Fonts" --output "$env:EXR_QA_DIR/local-shaping.json"
python -I -B "$tools/compare_glyphs.py" @shared --output "$env:EXR_QA_DIR/glyphs.json"
python -I -B "$tools/compare_glyphs.py" @shared --font-dir "$env:WINDIR/Fonts" --output "$env:EXR_QA_DIR/local-glyphs.json"
python -I -B "$tools/benchmark_text_render.py" @shared --runs 7 --repeats 3 --output "$env:EXR_QA_DIR/text-ms.json"
python -I -B "$tools/benchmark_text_render.py" @shared --font-dir "$env:WINDIR/Fonts" --runs 7 --repeats 3 --output "$env:EXR_QA_DIR/local-text-ms.json"
python -I -B "$tools/benchmark_text_render.py" @shared --font-dir "$env:WINDIR/Fonts" --variable --runs 7 --repeats 3 --output "$env:EXR_QA_DIR/variable-ms.json"
```

`compare_shaping.py` checks status, cluster byte boundaries, glyph IDs and flags exactly. Each advance and offset can differ by at most 0.002 pixels. The report lists missing local faces and the hashes of the faces actually used. Compare reports with the same fonts, seeds and sample counts. Use `--seed`, `--southeast-seed` and `--samples` for a second deterministic corpus.

`compare_glyphs.py` bypasses shaping by positioning each fixture glyph at seven combinations of size, origin, orientation, opacity and output format. It checks the status and every returned pixel. A one-byte difference fails this check. An agreed error is reported separately from a successful render.

With `--font-dir`, the reference shaper selects glyph IDs from short passages in the available system fonts. Both renderers receive those IDs. Additional monochrome cases exercise synthetic bold, italic and vertical forms. The report records the exact IDs, views, font hashes and skipped files for each run.

`benchmark_text_render.py` opens a fresh layout for each trial and times only the first and repeated paints. It checks each RGBA frame, rejects blank or unstable output and reports speed ratios only for identical pages. The default two Latin samples use the bundled Noto face. Each sample is painted in normal, bold italic and blue text. With `--font-dir`, six more samples exercise Chinese, Japanese, Korean and Khmer text when those faces are available.

The timing tool discards one warm-up, then alternates the library order. With `--variable`, it selects Noto Sans SC, Noto Serif SC and Sitka from the supplied directory. Runs of 1, 16 and 64 distinct characters separate setup cost from the cost of fitting additional glyphs. The Chinese fonts use their default axis and three weights around 560. Sitka uses its default and four weights from 540 to 560.

### Windows x64 release comparison

The native SDK built at `a371a019e` and the Rust port used the same font files.
The SHA-256 prefixes of the two DLLs were `0a82a8e044bc` and `4c57a8e025d2`.
MSVC built all 164 unmodified C clients and all 249 scenarios passed,
including `test_wp7_scripts`, `test_shaping`, `test_font_color_v1`,
hyphenation and vertical layout. On a loaded machine an earlier run
exceeded the incremental reflow time limit. With less CPU contention,
the slowest edit across the 200- and 1,000-paragraph cases took 3.96%
of a full layout, below the 10% limit.

| Check | Matches | Matching rejections |
| --- | ---: | ---: |
| Shaping with bundled fonts | 12,967 | 0 |
| Shaping with bundled and Windows fonts | 32,168 | 0 |
| Second shaping run with 1,500 samples | 76,718 | 0 |
| Positioned glyphs with bundled fonts | 3,346 | 322 |
| Positioned glyphs with bundled and Windows fonts | 17,083 | 322 |

Read each row independently. The Windows runs include the bundled cases.
Neither local shaping run skipped a font. For the second run add
`--seed 17037 --southeast-seed 54211 --samples 1500` to the command with
`--font-dir`. The position tolerance remains 0.002 pixels. Comparable glyph
images must agree byte for byte.

Positioned glyph rendering honors explicit `EXR_GLYPH_BOLD` and
`EXR_GLYPH_ITALIC` flags directly (including on natively bold/italic faces and
monochrome or COLR v0 outlines inside color faces such as `seguiemj.ttf`),
matching native `src/raster.c`, while CSS reflow layout continues to mask those
flags against the chosen face's native style via `synthetic_style`.

An additional Windows sweep sampled 385 faces from 362 local font files.
Both engines rejected the same ten faces at setup. For each remaining face
the sweep selected glyphs from 15 short shaping samples, then compared
five size, style and placement combinations. All 20,620 glyph images
matched. The previous Rust build had 32 differing images in this sample.
A separate sweep with extra sizes and styles for the ten affected faces
went from 179 differences to zero in 3,317 comparisons.

The same sweep produced 5,547 matching shaping results and four matching
errors. Rust retained 74 additional successes or improvements. In 59
cases it recovered characters missing in the native output, including
`Ȳ`, `ἄ` and `Ą`. In the other 15 cases Rust shaped the Mongolian Baiti
samples for which the native engine returned `EXR_FONT`.

On the first paint without callbacks the desktop renderer can prepare
independent TrueType outlines and small coverage masks in advance. It
examines up to 128 glyphs initially, or up to 768 if at least three quarters
of the first group are distinct. The limits are 65,536 points, four workers
and 16 MiB of speculative masks. All masks for a run must have the same
synthetic style. Drawing, clipping and blending stay in document order.

Large static TrueType programs (at least 1,024 bytes of `fpgm` and 64
function definitions) can reuse the interpreter's scratch storage. For
these faces the scheduler also counts glyph programs with `CALL` or
`LOOPCALL`, skipping instruction operands. It schedules at least twelve
callers per worker and requires two workers. Glyphs using diagonal vectors
stay on the serial path. Variable-font and dense-outline scheduling still
use the point count.

### Paired first paints on Windows x64

The benchmark used a fresh layout per trial and five repeat paints. Each
pair alternated engines and compared the RGBA hashes. The font changes
were measured before the PDF-only fixes. See
[benchmark_text_render.py](../crates/exreader-abi/tools/benchmark_text_render.py).

| Latin regular, median ms | Trials | Reference first | Rust first | Reference repeat | Rust repeat |
| --- | ---: | ---: | ---: | ---: | ---: |
| Previous Rust `f1b101013` | 23 | 2.664 | 1.273 | 0.516 | 0.533 |
| Native `51116ec0d` | 35 | 1.513 | 1.501 | 0.635 | 0.584 |

The new DLL (`ad22772dfcc7`) cut regular Latin first-paint time by 52%
in the first pair. Wall times vary between runs. Across a separate
11-trial sweep with native, all 24 standard and 39 variable-font frames
matched exactly. The median Rust/native ratios were 0.925 and 1.101 for
first paint and 0.914 and 0.971 for repeat paint, respectively. In this
sweep regular Latin took 1.514 ms in Rust and 1.428 ms in native. These
measurements cover reflow text, independently of PDF rendering.

## Layout regression coverage

Early builds also exposed layout differences. When changing font selection,
check embedded bold faces (`test_book_fonts`) and split-span graphemes
(`test_font`). For glyph placement, check cluster boundaries (`test_text`)
and vertical bitmap metrics (`test_font_color`). For line breaks, check
conditional stems (`test_hyphen_layout`) and pair positioning at line
boundaries (`test_line_boundary`).
