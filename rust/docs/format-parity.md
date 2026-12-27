# Format Ingestion, Navigation, TOC and Metadata Parity

This note documents the format ingestion, strict EPUB validation, seekable source, navigation/TOC, KF8 error classification, and XMP metadata contracts implemented in `exreader-formats`, `exreader-core` (`document.rs`), and `exreader-abi` (`formats.rs`).

## Key behaviors and contracts

- **Strict vs. tolerant EPUB OCF validation (`exr_epub_validate*`, `EXR_EPUB`, `EXR_EPUB_TEXT`)**:
  - `validate_epub_memory` / `validate_epub` checks archive structure, first uncompressed `mimetype` entry without extra fields, central-directory vs. local-header filename and size/CRC consistency (including nonzero CRCs on empty members), and required `META-INF/container.xml`. Failures return `EXR_FORMAT` with diagnostic messages identifying the member, expectation, and finding.
  - Tolerant `EXR_EPUB` opening continues to accept non-strict `mimetype` placement or compression while still rejecting missing container metadata or corrupt chapter CRCs.
  - Distinct manifest IDs can share a CSS or image member of the same media type when reading. Strict validation rejects duplicate paths. Export writes one archive member and keeps the cover role.
  - When parsing a chapter or a whole book, the reader can recover local bitmap references missing from the manifest. It resolves the path relative to the referring chapter and checks the ZIP entry before adding it to that document. The publication index stays unchanged. Encrypted, empty, oversized and external resources stay unavailable through this fallback.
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
  - In classic MOBI, block width sets the first-line indent and height sets the space above the block. Alignment and centering hints precede inline CSS. Image dimensions retain their ordinary meaning.
  - KF8 XHTML uses the EPUB policy for unread external DTDs. The parser skips unresolved names in these documents without fetching the DTD. Position links still refer to the original fragment byte offsets. Standalone XML and entity declarations keep their stricter checks.
  - Malformed container/INDX/FDST/EXTH/SVG structures return `EXR_FORMAT`; invalid UTF-8 or NUL bytes in titles/guides return `EXR_ENCODING`; oversized fonts, titles, or guide counts (`> 10,000`) return `EXR_LIMIT`.

- **Source lines (`exreader-reflow/src/layout.rs`)**: chapter labels, ornaments and lines behind two ideographic spaces are paragraphs of their own, also in text nodes long enough to be laid out in windows and in measured cells and floats. The source indent stays until its paragraph is finished, as the native `short_indent` test requires; native libraries without that change lose it on a short last line. In plain text the range of a label with an ideographic space covers the whole label. The native range is three bytes short for each such space.
- **Standalone HTML text (`exreader-formats/src/html.rs`)**: folds runs of ASCII whitespace to one space, also between CJK characters, and keeps ideographic and no-break spaces. `&nbsp;` is an ordinary space. Books drop spaces between CJK characters. Unlike the native decoder, the Rust reader keeps the HTML element tree with its styles, lists and table cells.
- **XMP metadata parsing (`exr_metadata_read_xmp`, `exreader-formats/src/xmp.rs`)**:
  - Decodes UTF-8 and UTF-16 XMP RDF/XML packets, normalizes `dc:` keys to Dublin Core Terms URIs, handles simple literals, `rdf:Seq`, `rdf:Bag`, and `rdf:Alt` (`x-default` preferred, duplicate `x-default` rejected), and withdraws any property containing structured or `rdf:resource`/`rdf:parseType` children.
  - Enforces 1 MiB packet limit, 64 KiB literal limit, 4,096 entry count, 8 MiB total byte budget, and 64-level nesting depth (`EXR_LIMIT`), rejects DTD/entities, named `rdf:about` subjects, and mixed container text (`EXR_FORMAT`), and polls cooperative cancellation/progress (`EXR_CANCELLED`).

- **7Z and CB7 archives** with an unencoded header may omit `SubStreamsInfo`
  when each folder contains one stream. The reader uses the unpacked size of
  each folder and verifies the original header CRC. Listing and extraction
  keep the same header, member, path and cancellation checks as archives with
  explicit substreams. Run `cargo test --locked -p exreader-formats --test sevenz_tests`
  for Copy, LZMA2, directory, integrity and byte-limit cases.

## Verification

Run Rust tests and lints from `rust/`:

```powershell
cargo test --locked -p exreader-formats --test client_contracts
cargo test --locked -p exreader-formats
cargo clippy --locked -p exreader-formats --no-deps --all-targets -- -D warnings
cargo clippy --locked -p exreader-core --no-deps --all-targets -- -D warnings
cargo build --locked -p exreader-abi
```

### Earlier Windows x64 MSVC measurements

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
  - `test_metadata` passes in full (865 checks): XMP parsing, PDF Info and XMP metadata, and cancellation of `exr_fixed_load_metadata` from its final progress callback.
  - `test_lazy` `ownership_on_failure`, `metadata_boundaries`, `session_boundaries`, `callback_boundaries`, and `many_parts` (38,307 checks) pass.

### Book publication and codec checks

Run from `rust/` in an x64 MSVC developer shell with the default Cargo target directory.
The test-only Rust example decodes PalmDOC and HUFF/CDIC directly, without converting
the decoded records to HTML. The other four groups use the public DLL.

```powershell
cargo build --locked -p exreader-abi
cargo build --locked -p exreader-formats --example book_codec_probe
cargo test --locked -p exreader-reflow --test book_publication
$lib = "target/debug/exreader_abi.dll"
$probe = "target/debug/examples/book_codec_probe.exe"
python -B ../tests/book_formats.py --library $lib --probe $probe --group codec
python -B ../tests/book_formats.py --library $lib --probe $probe --group mobi
python -B ../tests/book_formats.py --library $lib --probe $probe --group kf8
python -B ../tests/book_formats.py --library $lib --probe $probe --group fb2
python -B ../tests/book_formats.py --library $lib --probe $probe --group errors
```

All five groups passed on Windows x64 MSVC. The native Rust tests also cover the
two KF8 use cases separately. A publication opened for asset export can retain
an SVG resource. The C reader requests renderable images when loading a part.
It unwraps a supported full-viewport bitmap and reports unsupported SVG content
at part load. Encrypted MOBI text records return an unsupported-format error.
The FB2 checks cover nested sections, resumed parent text and note targets.
