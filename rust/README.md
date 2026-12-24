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
- `crates/exreader` — unified SDK crate re-exporting `exreader_core`, feature-gated `exreader_pdf` (`pdf`), and feature-gated `exreader_formats` (`formats`); `default = ["pdf", "formats"]`
- `crates/exreader-cli` — `exreader` CLI supporting PDF and reflow formats on `info`, `text`, `search`, and `links`; `render` and `hit` operate on PDF and return `EXR_UNSUPPORTED` on reflow inputs

The crate layout keeps `exreader-core` free of format dependencies so future crates (`reflow`, `library`, `audio`, `pdf-edit`, `abi`, `wasm`) can layer cleanly on top without inverting dependencies.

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
```

## Scope vs full C SDK

This stage covers core primitives, PDF fixed-page reading/rendering/text/search/links, and full reflow document ingestion, structured DOM, anchors, W3C Web Annotation JSON, EPUB CFI 1.1, media/SMIL overlays, strict EPUB validation, and exports. Reflow layout, font shaping/fallback, and reflow rasterization are planned for the next batch.

### Status by original C module (`tools/layers.json`)

| C module | Rust crate / path | Status |
| --- | --- | --- |
| `exr_base` (`error`, `source`, `viewport`, `core`, `common`, `memory`) | `exreader-core` | Implemented and tested (`Status`, `Limits`, `Control`, `ByteSource`, `CachedByteSource`, UTF-8/16 decode, Windows-1252, XML helpers, numbering, KMP + Unicode-mapped search, URI policy/resolution, decimal parser, `Viewport`, `Bitmap`, PNG/BMP). |
| `exr_doc` (fixed pages, structured reflow DOM, anchor, annotation, CFI) | `exreader-core::{fixed,document,anchor,cfi}` | Implemented (`FixedText`, `FixedAnchor`, `FixedDocument`, `Document::create`, text projection, TOC recovery, `PaginationInput`, `Anchor`, `TextAnnotation` JSON, EPUB CFI 1.1). OPDS pending. |
| `exr_pdf` | `exreader-pdf` | Implemented via pure-Rust `hayro` 0.10 + `lopdf` 0.48 + `roxmltree`: open (memory/file/source/password), geometry + `UserUnit`, `/PageLabels`, render + tile render, positioned text + hit testing + MCIDs, `/Info` + XMP metadata, `/Outlines`, `/StructTreeRoot`, `/Annots` + links, `inspect_linearized`. Not yet implemented: OCG layer visibility toggling, CMS signature/X.509 verification, fallback font injection API, CBZ/PPT/PPTX readers, sparse lazy page loading without reading full bytes, and strict rejection parity on all malformed `pdf-bad-*` fixtures. |
| `exr_graphics` | — | Pending (PDF graphics currently handled inside `hayro` 0.10). |
| `exr_text` | — | Pending (reflow shaping, OpenType, hyphenation, font manager, dictionary). |
| `exr_formats` | `exreader-formats` | Implemented for `TXT`/UTF-16, `HTML`/`XHTML`, `FB2`/`FBZ`, `EPUB` 2/3 (strict OCF validator, media duration probes, SMIL overlays, LCP detection), `DOCX`, `RTF`, `MOBI`/`KF8`, text-profile exports (`TXT`/`HTML`/`FB2`/`RTF`/`EPUB`/`DOCX`), structure-preserving `export_epub`, and `export_html_bundle`. LCP decryption, 7z/RAR, and lazy publication paging session pending. |
| `exr_layout` | — | Pending (reflow CSS, layout, pagination, publication/session). |
| `exr_render` | — | Pending (reflow rasterization; PDF rasterization lives in `exreader-pdf::render`). |
| `exr_pdf_edit` | — | Pending (annotations/metadata/AcroForm/XFA incremental edits). |
| `exr_library` | — | Pending (SQLite bookshelf, notes, progress). |
| `exr_textindex` | — | Pending (standalone FTS5 full-text index). |
| `exr_audio` | — | Pending (WAV/FLAC/MP3/AAC/M4B, PCM/WSOLA, device output). |
| C ABI / JNI / Swift / WASM | — | Pending (planned as dedicated adapter crates outside core). |

## Dependencies & licensing

EXReader Rust code is licensed under the MIT License (copyright Yinuo Xu / EXReader contributors; see `../LICENSE`). All direct dependencies are pure-Rust crates from crates.io under permissive licenses (`MIT`, `Apache-2.0`, `Unicode-3.0`, `ISC`): `hayro`, `hayro-interpret`, `hayro-syntax`, `lopdf`, `png`, `roxmltree`, `scraper`, `zip`, `flate2` (`rust_backend` / `miniz_oxide`), `crc32fast`, `encoding_rs`, `unicode-normalization`, `unicode-casefold`, `clap`, `serde`, `serde_json`. `hayro-syntax`'s optional `unsafe` feature is not enabled; `scraper`'s optional `main` (`getopts`) binary feature is disabled; all workspace crates enforce `#![forbid(unsafe_code)]`.

