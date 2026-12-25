# PDF sessions in Rust

Use `PdfDocument::open_memory` for a byte slice or `PdfDocument::open` for a file up to 128 MiB. A range reader can keep a larger immutable file on disk or fetch it through an application callback.

## Range reader

```rust
use std::sync::Arc;
use exreader_core::error::Result;
use exreader_core::fixed::{FixedDocument, RenderOptions};
use exreader_core::source::ByteSource;
use exreader_pdf::{PdfOpenOptions, PdfSourceDocument, PdfSourceOptions};

fn preview(source: Arc<dyn ByteSource>) -> Result<Vec<u8>> {
    let transport = PdfSourceOptions {
        chunk_size: 16 * 1024,
        cache_budget: 2 * 1024 * 1024,
    };
    let doc = PdfSourceDocument::open(
        source, "Preview", &PdfOpenOptions::default(), transport, None,
    )?;
    let first = doc.page_at(0)?;
    let scale = 640.0 / first.geometry.rotated_width();
    doc.render(0, scale, &RenderOptions::default(), None)?.encode_png()
}
```

`PdfDocument::open_source` borrows the source with the default 64 KiB chunk size and 4 MiB cache. `PdfSourceDocument::borrowed` accepts explicit sizes. The source must keep both its length and contents stable. A positive short read is retried. Zero bytes before the advertised end and oversized responses return an I/O error. A failed or cancelled chunk is never published to the cache.

The maximum logical source length is 2,147,483,647 bytes. The chunk cache uses LRU eviction. The page directory, parsed cross-references, most recently opened page and decoded raster data are separate from the transport budget. Parse windows grow to 32 MiB. An individual page projection may occupy up to 128 MiB.

For a current linearization dictionary and usable initial cross-reference section, the page identified by `/P` and `/O` can open before the main cross-reference is fetched. Chunk alignment can fetch beyond the first section. A stale `/L` triggers an ordinary trailer lookup. Other PDFs use the final trailer and follow previous revisions. Rendering uses a temporary one-page PDF containing that page’s resources and dependencies. Shared resources and indirect annotation references can still require reads outside the page.

Page labels, metadata, navigation, annotations and layer views use separate projections. Internal destinations use the original page tree. Encrypted files use full-document loading at open. AcroForm, XFA and signature queries also require complete input. These paths retain the 128 MiB limit. `is_materialized()` reports whether the full-document reader is present. `materialize()` explicitly requests it.

## Fonts, layers and rendering

`PdfOpenOptions::with_fallback_fonts` accepts one to 32 shared `PdfFallbackFont` faces with a combined 128 MiB limit. Construct a face with `from_bytes(bytes, face_index)` or `open(path)`. Matching uses family or PostScript name, representative script coverage and list order. Hayro resolves one replacement face per font query. Coverage selection does not guarantee individual glyph fallback. The same interpreter settings apply to rendering and text extraction.

Layer changes affect drawn content and annotation visibility. Extracted text uses a separate semantic view independent of layer toggles. A change invalidates the cached drawing view. Render work preflight counts output pixels, image pixels referenced directly by page operations and page operators. Mask and layer checks use the target dimensions. Nested form and backend-internal work are not tracked operation by operation. Cancellation is polled between source reads, while validating content streams and around the synchronous renderer.

## Validation

`cargo test -p exreader-pdf` includes measured source reads, pixel comparisons, host fonts, layer toggles, malformed PDF fixtures, password handling and local signature-policy vectors. `cargo test -p exreader-core --test fixed_search` covers cross-page Unicode search and failure propagation. `cargo check -p exreader-pdf --target wasm32-unknown-unknown` checks the browser target with secure JavaScript randomness enabled.
