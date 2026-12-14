# Opt-in local import evaluation

Yinuo Xu · 2026-12-14

Repository inspection on GitHub used default branch heads below. License labels are repository metadata. Evaluate transitive notices with each maintainer before distribution. Only the first row has a standalone integration experiment.

| Project and inspected revision | Current stack and scope | Candidate boundary, missing evidence and cost |
|---|---|---|
| [Wenku8 Flutter](https://github.com/mikufoxxx/Wenku8_Flutter/blob/ebcd7f1891b54a92fc045c372974d70ec829f10a/lib/local_book_importer.dart) GPL-2.0 | Flutter, platform TXT decoding with an encoding preference, local EPUB importer | Optional TXT preview, low prototype cost, high fidelity risk. Must preserve original offsets and explicit encodings |
| [Readest](https://github.com/readest/readest/tree/29ef99a38f244b461dc8e11a14b14b5e37572e8c) AGPL-3.0 | TypeScript, Foliate and PDF.js | WASM PDF preview, medium. Need navigation and annotation parity |
| [Zotero reader](https://github.com/zotero/reader/tree/3c40b932f7cdce17702a5c0927452b3ea6efa2dd/pdfjs) license needs review | JavaScript PDF.js research reader | High. Coordinate fidelity and selection anchors precede any switch |
| [SumatraPDF](https://github.com/sumatrapdfreader/sumatrapdf/tree/09aa4732241c31fd3c7069b5f9ffbe487cf66274/ext/mupdf) GPL-3.0 | Native viewer with MuPDF | High. Test thumbnails only, need missing drawing coverage |
| [Mihon](https://github.com/mihonapp/mihon/blob/2cf5477dd03632af1ba30b5a1a5da0dfaedb8637/app/src/main/java/eu/kanade/tachiyomi/ui/reader/loader/ArchivePageLoader.kt) Apache-2.0 | Kotlin archive loader | CBZ preview, medium. Android packaging and cache behavior unverified |
| [Docling](https://github.com/docling-project/docling/blob/8020a63ab69d73335a8f2d50ff5a58f24eca3fb4/docling/backend/pypdfium2_backend.py) MIT | Python PDFium backend | Page bitmap adapter, medium. Need matching coordinates and text layout |
| [calibre](https://github.com/kovidgoyal/calibre/blob/e659f49e0d2133a4f6a901576fa2a8afef2fc8a2/src/calibre/ebooks/metadata/epub.py) GPL-3.0 | Python EPUB metadata | Low read-only title probe cost. No editing advantage established |

## Decision

Keep Wenku8's decoder. The [separate adapter](../bindings/flutter/example/import.dart) takes an original callback. The preview dropped one final newline in 48,000 UTF-16 code units. For exact import the guard compares UTF-8 and falls back. Six alternating 128,000-byte trials all fell back. Adapter times were 5.406–46.046 ms against Dart UTF-8 at 0.461–0.527 ms. The Windows DLL adds 11,083,776 bytes uncompressed. [Process RSS and instructions](validation/EPUB_CJK_BENCHMARK.md). This tests an isolated Dart proxy. No upstream build, platform decoder timing, real first screen or adoption was measured. A safer future option is a read-only EPUB chapter count with no persistent changes.

## Unsent maintainer draft

Would a read-only EPUB preview help diagnose failed local imports? We can supply a disabled-by-default adapter that leaves existing storage and fallback behavior intact. We measured a TXT offset difference and recommend leaving text decoding unchanged. Which import fixtures and memory budgets would be representative?

## Unpublished Show HN draft

Show HN: EXReader, a C11 document engine with native and WebAssembly interfaces

We are publishing the methodology for testing document import and PDF rendering. The reports include rejection cases, exact input hashes, and reproduction instructions. We welcome reproducible compatibility reports.

For feedback include SDK commit, installed package hash, platform, fixture rights or a minimal shareable sample, expected result, actual result, timings and whether the existing backend recovered. Omit private document contents.
