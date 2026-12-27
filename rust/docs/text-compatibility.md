# Text Shaping, BiDi, Font Formats, and Hyphenation Compatibility

This note documents the behavior and historical verification results for the text segmentation, Unicode 17 BiDi, OpenType shaping, variable/color/SVG/WOFF font loading, and hyphenation layers in `exreader-reflow` (`src/text.rs`, `src/text/`, `src/render/{colr,svg}.rs`) and `exreader-abi` (`src/{fonts,hyphen}.rs`).

## Implemented behaviors and contracts

- **WOFF 1.0 host font loading (`exreader-reflow/src/text/woff.rs`, `FontSet::create*`, `exr_font_open`)**:
  - Validates WOFF 1.0 headers, directory bounds, 4-byte alignment, and declared `totalSfntSize` against the active font byte budget (`EXR_LIMIT` before decompression when oversized, `EXR_FONT` when malformed or mismatched).
  - Decompresses zlib-compressed SFNT tables with bounded output length into a canonical SFNT container so shaping, metrics, outlines, and rasterization match the source TrueType/OpenType face identically.

- **Unicode 17 text boundaries and BiDi (`exreader-reflow/src/text.rs`, `src/text/linebreak.rs`, `exreader-abi/src/fonts.rs`)**:
  - `exr_text_analyze` and `exr_bidi_analyze` reject `NULL` text pointers with `EXR_ARGUMENT` (including `(NULL, 0)`), enforce `Limits::MAX_TEXT` (`EXR_LIMIT`) and UTF-8 validation (`EXR_ENCODING`), while `exr_shape` continues to accept `(NULL, 0)` as an empty run.
  - `BidiAnalysis` and `bidi_mirror` use `icu_properties` (Unicode 17 `BidiClass` and `BidiMirroringGlyph` / `BidiPairedBracketType`) via a `unicode_bidi::BidiDataSource` adapter, covering Unicode 17 `@missing` unassigned ranges, UAX #9 paired bracket canonical equivalences (`U+2329`/`U+232A`), X9 control removal, and non-mutating line-slice L1/L2 reordering.
  - UAX #29 extended grapheme clusters and UAX #14 default line breaking pass the full Unicode 17 `GraphemeBreakTest.txt` (766 cases) and `LineBreakTest.txt` (19,338 cases) conformance suites.

- **OpenType shaping and variations (`exreader-reflow/src/text.rs`, `src/text/gpos_y.rs`, `src/text/variation.rs`)**:
  - Uses HarfRust (`harfrust`) for horizontal and vertical (`vrt2`/`vert`/`vkrn`) shaping, preserving `exr_font_source` bytes verbatim for SFNT/TTC faces.
  - Selects layout features like the native library: those of the run's own script, or else of `DFLT`. HarfRust also tries `latn` and searches every script for `vert`, so `src/text/script.rs` switches the unselected features off. Pairs of a `kern` table are looked up in `src/text/kerning.rs`. Fonts without GSUB and GPOS are not shaped in layout. Supplied combining marks are not composed.
  - Known differences from the native library: TrueType hinting of a few glyphs differs by up to one pixel at some sizes (for example the dashes of Noto Sans at 17.5 px), a mark without an anchor in a right-to-left run is centered on its base, and the cursive attachment of some right-to-left chains falls back to unconnected advances.
  - **Horizontal GPOS `yAdvance`**: HarfRust suppresses horizontal `Y_ADVANCE`/`Y_ADVANCE_DEVICE` adjustments; `text/gpos_y.rs` evaluates active GPOS SinglePos, PairPos, ExtensionPos, ContextPos, and ChainedContextPos `yAdvance` deltas (including GDEF filtering, FeatureVariations, and `ItemVariationStore` deltas) when a face's GPOS table declares `Y_ADVANCE` or `Y_ADVANCE_DEVICE`.
  - **RTL combining marks, cursive attachment, and zero-width control clusters**:
    - Reverses visual RTL HarfRust output back to logical cluster order, aligns `[start, end)` spans to enclosing UAX #29 extended grapheme clusters (`snap_clusters_to_graphemes`), hides zero-advance default-ignorable space/control glyphs even inside ligated multi-glyph clusters (Arabic `ZWNJ`/`ZWJ`, Indic `ZWJ`), and converts HarfRust visual-origin RTL mark `offset_x` values into EXReader logical-pen offsets.
    - Preserves logical-order Latin pair kerning inside RTL runs unless an active GPOS CursivePos (`LookupType 3`) lookup requires visual RTL anchor connection.
  - **OpenType `FeatureVariations` (`text/variation.rs`)**:
    - Validates `GDEF` `ItemVariationStore`, `GSUB`/`GPOS` `FeatureVariations`, and GPOS `VariationIndex` references (`EXR_FONT` on malformed offsets, out-of-range axes/indices, or inverted ranges).
    - Compacts out `FeatureVariationRecord` entries containing unknown `Condition` formats (`!= 1`) so later matching records take effect per OpenType specification, and bakes matched `FeatureTableSubstitution` records when all variation coordinates are at default (`0`) so `NULL` ConditionSets apply unconditionally.
  - **Contextual Indic lookups (`text/context.rs`)**:
    - HarfRust 0.5 finds the base consonant of an Indic syllable by asking whether `rphf`, `pref`, `blwf`, `pstf` or `vatu` would substitute a virama and consonant pair. That query does not match `SequenceContextFormat3` subtables, so fonts that use them (Noto Sans Bengali) lost the Ra-phala in syllables ending in Ra, such as `ক্র` and `ক্রা`.
    - Lookups of those features are re-encoded as equivalent `SequenceContextFormat1` subtables in a copy of the font that only the shaper reads. Lookups that mix context formats, share subtables with another lookup, take more than three input glyphs or expand past 1,024 rules are left unchanged.
  - Faces that need either rewrite keep one extra copy of their SFNT data. The copy is not counted in the 128/256 MiB input budgets.
  - **Cache statistics (`exr_font_cache_stats_get`)**: Preserves `struct_size` when validating and rejecting null font handles so subsequent calls with the same struct succeed.

