# Format Ingestion, Navigation, TOC and Metadata Parity

This note documents the format ingestion, strict EPUB validation, seekable source, navigation/TOC, KF8 error classification, and XMP metadata contracts implemented in `exreader-formats`, `exreader-core` (`document.rs`), and `exreader-abi` (`formats.rs`).

## Key behaviors and contracts

- **Strict vs. tolerant EPUB OCF validation (`exr_epub_validate*`, `EXR_EPUB`, `EXR_EPUB_TEXT`)**:
  - `validate_epub_memory` / `validate_epub` checks archive structure, first uncompressed `mimetype` entry without extra fields, central-directory vs. local-header filename and size/CRC consistency (including nonzero CRCs on empty members), and required `META-INF/container.xml`. Failures return `EXR_FORMAT` with diagnostic messages identifying the member, expectation, and finding.
  - Tolerant `EXR_EPUB` opening continues to accept non-strict `mimetype` placement or compression while still rejecting missing container metadata or corrupt chapter CRCs.
  - `EXR_EPUB_TEXT` preview mode and XML decoding accept the `utf8` encoding alias, decode declared single-byte encodings (`ISO-8859-1`, `US-ASCII`) and UTF-16 accurately, preserve percent-decoded archive member lookup where valid (`%0A`), and reject control-character/escape paths, unknown encodings, malformed XML, and entity declarations with `EXR_FORMAT`.

- **Seekable sources and lazy EPUB indexing (`exr_publication_open_source`, `EpubIndex`)**:
  - `EpubIndex::open_source` indexes only the ZIP central directory, `META-INF/container.xml`, and OPF package without decompressing chapter bodies or unused archive padding.
  - Short reads from host `read_at` callbacks are retried cleanly across aligned blocks while cloning the archive directory clears buffered blocks so later host I/O failures surface as `EXR_IO`.
  - Oversized sources (`> 128 MiB`) fail before reading (`EXR_LIMIT`), invalid callbacks fail with `EXR_ARGUMENT`, and non-ZIP data fails with `EXR_FORMAT` without releasing host context on failed open.
  - Owned part documents returned by `load_part` retain the shared `ResourceLoader` lease on the source until the last document and publication handle are freed.

- **Navigation and Table of Contents (`exr_document_navigation`, `exr_publication_navigation`, `exr_publication_toc`)**:
  - `document_navigation` reports all authored navigation lists (including `page-list`, `landmarks`, `nav-list`, and license-only TOCs) and falls back to NCX only when no EPUB 3 `nav` entries are present, reporting missing declared NCX targets as `EXR_FORMAT`.
  - Effective TOC construction (`Document::toc_with_navigation_controlled` / `EpubIndex::toc`) prefers authored non-license TOCs (falling back from license-only or page-only EPUB 3 `nav` to NCX, preserving NCX `playOrder` and nesting levels).
  - Indexed EPUB directory documents attach a lazy `PartLoader` (`EpubPartLoader`) so both `EpubIndex::toc` and `Document::toc_with_navigation` share one implementation:
    - Split image-only separator parts whose anchor repeats above a heading in the immediately following reading-order part advance the TOC target to the continuation part (`follow_toc_continuations`). Broken sibling XML parts do not abort continuation checks while `EXR_CANCELLED` and `EXR_IO` propagate.
    - When no usable authored TOC exists, reading-order parts are scanned lazily across the publication for standalone Chinese chapter-title lines (`第…回/章/卷/节/節`) with cross-part boundary deduplication before falling back to `h1`..`h6` headings.

- **KF8 / MOBI ingestion and error classification (`exr_document_open*` with `EXR_MOBI`)**:
  - Supports KF8, hybrid MOBI/KF8, PalmDOC/HUFF decompression, multi-record/multi-control INDX/CNCX/ORDT tables, FDST flow bounds, EXTH metadata/covers, guide landmarks, position links, CSS/SVG/font asset rewriting, and EPUB export round-trips.
  - Malformed container/INDX/FDST/EXTH/SVG structures return `EXR_FORMAT`; invalid UTF-8 or NUL bytes in titles/guides return `EXR_ENCODING`; oversized fonts, titles, or guide counts (`> 10,000`) return `EXR_LIMIT`.

