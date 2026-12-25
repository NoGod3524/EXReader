# PDF reader recovery, text and image decoding

Yinuo Xu

## Selecting a read policy

The fixed-document C ABI uses the native read policy for PDF files and memory buffers. Rust callers can request the same policy with `PdfDocument::open_reader` or `PdfDocument::open_reader_memory`. The ordinary Rust entry points `open` and `open_memory` keep their strict framing checks. See [PDF sessions](pdf.md) for range sources and font selection.

The reader checks the catalog, page tree and content references. If the cross-reference framing is damaged, a bounded scan can reconstruct missing offsets or discard an unfinished incremental revision after a complete checkpoint. The scan checks object counts and input limits and polls cancellation. A valid cross-reference entry pointing at the wrong compressed object, a broken hybrid index or a cyclic page tree remains an error. Password requirements still apply. Repairs belong to the read session. Editing and signing use the original input and their own validation.

A valid open does not guarantee that every page paints successfully. The reader checks a page's media and crop bounds at open. It validates glyph programs, operators, images and color spaces when interpreting content. A truncated Flate page may preserve the text shown before the last incomplete literal. An uncompressed unfinished literal, a damaged checksum or extra compressed bytes fails validation. Page content arrays preserve bytes across a boundary inside a literal string, including escaped parentheses.

## Text extraction

The C ABI uses embedded fonts and explicitly supplied host fonts for ordinary text painting. Symbol and ZapfDingbats keep their specialized mappings. Rust callers can opt into the same fallback policy with `PdfOpenOptions::host_fonts_only()`. The ordinary Rust default retains the built-in standard faces. Semantic extraction uses the PDF metrics for selection geometry, so changing fallback fonts need not move the selection.

* Extraction retains explicit Unicode assignments. A simple anonymous Type 3 subset can recover a missing character from a recognized stencil encoding or a measured vector profile. Vector matching uses contour count, advance, bounds, perimeter, area and centroid. The numeric reference data in `text/type3_metrics.rs` comes from the repository's DejaVu Sans measurement generator.
* Identity CID fonts with an incomplete surrogate can use the embedded face's reverse character map and validated OpenType script alternates. A host face can resolve a missing CID when its name matches and its outline identifies a unique character. Distinct TrueType instruction sequences can distinguish otherwise identical outlines. Ambiguous matches stay unresolved.
* For repeated indexed diagrams, both columns must agree in spacing, baseline, corresponding labels and suffixes. Byte offsets in the text regions and marked-content ranges are updated together when an inferred character shortens the UTF-8 sequence.

These rules leave the original encoded glyphs available for painting. They do not recognize arbitrary text in scanned pages.

## Image work and tile boundaries

The reader can stream large 8-bit Flate images in DeviceGray or DeviceRGB with direct sample encoding. It validates predictor parameters, restores each row against its predecessor and checks the compressed stream through its checksum. It retains two scanlines, a row of sums and the reduced sample plane. Edge blocks divide by their actual sample count. The full-size source never needs an RGBA allocation on this path.

Source dimensions are limited to 16,384 per side. The streaming path accepts up to 64 x 1,048,576 pixels. Above 32 x 1,048,576 pixels a full-size display request requires a smaller preview or a genuine tile. The tile decoder can retain finer image detail than the preview decoder. A rectangle covering the whole page still uses the full-page policy. The ordinary output bitmap limit remains 64 MiB.

## Verification

Run the Rust checks from the `rust` directory.

```text
cargo test --locked -p exreader-pdf --test reader_recovery
cargo test --locked -p exreader-pdf --lib renderer::image::flate::tests
cargo test --locked -p exreader-abi --test fixed_builtin --test pdf_draw_abi
```

The repository's original [PDF content client](../../tests/test_pdf_content_reads.py) accepts the absolute path to a built SDK shared library. It exercises host and embedded faces, malformed content, large images, preview and tile sampling, page-count limits and concurrent readers. The [stream cache client](../../tests/pdf_stream_cache/consumer.c) separately checks cache budgets and failures at the public C boundary.
