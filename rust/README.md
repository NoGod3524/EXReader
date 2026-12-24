# EXReader (Rust rewrite)

Idiomatic, `#![forbid(unsafe_code)]` Rust rewrite of the EXReader document engine, maintained alongside the original C11 implementation inside this repository.

## Workspace layout

- `crates/exreader-core` — shared primitives mirroring `exr_base`, fixed-page `exr_doc`, and reflow structured document contracts:
  - `version`: SDK (`3.42.0`), core (`3.40.0`), PDF (`3.38.3`), and ABI epoch (`1`) constants
  - `error`: `Status`, `Format`, `Stage`, `Error`, `Limits`, and synchronous `Control` callbacks
  - `source`: `ByteSource`, `MemorySource`, `FileSource`, `CachedByteSource` (64 KiB chunks / 4 MiB default budget), short-read retry and EOF validation
  - `text`: UTF-8 / BOM UTF-16LE / UTF-16BE decoding (`decode_text`), Windows-1252 mapping, XML escaping/validation, `format_number_text`, linear-time KMP byte search (`find_bytes_kmp`), Unicode-mapped search with NFKC normalization and full Unicode case folding (`find_mapped`), URI safe-scheme policy (`is_safe_uri`), relative path resolution (`resolve_path` / `resolve_path_zip_nl` / `canonical_path`), locale-independent decimal parsing (`parse_decimal_prefix`), `Direction`, and `MetadataEntry`
  - `viewport`: `PageGeometry`, `Viewport` forward/inverse affine transforms (0/90/180/270 rotation, `unit_scale`, `y_down`), and tile cropping
  - `bitmap`: `Bitmap` (`Gray8` / straight `Rgba8`), PNG encoder (pure-Rust `png`), and 24-bit white-composited BMP encoder
  - `fixed`: `FixedText` (validation, exact & Unicode-mapped search, region selection, point-in-quad hit testing, baseline word grouping, column/vertical/RTL/BiDi reading order), `FixedAnchor`, `PageAnnotation`, `NavigationItem`, `McidRef`, `LinearizedInfo`, `TileRect`, `RenderOptions`, and the `FixedDocument` trait
  - `document`: native structured reflow DOM (`Document`, `Document::create` atomic validated construction, `DocNode`, `NodeKind`, `Chapter`, `Resource`, `ResourceLoader`, `Rendition`, `MediaItem`, `DocNavigation`, `TocEntry`, `MediaOverlay`, CJK/ASCII space-collapsing text projection, search, headings, links, `nav`/NCX/recovered TOC, and `PaginationInput` for downstream layout)
  - `anchor`: portable quote-and-context `Anchor` (KMP relocation, ambiguity/edge handling, repeated spine path detection) and compact W3C Web Annotation JSON (`TextAnnotation::export_json` / `import_json`)
  - `cfi`: W3C EPUB CFI 1.1 parser/serializer, DOM mapping, quoted CFIs, package-spine CFIs, and range CFIs (`Cfi`, `CfiPoint`, `CfiRange`, `CfiDiagnostic`, `CfiErrorCode`)
- `crates/exreader-pdf` — pure-Rust PDF backend built on `hayro` 0.10, `hayro-interpret` 0.10, `hayro-syntax` 0.10, `lopdf` 0.48 (default features disabled), and `roxmltree` 0.21:
  - Full-page and viewport/tile rendering (`RenderOptions`, straight RGBA / grayscale, `CropBox ∩ MediaBox`, `Rotate`, `UserUnit`)
  - Positioned text extraction (`TextRegion` quads, ligatures, vertical/invisible flags, marked-content `McidRange`s) and `character_at` hit testing
  - PDFDocEncoding / UTF-16BE / PDF 2.0 UTF-8 text string decoding
  - `/PageLabels` number-tree parsing with cycle/depth/budget enforcement
  - `/Info` + catalog `/Metadata` XMP packet parsing (Dublin Core / XMP keys, `rdf:Alt` `x-default` selection, DTD rejection, XMP override semantics)
  - Document outlines (`/Outlines`), tagged structure tree (`/StructTreeRoot`), and page `/Annots` link resolution (`exr:page` / `exr:uri` with safe-scheme filtering)
  - Linearized PDF prefix inspection (`inspect_linearized`)
