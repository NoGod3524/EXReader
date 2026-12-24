# EXReader (Rust rewrite)

Idiomatic, `#![forbid(unsafe_code)]` Rust rewrite of the EXReader document engine, maintained alongside the original C11 implementation inside this repository.

## Workspace layout

- `crates/exreader-core` — shared primitives mirroring `exr_base` and fixed-page `exr_doc` contracts:
  - `version`: SDK (`3.42.0`), core (`3.40.0`), PDF (`3.38.3`), and ABI epoch (`1`) constants
  - `error`: `Status`, `Format`, `Stage`, `Error`, `Limits`, and synchronous `Control` callbacks
  - `source`: `ByteSource`, `MemorySource`, `FileSource`, `CachedByteSource` (64 KiB chunks / 4 MiB default budget), short-read retry and EOF validation
  - `text`: UTF-8 / BOM UTF-16LE / UTF-16BE decoding (`decode_text`), linear-time KMP byte search (`find_bytes_kmp`), Unicode-mapped search with NFKC normalization and full Unicode case folding (`find_mapped`), URI safe-scheme policy (`is_safe_uri`), relative path resolution (`resolve_path`), locale-independent decimal parsing (`parse_decimal_prefix`), and `MetadataEntry`
  - `viewport`: `PageGeometry`, `Viewport` forward/inverse affine transforms (0/90/180/270 rotation, `unit_scale`, `y_down`), and tile cropping
  - `bitmap`: `Bitmap` (`Gray8` / straight `Rgba8`), PNG encoder (pure-Rust `png`), and 24-bit white-composited BMP encoder
  - `fixed`: `FixedText` (validation, exact & Unicode-mapped search, region selection, point-in-quad hit testing, baseline word grouping, column/vertical/RTL/BiDi reading order), `FixedAnchor`, `PageAnnotation`, `NavigationItem`, `McidRef`, `LinearizedInfo`, `TileRect`, `RenderOptions`, and the `FixedDocument` trait
- `crates/exreader-pdf` — pure-Rust PDF backend built on `hayro` 0.10, `hayro-interpret` 0.10, `hayro-syntax` 0.10, `lopdf` 0.48 (default features disabled), and `roxmltree` 0.21:
  - Full-page and viewport/tile rendering (`RenderOptions`, straight RGBA / grayscale, `CropBox ∩ MediaBox`, `Rotate`, `UserUnit`)
  - Positioned text extraction (`TextRegion` quads, ligatures, vertical/invisible flags, marked-content `McidRange`s) and `character_at` hit testing
  - PDFDocEncoding / UTF-16BE / PDF 2.0 UTF-8 text string decoding
  - `/PageLabels` number-tree parsing with cycle/depth/budget enforcement
  - `/Info` + catalog `/Metadata` XMP packet parsing (Dublin Core / XMP keys, `rdf:Alt` `x-default` selection, DTD rejection, XMP override semantics)
  - Document outlines (`/Outlines`), tagged structure tree (`/StructTreeRoot`), and page `/Annots` link resolution (`exr:page` / `exr:uri` with safe-scheme filtering)
  - Linearized PDF prefix inspection (`inspect_linearized`)