- **XMP metadata parsing (`exr_metadata_read_xmp`, `exreader-formats/src/xmp.rs`)**:
  - Decodes UTF-8 and UTF-16 XMP RDF/XML packets, normalizes `dc:` keys to Dublin Core Terms URIs, handles simple literals, `rdf:Seq`, `rdf:Bag`, and `rdf:Alt` (`x-default` preferred, duplicate `x-default` rejected), and withdraws any property containing structured or `rdf:resource`/`rdf:parseType` children.
  - Enforces 1 MiB packet limit, 64 KiB literal limit, 4,096 entry count, 8 MiB total byte budget, and 64-level nesting depth (`EXR_LIMIT`), rejects DTD/entities, named `rdf:about` subjects, and mixed container text (`EXR_FORMAT`), and polls cooperative cancellation/progress (`EXR_CANCELLED`).

## Verification

Run Rust tests and lints from `rust/`:

```powershell
cargo test --locked -p exreader-formats --test client_contracts
cargo test --locked -p exreader-formats
cargo clippy --locked -p exreader-formats --no-deps --all-targets -- -D warnings
cargo clippy --locked -p exreader-core --no-deps --all-targets -- -D warnings
cargo build --locked -p exreader-abi
```

### Measured outcomes (Windows x64 MSVC)

- **Rust `exreader-formats` suite**: 56/56 tests pass (`client_contracts` 15/15, `formats_tests` 10/10, `chapter_tests` 10/10, `docx_edit_tests` 5/5, `formats_extra_tests` 3/3, `lcp_tests` 6/6, `sevenz_tests` 6/6, plus 1 unit test); `exreader-core` passes 12/12 tests.
- **Unmodified C acceptance clients passing against `exreader_abi.dll`**:
  - `test_epub_strict` (`mimetype`, `directory`, `container`)
  - `test_source` (389 checks)
  - `test_toc` (`nav`: 30, `ncx`: 45, `recovery`: 81, `fragment`: 78) and `test_toc_page` (22,463 checks)
  - `test_navigation` (128 checks)
  - `test_docx` (269 checks)
  - `test_rtf` (138), `test_rtf_list` (39), `test_rtf_number` (131), `test_rtf_fallback` (116), `test_rtf_note` (119), `test_rtf_table` (152)
  - `test_html_raw` (120), `test_mobi` (51), `test_fb2` (71), `test_text_source` (139)
  - `test_epub_metadata_write` (362), `test_export_epub` (315), `test_export_html` (165), `test_export_xml` (2,004)
  - `test_sevenz` (`codecs`, `safety`, `source`), `test_media_epub` (`elements`, `overlay`, `degrade`, `plain`), `test_cover_import` (97)
  - `test_publication_index` (all 7 scenarios), `test_text_index` (343 checks)
- **Targeted C ABI probes passing for format sub-contracts**:
  - All `test_kf8` format/error-classification cases (`kf8-bad-*`, `kf8-limit-font`, `kf8-legacy-exth`, `kf8-encoding-guide`, `kf8-guide-budget`, `kf8-limit-guide`, `kf8-encoding-title-invalid/nul`, `kf8-limit-title`, `fdst_zero_extent`) pass.
  - All `test_metadata` `exr_metadata_read_xmp` checks pass.
  - `test_lazy` `ownership_on_failure`, `metadata_boundaries`, `session_boundaries`, `callback_boundaries`, and `many_parts` (38,307 checks) pass.

### Remaining discrepancies outside the formats layer

- `test_kf8` fails at `svg_case` line 249 (`n==1 && glyphs[0].font_index==1`) because `exreader-reflow/src/layout.rs` emits an extra zero-length glyph (`start == end`) for the `<img>` node alongside the expected text glyph (`glyph[0]` itself has `font_index == 1` and `color == 0x123456ff`).
- `test_lazy` fails at `host_cache` line 149 (`line-height:1000px` not returning `EXR_LIMIT` from reflow layout) and at `indexed_epub` line 88 (`glyphs[i].start < glyphs[i].end`) due to the same zero-length image glyph in `exreader-reflow/src/layout.rs`.
- `test_metadata` fails at `pdf_metadata` line 104 (`exr_fixed_load_metadata` progress cancellation) because `exreader-pdf/src/metadata.rs` polls `0..INFO_KEYS.len()` without a final `done == total` completion poll.