## Verified test summary

Verified with `rustc 1.99.0` / `cargo 1.99.0` (`stable-x86_64-pc-windows-msvc`, `target-dir = rust/target`, `jobs = 4`, `incremental = false`, `debug = 0`):

- `cargo fmt --all --check`: pass
- `cargo clippy --workspace --all-targets --offline -- -D warnings` (with `clippy::all`, `clippy::pedantic`, `unsafe_code = "forbid"`, `missing_docs = "warn"`, `unreachable_pub = "warn"`): pass (0 warnings)
- `cargo test --workspace --offline`: **29 passed, 0 failed**
  - `exreader-core` (`tests/core_tests.rs`): 7/7 passed (viewport rotations/inverse/tile/limits, short-read retry/cache/limits, UTF-8/16 decode + URI policy/resolution + decimal parser, KMP + Unicode-mapped search, PNG/BMP round-trip, `FixedText` selection/hit/words/reading-order + `FixedAnchor`)
  - `exreader-pdf` (`tests/pdf_tests.rs`): 11/11 passed (`pdf-pages.pdf` geometry/UserUnit, `pdf-public.pdf` full/tile/gray render + text presence, `pdf-public-text.pdf` exact 14-byte `"Afi一\0AAA😀"` / 8 regions / CTM & Form XObject coords / hit test `(211, 630)` / anchor, `pdf-reader-links.pdf` links/outline/tagged structure, 17-page synthetic `/PageLabels`, PDFDocEncoding/XMP/linearized inspection, `pdf-crypto/r6.pdf` password error, `pdf-jpeg-cmyk.pdf` render, `showcase/samples/` end-to-end, `atlas.pdf` 640px tile `(120,60,96,120)` vs full render within tolerance `1` per channel for observed sub-pixel antialiasing rounding (`max_channel_diff=1`), and `tests/fixtures/` probe scan on **page 0 with a `1 x 1` tile at scale `0.25`** (not full pages): `total=1058, opened=950, failed=108, text_ok=950, rendered=950, panics=0`)
  - `exreader-formats` (`tests/formats_tests.rs`): 9/9 passed (TXT/UTF-16 + streaming cursor, HTML/XHTML + 30/30 raw-text cases, FB2/`rich.fb2`/ZIP & gzip FBZ/strict base64/`windows-1251`/invalid fixtures, EPUB 2/3/navigation/TOC/cover/RTL/LCP `DrmPassphraseRequired`/security/strict OCF validator, EPUB media elements + WAV/MP3/MP4 duration probes + SMIL media overlays, DOCX `rich.docx`/numbering/style cycles + 66/66 extra `docx-edit`/`docx-real` fixtures (0 panics), RTF rich/links/fonts/pictures/invalid cases, 25/25 `mobi-*.mobi` codec fixtures + 151 `kf8-*.azw3` fixtures (`valid_ok=43, bad_rejected=102, panics=0`), `Document::create` + `PaginationInput` + `Anchor` + `TextAnnotation` JSON + 63/63 `tests/cfi-vectors.tsv` EPUB CFI 1.1 vectors + CFI round-trip + all 6 text-profile exports + `export_html_bundle` + `Control` cancellation)
  - `exreader-cli` (`tests/cli_tests.rs`): 2/2 passed (PDF `info`/`text`/`search`/`links`/`hit`/`render` full & `--tile` PNG, plus reflow `info`/`text`/`search`/`links` across 8 formats and `EXR_UNSUPPORTED` on reflow `render`/`hit`)

Notes:
- The PDF `tests/fixtures/` scan probes only page 0 with a `1 x 1` tile at scale `0.25` to verify panic-free handling and open coverage; `hayro-syntax` performs lenient recovery on some malformed PDFs, so strict rejection parity on every `pdf-bad-*` fixture remains a follow-up item.
- Six non-`kf8-bad-*` `.azw3` fixtures under `tests/fixtures/` do not currently open in eager mode (all 102 `kf8-bad-*` fixtures are rejected with 0 panics).