- `crates/exreader` — unified SDK crate re-exporting `exreader_core` and feature-gated `exreader_pdf` (`default = ["pdf"]`)
- `crates/exreader-cli` — `exreader` CLI with `info`, `text`, `search`, `render` (PNG/BMP + `--tile`), `links`, and `hit`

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
```

## Scope vs full C SDK

This batch delivers the first vertical slice: core primitives and end-to-end PDF reading, rendering (including tiles/viewport), positioned text, Unicode-mapped search, metadata/XMP, page labels, outlines, tagged structure, and links, plus the CLI.

### Status by original C module (`tools/layers.json`)

| C module | Rust crate / path | Status |
| --- | --- | --- |
| `exr_base` (`error`, `source`, `viewport`, `core`, `common`, `memory`) | `exreader-core` | Core subset implemented and tested (`Status`, `Limits`, `Control`, `ByteSource`, `CachedByteSource`, UTF-8/16 decode, KMP + Unicode-mapped search, URI policy/resolution, decimal parser, `Viewport`, `Bitmap`, PNG/BMP). `normalize`/`case` leverage `unicode-normalization` and `unicode-casefold`. |
| `exr_doc` (fixed pages, text, order, anchor) | `exreader-core::fixed` | Implemented (`FixedText`, `select`, `hit`, `words`, `reading_order`, `FixedAnchor`, `PageAnnotation`, `NavigationItem`, `FixedDocument`). DOM tree, EPUB CFI, Web Annotation JSON, and OPDS pending. |
| `exr_pdf` | `exreader-pdf` | Implemented via pure-Rust `hayro` 0.10 + `lopdf` 0.48 + `roxmltree`: open (memory/file/source/password), geometry + `UserUnit`, `/PageLabels`, render + tile render, positioned text + hit testing + MCIDs, `/Info` + XMP metadata, `/Outlines`, `/StructTreeRoot`, `/Annots` + links, `inspect_linearized`. Not yet implemented: OCG layer visibility toggling, CMS signature/X.509 verification, fallback font injection API, CBZ/PPT/PPTX readers, sparse lazy page loading without reading full bytes, and strict rejection parity on all malformed `pdf-bad-*` fixtures. |
| `exr_graphics` | — | Pending (PDF graphics currently handled inside `hayro` 0.10). |
| `exr_text` | — | Pending (reflow shaping, OpenType, hyphenation, font manager, dictionary). |
| `exr_formats` | `exreader-pdf::metadata` (XMP only) | XMP packet parsing implemented; TXT/HTML/EPUB/FB2/DOCX/RTF/MOBI/KF8/LCP/7z/export pending. |
| `exr_layout` | — | Pending (reflow CSS, layout, pagination, publication/session). |
| `exr_render` | — | Pending (reflow rasterization; PDF rasterization lives in `exreader-pdf::render`). |
| `exr_pdf_edit` | — | Pending (annotations/metadata/AcroForm/XFA incremental edits). |
| `exr_library` | — | Pending (SQLite bookshelf, notes, progress). |
| `exr_textindex` | — | Pending (standalone FTS5 full-text index). |
| `exr_audio` | — | Pending (WAV/FLAC/MP3/AAC/M4B, PCM/WSOLA, device output). |
| C ABI / JNI / Swift / WASM | — | Pending (planned as dedicated adapter crates outside core). |

## Dependencies & licensing

EXReader Rust code is licensed under the MIT License (copyright Yinuo Xu / EXReader contributors; see `../LICENSE`). All direct dependencies are pure-Rust crates from crates.io under permissive licenses (`MIT`, `Apache-2.0`, `Unicode-3.0`): `hayro`, `hayro-interpret`, `hayro-syntax`, `lopdf`, `png`, `roxmltree`, `unicode-normalization`, `unicode-casefold`, `clap`, `serde`, `serde_json`. `hayro-syntax`'s optional `unsafe` feature is not enabled; all workspace crates enforce `#![forbid(unsafe_code)]`.

## Verified test summary

Verified with `rustc 1.99.0` / `cargo 1.99.0` (`stable-x86_64-pc-windows-msvc`, `target-dir = rust/target`, `jobs = 4`, `incremental = false`, `debug = 0`):

- `cargo fmt --all --check`: pass
- `cargo clippy --workspace --all-targets --offline -- -D warnings` (with `clippy::all`, `clippy::pedantic`, `unsafe_code = "forbid"`, `missing_docs = "warn"`, `unreachable_pub = "warn"`): pass (0 warnings)
- `cargo test --workspace --offline`: **18 passed, 0 failed**
  - `exreader-core` (`tests/core_tests.rs`): 7/7 passed (viewport rotations/inverse/tile/limits, short-read retry/cache/limits, UTF-8/16 decode + URI policy/resolution + decimal parser, KMP + Unicode-mapped search, PNG/BMP round-trip, `FixedText` selection/hit/words/reading-order + `FixedAnchor`)
  - `exreader-pdf` (`tests/pdf_tests.rs`): 10/10 passed (`pdf-pages.pdf` geometry/UserUnit, `pdf-public.pdf` full/tile/gray render + text presence, `pdf-public-text.pdf` exact 14-byte `"Afi一\0AAA😀"` / 8 regions / CTM & Form XObject coords / hit test `(211, 630)` / anchor, `pdf-reader-links.pdf` links/outline/tagged structure, 17-page synthetic `/PageLabels`, PDFDocEncoding/XMP/linearized inspection, `pdf-crypto/r6.pdf` password error, `pdf-jpeg-cmyk.pdf` render, `showcase/samples/` end-to-end, full `tests/fixtures/` scan: `total=1058, opened=950, failed=108, text_ok=950, rendered=950, panics=0`)
  - `exreader-cli` (`tests/cli_tests.rs`): 1/1 passed (`info --json`, `text --page 0 --words --json`, `search --ignore-case --normalize --json`, `links --json`, `hit --json`, `render` full PNG & `--tile` PNG)

Note: The `tests/fixtures/` scan checks panic-free handling and coverage; `hayro-syntax` performs lenient recovery on some malformed PDFs, so strict rejection parity on every `pdf-bad-*` fixture remains a follow-up item.