- **Color and SVG fonts (`exreader-reflow/src/text/strikes.rs`, `src/render/colr.rs`, `src/render/svg.rs`)**:
  - `sbix` bitmap glyphs compute outline origin bounds from unscaled outline contours (`Size::unscaled()`) in double precision matching `FT_Outline_Get_CBox`, treat zero-contour `glyf` entries as empty origins, detect `dupe` cycles (`EXR_FONT`), and enforce the 16-level `dupe` depth cap (`EXR_LIMIT`).
  - `COLR` v1 checks root paint validity on v1+ tables in `color_info_with_control` (`EXR_FONT` for unknown root paint formats without regressing COLR v0 tables). Before drawing, `src/render/colr/validate.rs` validates raw `ColorLine`/`VarColorLine` stop counts (`<= 256`, `EXR_LIMIT`), stop monotonicity/bounds (`[0.0, 1.0]`, `EXR_FONT`), extend modes, composite modes (`EXR_UNSUPPORTED`), and paint cycles (`EXR_FONT`) vs. depth limits (`EXR_LIMIT`).
  - OpenType `SVG` normalizes validated percentage and whitespace-padded `opacity`/`fill-opacity`/`stroke-opacity` attributes to decimal numbers before passing XML to `usvg`.

- **Hyphenation (`exreader-reflow/src/text.rs`, `src/text/patterns.rs`, `exreader-abi/src/hyphen.rs`)**:
  - Full Liang pattern dictionaries, case-preservation policies, discretionary replacements, and built-in English (`en-US`) patterns with language gating and joiner guards.

## Verification

Run targeted Rust tests and lints from `rust/`:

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
- `color_font_tests` includes damaged COLR v1 color lines, child offsets, cycles and composite modes.

### Unmodified C acceptance clients (Windows x64 MSVC)

These results predate the contextual lookup rewrite and the COLR validator module. Rerun the clients against the DLL being evaluated.

- Passed: `test_bidi` (24,401,500 checks), `test_ot_variation` (196), `test_variable` (112), `test_indic` (1,456), `test_font_svg` (908), `test_font_path` (161), `test_hyphen` (333,040), `test_hyphen_replacements` (1,851) and `test_hyphen_builtin` (`rules`: 46, `switches`: 100, `joiners`: 9).
- Passed only after a later fix, in a separate client run: `test_shaping` (297,033; the cache statistics `struct_size` contract at line 391) and `test_font_color_v1` (259; the gradient stop check at line 596).
- `test_wp7_scripts` stopped at line 49 on the two Bengali Ra-phala cases that `script_reference` now covers. Its later groups (long Myanmar syllables, cancellation, hyphenation, pagination) were not reached in that run.

## Layout regression coverage

Early builds also exposed layout differences. When changing font selection,
check embedded bold faces (`test_book_fonts`) and split-span graphemes
(`test_font`). For glyph placement, check cluster boundaries (`test_text`)
and vertical bitmap metrics (`test_font_color`). For line breaks, check
conditional stems (`test_hyphen_layout`) and pair positioning at line
boundaries (`test_line_boundary`).