- `crates/exreader-formats` — pure-Rust reflow ingestion, validation, and export decoders built on `crc32fast`, `encoding_rs`, `flate2` (`rust_backend`), `roxmltree`, `scraper` (`default-features = false, features = ["errors"]`), and `zip` (`deflate-flate2`):
  - `txt`: UTF-8 and BOM UTF-16LE/BE plain text, bounded streaming `TxtCursor` / `TxtCheckpoint` / `find_txt_source`
  - `html`: HTML5 (`scraper`) with `<head>` stray-text stripping for raw-text compatibility and strict XML path for XHTML declarations
  - `fb2`: FictionBook 2 XML, ZIP-wrapped `.fbz`/`.zip`, gzip `.fbz`, strict `windows-1251`/`cp1251` decoder, strict base64 `<binary>` resources, covers, poems, tables, footnotes
  - `epub`: EPUB 2/3 OPF/manifest/spine, DC metadata, `rendition:*` layout/viewport/spread, EPUB 2/3 cover detection, `nav`/NCX navigation (with license-only `nav` fallback), LCP detection (`Status::DrmPassphraseRequired`), bounded ZIP decompression, and strict OCF validation (`validate_epub` / `validate_epub_memory`)
  - `media` & `media_overlay`: `<audio>`/`<video>`/`<object>`/`<embed>` recognition, WAV/MP3/MP4 header duration probing, placeholder text synthesis, and EPUB 3 SMIL media overlays
  - `docx`: transitional & strict OOXML, relationships, styles (`basedOn` cycle guard), multi-level numbering lists, merged tables (`gridBefore`/`gridAfter`/`gridSpan`/`hMerge`/`vMerge`), drawings/VML/AlternateContent images, hyperlinks, bookmarks, footnotes/endnotes
  - `rtf`: state stack, `\ucN`/`\uN` + UTF-16 surrogates, `\'xx` Windows-1252, `\fonttbl`, `\colortbl`, `\info{\title ...}`, optional `\*` destinations, `\pict` (hex & `\bin`, PNG/JPEG/WMF/EMF), `\field` hyperlinks & bookmarks, footnotes, tables, multi-level lists
  - `huff`, `mobi`, `kf8`: PalmDB/MOBI header & EXTH metadata, hybrid `BOUNDARY` switching, record trailers, PalmDOC LZ77, bounded HUFF/CDIC (depth 64, cycle check, power-of-two working-memory budget), legacy MOBI HTML (`mbp:pagebreak`, `recindex`, `filepos`, NCX), KF8/AZW3 `FDST`/`INDX`/`TAGX`/`IDXT`/`ORDT`/`CNCX`, skeleton+fragment assembly, `kindle:pos:`/`kindle:flow:`/`kindle:embed:` rewriting, `FONT` unpacking (XOR + exact zlib length verification), SVG cover unwrapping, and KF8 TOC/guide navigation
  - `export`: text-profile export (`TXT`, `HTML`, `FB2`, `RTF`, `EPUB`, `DOCX`), structure-preserving `export_epub`, and `export_html_bundle` with cooperative `Control` cancellation
- `crates/exreader-reflow` — pure-Rust graphics canvas, text shaping/BiDi/hyphenation, font manager, CSS cascade, reflow pagination, bounded sessions, `swash` rasterization, and incremental edit reflow built on `cosmic-text` 0.19 (`std`, `swash`), `fontdb` 0.23, `harfrust` 0.5, `image` 0.25 (`png`, `jpeg`, `gif`, `tiff`, `bmp`, `webp`), `skrifa` 0.40, `swash` 0.2 (`std`, `scale`, `render`), `tiff` 0.11, `unicode-bidi` 0.3, `unicode-linebreak` 0.1.5, `unicode-script` 0.5, and `unicode-segmentation` 1.13:
  - `graphics`: `Canvas` (RGBA8 working space, optional Gray8 output, clip mask, soft mask, save/restore, all 16 ISO 32000 blend modes, isolated and knockout layers with byte budget, poison-on-error, `fill_rect`, `blend_alpha_mask`, `draw_image_rect`, `clip_path`, `draw_path`, `draw_image`, bilinear sampler) plus `decode_image`, `decode_image_page`, `image_page_count`, and `image_page_dimensions` (PNG, JPEG, BMP, GIF, WebP, and multi-page TIFF)
  - `text`: `text_analyze` (UAX #29/#14 + glue), `BidiAnalysis` (UAX #9 + L2 reorder + X9 filter + `bidi_mirror`), vertical orientation & kinsoku helpers, `FontSet` (`open`, `create`, `create_glyphs`, `create_variable`, `create_managed`, `with_extra_faces`, `axes`, `has_glyph`, `map_fallback`, `pick_face_for_char`, `color_palettes`, `color_info`, `color_layers`, `glyph_outline`, `glyph_image`, `cache_stats`, `to_cosmic_font_system`, `shape`, and `shape_vertical` with shaping cache, `vkrn=1`, `kern=0`, and `vrt2`-over-`vert` selection), pure-Rust CBLC/CBDT PNG strike decoder (index subtable formats 1–5, image formats 17–19, avoiding an infinite loop in `swash` 0.2.11's index format 4 binary search), `Glyph`, `glyph_matrix`, and `Hyphenator` (callback, discretionary, and TeX pattern parser with `HYPHENMIN`/`NOHYPHEN`/raw-TeX rejection)
  - `font_manager`: `FontManager::create` / `open` (line-based config), recursive directory scan (depth <= 8), `.ttf`/`.otf`/`.ttc`/`.otc`, collection face indexing, skip tracking, persistent JSON index cache with atomic temp-file rename, script bits (`LATIN`/`CJK`/`OTHER`), 6-step compacted fallback chain (`FONT_CHAIN_MAX = 32`), `pick`, `create_font` (256 MiB managed budget), and opt-in `FONT_MANAGER_PLATFORM_DIRECTORIES`
  - `css`: CSS tokenizer/parser, comments, `@media`, `@font-face` extraction + `load_embedded_fonts`, selector matching (tag/id/class/attr/descendant/child/comma/specificity), `!important`, author vs user origin, inline `style`, UA defaults, inheritance, colors, length units, borders (`solid`/`dashed`/`dotted`/`double`/`hidden`/`none`), floats, clear, position/inset, writing-mode, text-orientation, text-combine-upright, hyphens, list-style, and page breaks
  - `layout`: `LayoutOptions`, `LayoutConfig`, `ReaderStyle`, `reader_style_config`, `validate_config`, `Layout` (`create`, `create_ex`, `create_positioned`, `slice_page`), horizontal and vertical (`vertical-rl`/`vertical-lr`) pagination, BiDi L2 line reordering & mirroring, mixed/upright/sideways orientation via `vert`/`vrt2` substitution detection, tate-chu-yoko (`GLYPH_COMBINED`), kinsoku, optional hyphenation breaks, inline/block images & placeholders, floats & clear, auto/fixed tables (`colspan`/`rowspan`, `thead` repeat, `border-collapse`/`border-spacing`, grouped border layers, `vertical-align`), pre-paginated fixed EPUB viewport scaling + `position: absolute`, semantic `LayoutBlock`/`PageStructure`, `page_at`, `hit_test`, `hit_test_exact`, and `selection_rects`
  - `pager`: `Publication` (`create`, `from_document`, `open`, `open_memory`, `spreads`, `toc`, `toc_insert_before`, `load` returning `Result<Arc<Document>>`, `resolve_href`, `locate`, `locate_report`, `missing_targets`, `target_at`, `search`/`search_all`, `range_expand`, `footnotes`, `media_overlay`), bounded `Pager` (LRU cache + byte budget, checkpoints, statistics, CFI/anchor resolution, `read_text`), `Session` (LRU 1..=64 parts + byte budget), and synthetic front-matter `toc_pages_*` (roman numerals, dotted leaders)
  - `render`: `Theme` (`light`/`sepia`/`dark`), `render_page`, `render_page_color`, `render_page_ex`, `render_page_background`, `render_page_with_theme`, `render_page_with_selection` (COLR outlines, CBDT/sbix color bitmaps, alpha outlines, synthetic bold/italic, sideways 90° rotation, joined horizontal/vertical underline & strike, grouped translucent border layers, solid/dashed/dotted/double borders, bilinear images, placeholders, missing-glyph tofu boxes), and `publication_warmup`
  - `reflow`: `EditDoc` (insert/update/remove/undo/redo/revision/page-break/`to_document`) and `EditPager` (`create`, `layout_after` dirty range & reused prefix page stats, `reflow_statistics`, `anchor_capture`, `anchor_restore` accepting current or immediately preceding revision only)
- `crates/exreader` — unified SDK crate re-exporting `exreader_core`, feature-gated `exreader_pdf` (`pdf`), `exreader_formats` (`formats`), and `exreader_reflow` (`reflow`); `default = ["pdf", "formats", "reflow"]`
- `crates/exreader-cli` — `exreader` CLI supporting PDF and all reflow formats across `info`, `text`, `search`, `links`, `pages`, `render` (`--width`, `--height`, repeatable `--font` with TTF/OTF/TTC/OTC and bounded platform font auto-discovery when omitted, `--font-size`, `--line-height`, `--margin`, `--css`, `--theme light|sepia|dark`, `--background`, `--gray`), and `hit` (`--width`, `--height`, `--font`, `--font-size`, `--line-height`, `--margin`, `--css`, `--exact`, `--json`)

The crate layout keeps `exreader-core` free of format and rendering dependencies so remaining crates (`library`, `audio`, `pdf-edit`, `abi`, `wasm`) can layer cleanly on top without inverting dependencies.

## Build & test commands

`rust/.cargo/config.toml` sets `jobs = 4` and `incremental = false`. `rust/Cargo.toml` sets `debug = 0` for `dev` and `test` profiles to minimize disk usage. `rust/target` is ignored by `rust/.gitignore` and is only used when `CARGO_TARGET_DIR` is not redirected.

Run from `rust/`:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CLI examples (from repository root):

```sh
cargo run --manifest-path rust/Cargo.toml -- info showcase/samples/shs.pdf --json
cargo run --manifest-path rust/Cargo.toml -- text showcase/samples/shs.pdf --page 0 --words
cargo run --manifest-path rust/Cargo.toml -- search showcase/samples/shs.pdf fips --ignore-case --normalize
cargo run --manifest-path rust/Cargo.toml -- render showcase/samples/atlas.pdf out.png --page 0 --width 640
cargo run --manifest-path rust/Cargo.toml -- render showcase/samples/stream.pdf tile.png --page 0 --scale 0.5 --tile 0,0,128,128
cargo run --manifest-path rust/Cargo.toml -- links tests/fixtures/pdf-reader-links.pdf --json
cargo run --manifest-path rust/Cargo.toml -- info tests/fixtures/sample.epub --json
cargo run --manifest-path rust/Cargo.toml -- text tests/fixtures/utf16.txt --json
cargo run --manifest-path rust/Cargo.toml -- search tests/fixtures/rich.docx list -i --all --json
cargo run --manifest-path rust/Cargo.toml -- links tests/fixtures/rich.fb2 --json
cargo run --manifest-path rust/Cargo.toml -- pages tests/fixtures/sample.epub --width 320 --height 480 --font tests/fixtures/font_manager/latin-serif.ttf --json
cargo run --manifest-path rust/Cargo.toml -- render tests/fixtures/sample.epub reflow.png --page 0 --width 320 --height 480 --font tests/fixtures/font_manager/latin-serif.ttf --theme sepia
cargo run --manifest-path rust/Cargo.toml -- hit tests/fixtures/sample.epub 0 60 60 --width 320 --height 480 --font tests/fixtures/font_manager/latin-serif.ttf --exact --json
```

### Reflow font & `--font` policy

When `--font` is omitted for reflow `pages`, `render`, or `hit`, the CLI runs bounded local/system font discovery for Windows, Linux, and macOS (probing well-known Latin and CJK/Chinese TTF/OTF/TTC/OTC candidates first, then a bounded directory scan capped by depth, entry count, file count, and byte budget). Explicit `--font` paths are always respected without falling back to system fonts. No fonts are bundled or copied. If no system or embedded font is available for a document containing visible text, `pages`, `render`, and `hit` all fail with `EXR_FONT` and instruct passing `--font <path>` instead of emitting a blank image. At the SDK layer, `Layout::create*` remains compatible with `font: None` (for embedded `@font-face` fonts or metric-only layout/hit-testing), while `render_page*` returns `Status::Font` if asked to draw visible text with no font attached.

## Scope vs full C SDK

This stage covers core primitives, PDF fixed-page reading/rendering/text/search/links, full reflow document ingestion/DOM/anchors/W3C Web Annotation JSON/EPUB CFI 1.1/media & SMIL overlays/strict EPUB validation/exports, and the reflow display stack (`graphics`, `text`, `font_manager`, `css`, `layout`, `pager`, `render`, `reflow`) with CLI `pages`, `render`, and `hit`.

### Status by original C module (`tools/layers.json`)

| C module | Rust crate / path | Status |
| --- | --- | --- |
| `exr_base` (`error`, `source`, `viewport`, `core`, `common`, `memory`) | `exreader-core` | Implemented and tested (`Status`, `Limits`, `Control`, `ByteSource`, `CachedByteSource`, UTF-8/16 decode, Windows-1252, XML helpers, numbering, KMP + Unicode-mapped search, URI policy/resolution, decimal parser, `Viewport`, `Bitmap`, PNG/BMP). |
| `exr_doc` (fixed pages, structured reflow DOM, anchor, annotation, CFI) | `exreader-core::{fixed,document,anchor,cfi}` | Implemented (`FixedText`, `FixedAnchor`, `FixedDocument`, `Document::create`, text projection, TOC recovery, `PaginationInput`, `Anchor`, `TextAnnotation` JSON, EPUB CFI 1.1). OPDS pending. |
| `exr_pdf` | `exreader-pdf` | Implemented via pure-Rust `hayro` 0.10 + `lopdf` 0.48 + `roxmltree`: open (memory/file/source/password), geometry + `UserUnit`, `/PageLabels`, render + tile render, positioned text + hit testing + MCIDs, `/Info` + XMP metadata, `/Outlines`, `/StructTreeRoot`, `/Annots` + links, `inspect_linearized`. Not yet implemented: OCG layer visibility toggling, CMS signature/X.509 verification, fallback font injection API, CBZ/PPT/PPTX readers, sparse lazy page loading without reading full bytes, and strict rejection parity on all malformed `pdf-bad-*` fixtures. |
| `exr_graphics` | `exreader-reflow::graphics` | Implemented and tested (`Canvas`, clip/soft masks, save/restore, 16 ISO 32000 blend modes, isolated & knockout layers with budget, paths, bilinear images, PNG/JPEG/BMP/GIF/WebP/multi-page TIFF). AVIF codec is not enabled. |
| `exr_text` | `exreader-reflow::{text,font_manager}` | Implemented and tested (UAX #29/#14, UAX #9 BiDi + mirroring, horizontal & vertical `harfrust`/`skrifa` shaping with `vrt2`-over-`vert`, variable axes, COLR v0/v1, outlines, pure-Rust CBLC/CBDT PNG decoder + `sbix` via `swash`, `cosmic-text` bridge, TeX-pattern/callback/discretionary hyphenator, `FontManager` discovery/chains/cache/config). Not yet included: built-in `hyph-en-us` pattern table, dictionary/lookup service, and C `src/opentype.c:694` `vkrn` sign quirk (see note below). |
| `exr_formats` | `exreader-formats` | Implemented for `TXT`/UTF-16, `HTML`/`XHTML`, `FB2`/`FBZ`, `EPUB` 2/3 (strict OCF validator, media duration probes, SMIL overlays, LCP detection), `DOCX`, `RTF`, `MOBI`/`KF8`, text-profile exports (`TXT`/`HTML`/`FB2`/`RTF`/`EPUB`/`DOCX`), structure-preserving `export_epub`, and `export_html_bundle`. LCP decryption and 7z/RAR pending. |
| `exr_layout` | `exreader-reflow::{css,layout,pager,reflow}` | Implemented and tested (CSS cascade, `@media`/`@font-face`, horizontal & vertical `vertical-rl`/`vertical-lr` pagination, BiDi, `text-orientation`, tate-chu-yoko, kinsoku, images, floats, auto/fixed tables, pre-paginated viewports, semantic blocks, hit testing, selection rects, `Publication`, bounded `Pager`, `Session`, synthetic `toc_pages_*`, `EditDoc`/`EditPager` incremental reflow). |
| `exr_render` | `exreader-reflow::render` | Implemented and tested (`Theme` light/sepia/dark, `render_page*`, `render_page_with_selection`, COLR/CBDT/sbix/outline glyph rasterization via `swash` + pure-Rust CBDT bypass, synthetic bold/italic, sideways rotation, decorations, grouped translucent borders, placeholders, missing-glyph tofu, `publication_warmup`). |
| `exr_pdf_edit` | — | Pending (annotations/metadata/AcroForm/XFA incremental edits). |
| `exr_library` | — | Pending (SQLite bookshelf, notes, progress). |
| `exr_textindex` | — | Pending (standalone FTS5 full-text index). |
| `exr_audio` | — | Pending (WAV/FLAC/MP3/AAC/M4B, PCM/WSOLA, device output). |
| C ABI / JNI / Swift / WASM | — | Pending (planned as dedicated adapter crates outside core). |

## Dependencies & licensing

EXReader Rust code is licensed under the MIT License (copyright Yinuo Xu / EXReader contributors; see `../LICENSE`). All direct dependencies are pure-Rust crates from crates.io under permissive licenses (`MIT`, `Apache-2.0`, `Unicode-3.0`, `ISC`): `clap`, `cosmic-text`, `crc32fast`, `encoding_rs`, `flate2` (`rust_backend` / `miniz_oxide`), `fontdb`, `harfrust`, `hayro`, `hayro-interpret`, `hayro-syntax`, `image` (`png`, `jpeg`, `gif`, `tiff`, `bmp`, `webp`), `lopdf`, `png`, `roxmltree`, `scraper`, `serde`, `serde_json`, `skrifa`, `swash`, `tiff`, `unicode-bidi`, `unicode-casefold`, `unicode-linebreak`, `unicode-normalization`, `unicode-script`, `unicode-segmentation`, `zip`. `hayro-syntax`'s optional `unsafe` feature is not enabled; `scraper`'s optional `main` (`getopts`) binary feature is disabled; `cosmic-text` disables default system font discovery when populated via `FontSet::to_cosmic_font_system`; all workspace crates enforce `#![forbid(unsafe_code)]`.

## Verified test summary

Verified with `rustc 1.99.0` / `cargo 1.99.0` (`stable-x86_64-pc-windows-msvc`, `target-dir = rust/target`, `jobs = 4`, `incremental = false`, `debug = 0`):

- `cargo fmt --all --check`: pass
- `cargo clippy --workspace --all-targets --offline -- -D warnings` (with `clippy::all`, `clippy::pedantic`, `unsafe_code = "forbid"`, `missing_docs = "warn"`, `unreachable_pub = "warn"`): pass (0 warnings)
- `cargo test --workspace --offline`: **38 passed, 0 failed**
  - `exreader-core` (`tests/core_tests.rs`): 7/7 passed (viewport rotations/inverse/tile/limits, short-read retry/cache/limits, UTF-8/16 decode + URI policy/resolution + decimal parser, KMP + Unicode-mapped search, PNG/BMP round-trip, `FixedText` selection/hit/words/reading-order + `FixedAnchor`)
  - `exreader-pdf` (`tests/pdf_tests.rs`): 11/11 passed (`pdf-pages.pdf` geometry/UserUnit, `pdf-public.pdf` full/tile/gray render + text presence, `pdf-public-text.pdf` exact 14-byte `"Afi一\0AAA😀"` / 8 regions / CTM & Form XObject coords / hit test `(211, 630)` / anchor, `pdf-reader-links.pdf` links/outline/tagged structure, 17-page synthetic `/PageLabels`, PDFDocEncoding/XMP/linearized inspection, `pdf-crypto/r6.pdf` password error, `pdf-jpeg-cmyk.pdf` render, `showcase/samples/` end-to-end, `atlas.pdf` 640px tile `(120,60,96,120)` vs full render within tolerance `1` per channel for observed sub-pixel antialiasing rounding (`max_channel_diff=1`), and `tests/fixtures/` probe scan on **page 0 with a `1 x 1` tile at scale `0.25`** (not full pages): `total=1058, opened=950, failed=108, text_ok=950, rendered=950, panics=0`)
  - `exreader-formats` (`tests/formats_tests.rs`): 9/9 passed (TXT/UTF-16 + streaming cursor, HTML/XHTML + 30/30 raw-text cases, FB2/`rich.fb2`/ZIP & gzip FBZ/strict base64/`windows-1251`/invalid fixtures, EPUB 2/3/navigation/TOC/cover/RTL/LCP `DrmPassphraseRequired`/security/strict OCF validator including `structure-nodes.epub` returning `EXR_LIMIT`, EPUB media elements + WAV/MP3/MP4 duration probes + SMIL media overlays, DOCX `rich.docx`/numbering/style cycles + 66/66 extra `docx-edit`/`docx-real` fixtures (0 panics), RTF rich/links/fonts/pictures/invalid cases, 25/25 `mobi-*.mobi` codec fixtures + 151 `kf8-*.azw3` fixtures (`valid_ok=43, bad_rejected=102, panics=0`) plus explicit assertions on all 6 deliberately invalid `kf8-encoding-*` (`EXR_ENCODING`) and `kf8-limit-*` (`EXR_LIMIT`) fixtures, `Document::create` + `PaginationInput` + `Anchor` + `TextAnnotation` JSON + 63/63 `tests/cfi-vectors.tsv` EPUB CFI 1.1 vectors + CFI round-trip + all 6 text-profile exports + `export_html_bundle` + `Control` cancellation)
  - `exreader-reflow` (`tests/reflow_tests.rs`): 5/5 passed (`graphics` canvas/16 blend modes/layers/budget + `tests/fixtures/images/MANIFEST.json` across PNG/BMP/GIF/TIFF/WebP; `text` UAX #29/#14/#9 + vertical `plain`/`vert`/`vrt2` shaping + variable axes + COLR v0/v1 + outlines + `cosmic-text` bridge + CBDT PNG bitmap + TeX/discretionary hyphenation; `font_manager` discovery/skips/scripts/pick/chains/cache/config/errors; `layout` vertical RL/LR + `text-orientation` + tate-chu-yoko + RTL EPUB fixtures + themes/selection/exact hit/`ReaderStyle` + positioned round-trip; `pager` publication/session/TOC pages/warmup + `EditDoc`/`EditPager` incremental reflow and stale-anchor rejection)
  - `exreader-cli` unit tests (`src/main.rs`): 2/2 passed (empty directory discovery returns `None`; fontless visible-text layout returns `EXR_FONT` with `--font` guidance; discovery skips non-font and invalid files and selects a valid fixture font)
  - `exreader-cli` (`tests/cli_tests.rs`): 4/4 passed (PDF `info`/`text`/`search`/`links`/`hit`/`render` full & `--tile` PNG; reflow `info`/`text`/`search`/`links` across 8 formats and `pages`/`render` (`--width 320 --height 480 --font latin-serif.ttf --theme sepia` PNG dimension check) / `hit` across 7 reflow formats; no-font CLI rendering of `sample.epub` dark and `sample.txt` Latin+CJK across default, light, sepia, and dark themes checks background and visible ink, plus explicit `msyh.ttc`; Windows fontless environment returns `EXR_FONT` with `--font` for `pages`/`render`/`hit` and writes no blank PNG)

Notes:
- The PDF `tests/fixtures/` scan probes only page 0 with a `1 x 1` tile at scale `0.25` to verify panic-free handling and open coverage; `hayro-syntax` performs lenient recovery on some malformed PDFs, so strict rejection parity on every `pdf-bad-*` fixture remains a follow-up item.
- All six non-`kf8-bad-*` `.azw3` error fixtures (`kf8-encoding-guide.azw3`, `kf8-encoding-title-invalid.azw3`, `kf8-encoding-title-nul.azw3`, `kf8-limit-font.azw3`, `kf8-limit-guide.azw3`, `kf8-limit-title.azw3`) are deliberately invalid per `tests/test_kf8.c` and now return their expected `EXR_ENCODING` or `EXR_LIMIT` errors; `structure-nodes.epub` returns `EXR_LIMIT`.
- In vertical top-to-bottom shaping, `tests/fixtures/fonts/vertical-{vert,vrt2}.ttf` encode GPOS `vkrn` `yAdvance = +100` (`0x0064`). Following OpenType 1.9 / HarfBuzz (`harfrust` 0.5.2 `gpos/mod.rs`), `y_advance` is subtracted (`-1000 - 100 = -1100`, or `-22 px` at `20 px`) rather than added as in C `src/opentype.c:694` (`-18 px`), keeping real CJK vertical kerning standards-compliant.
