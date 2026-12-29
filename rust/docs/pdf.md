# PDF sessions in Rust

Use `PdfDocument::open_memory` for a byte slice or `PdfDocument::open` for a file up to 128 MiB. A range reader can keep a larger immutable file on disk or fetch it through an application callback.

## Range reader

For the rendering and text conventions of `PdfDocument::open_reader_memory`, use
`PdfSourceDocument::open_reader` with the same arguments as `PdfSourceDocument::open`.
The C ABI selects this mode for a byte source and for files too large to load in memory.
The mode stays the same when a page is read from the cache or the full document is loaded.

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

The range reader builds the page directory as pages are requested. Each
child in a `/Kids` array can be a single page, an empty branch or a subtree
spanning many pages. The reader remembers those spans and inherits page
boxes, rotation and resources from the nearest enclosing branch. Looking
up geometry skips page content streams, though the transport can read
part of a neighbouring stream in the same chunk. A failed read or a
cancelled lookup can be retried on the same document.

For a current linearization dictionary and usable initial cross-reference section, the page identified by `/P` and `/O` can open before the main cross-reference is fetched. Chunk alignment can fetch beyond the first section. A stale `/L` triggers an ordinary trailer lookup. Other PDFs use the final trailer and follow previous revisions. Rendering uses a temporary one-page PDF containing that page’s resources and dependencies. Shared resources and indirect annotation references can still require reads outside the page.

Page labels, metadata, navigation, annotations and layer views use separate projections. Internal destinations use the original page tree. Encrypted files use full-document loading at open. AcroForm, XFA and signature queries also require complete input. These paths retain the 128 MiB limit. `is_materialized()` reports whether the full-document reader is present. `materialize()` explicitly requests it.

## Fonts, layers and rendering

`PdfOpenOptions::with_fallback_fonts` accepts one to 32 shared `PdfFallbackFont` faces with a combined 128 MiB limit. Construct a face with `from_bytes(bytes, face_index)` or `open(path)`. Matching uses family or PostScript name, representative script coverage and list order. Hayro resolves one replacement face per font query. Coverage selection does not guarantee individual glyph fallback. The same interpreter settings apply to rendering and text extraction.

Layer changes affect drawn content and annotation visibility. Extracted text uses a separate semantic view independent of layer toggles. A change invalidates the cached drawing view. Render work preflight counts output pixels, image pixels referenced directly by page operations and page operators. Mask and layer checks use the target dimensions. Nested form and backend-internal work are not tracked operation by operation. Cancellation is polled between source reads, while validating content streams and around the synchronous renderer.

### Simple-font ToUnicode coverage

The symbol fallback code recognizes an entire one-byte mapping table
written as one `bfchar` block, including 151 entries for `00..96` (hex)
and 256 entries for `00..FF`. For blocks over 100 entries it requires
one zero-based byte codespace, a matching count, consecutive source codes
and valid destinations. This preserves the difference between explicitly
mapped text and a placeholder that can be recovered from the font program.
The `text_symbols` integration test compares a single block with the same
table split into blocks of at most 100 pairs.

### Tiling patterns and strokes

Tiling patterns (`PatternType 1`) rasterize a single clipped cell into an isolated offscreen RGBA buffer whose dimensions depend only on the pattern BBox and the linear scale of the pattern matrix (clamped to 1..=2,048 px per axis, with a 32 MiB active cell budget), then repeat and composite overlapping copies (up to 256 after trimming trailing transparent edges) through the procedural paint path. Because the cell grid depends only on the linear transform and not on translation or viewport bounds, tiled renders match full-page renders byte for byte. Subpixel strokes promote to device hairlines only on direct page bitmap draws; pattern cells, soft masks and vector targets retain exact stroke widths, and Wu hairline rasterization is restricted to opaque normal-blend strokes outside transparency groups and soft masks.

### Large images

An image with an edge over 8,192 samples or more than 16 Mi samples is not expanded to a full RGBA plane. Eight-bit DeviceGray and DeviceRGB images, and Indexed images with the default Decode, are inflated row by row and averaged in square blocks when FlateDecode is their only filter. A Decode array of direct samples applies to the averages. The retained grid is at most 2,048 samples on each edge, or 2,048 by 2,048 samples in area for a zoomed tile of a source above 32 Mi samples.

- **Previews.** The same reduction starts at 8 Mi samples when an image is placed at up to 1,024 pixels on each axis. It covers DeviceRGB images and, independently, soft masks. The placed size decides, so a tile matches the page. Images with DecodeParms, a color key without a soft mask, an explicit stencil or `/Matte` keep every source sample, as do DeviceGray images and CMYK groups. Data that the row reader rejects is passed to the full decoder, which accepts zero padding.
- **Palettes.** Indices are converted to RGB before averaging. A color key removes its indices from the color average and stores the visible share of each block as alpha. A soft mask replaces the color key and is reduced on its own grid.
- **Limits.** Edges over 16,384 or more than 64 Mi samples are limit errors before inflation, except for the baseline JPEG preview. Above 32 Mi samples, only a preview of up to 1,024 pixels on each axis or a tile is available. An oversized Indexed image with an explicit stencil, `/Matte` or its own Decode is also a limit error.
- **Validation.** In an oversized image, missing or extra rows, a wrong checksum and an invalid color key are format errors. Cancellation is polled for each source row.

## Color management

The optional `icc` feature converts embedded ICCBased profiles and DeviceCMYK to sRGB with the shared `exreader_core::icc` service. Without it, ICCBased spaces use their Alternate, DeviceCMYK uses the additive device formula, and rendering intents are validated but have no effect.

- **Embedded profiles.** Gray, RGB, CMYK and Lab profiles with a matching `/N` are used, and their Alternate is then not examined. Content that is not a usable profile selects the Alternate, or the device space of `/N` when there is none. A stream that cannot be decompressed is a format error. A profile over 4 MiB is a limit error. Components are clipped to `/Range` in both cases. `/Range` also supplies the default image Decode and the scale of palette bytes.
- **Device defaults.** `DefaultGray`, `DefaultRGB` and `DefaultCMYK` replace the device space of operators, images, alternates and palettes. Samples keep the 0 to 1 range and initial color of the device space, so a default CMYK space starts at black while a selected ICCBased CMYK space starts at zero ink.
- **Rendering intent.** `ri` and ExtGState `/RI` apply when a mark is painted, including to a color selected earlier. An unknown `ri` name means RelativeColorimetric. An unknown name in `/RI` or image `/Intent` is a format error. An image `/Intent` overrides the graphics state for that image. Relative colorimetric uses black point compensation. Soft masks and colored tiling patterns start with the default intent.
- **Native inks.** Only DeviceCMYK carries inks into a DeviceCMYK group. ICCBased CMYK, palettes and tint transforms with a CMYK alternate are display colors there and pass through the inverse of the default profile. A DeviceCMYK luminosity mask composites its group with `/BC` in ink space before conversion.

A render opens each profile stream once and shares its transforms between operators, tiles, shadings and images. Up to 64 profiles and 16 MiB of profile data are retained per render. Further profiles still work but are opened again when selected. Images convert repeated samples once. An image with mostly distinct colors costs one profile evaluation per pixel, which is several times slower than DeviceRGB.

LittleCMS releases do not agree on the chroma of the source black point. For version 2 CMYK profiles, perceptual and saturation conversion keeps that chroma as LittleCMS 2.19 does, independently of the bundled release. Other version 2 profiles with a tinted black still follow the bundled release.

## Validation

`cargo test -p exreader-pdf` includes measured source reads, pixel comparisons, host fonts, layer toggles, malformed PDF fixtures, password handling and local signature-policy vectors. Add `--features icc` for embedded profiles, intents and DeviceCMYK conversion. `cargo test -p exreader-core --test fixed_search` covers cross-page Unicode search and failure propagation. `cargo check -p exreader-pdf --target wasm32-unknown-unknown` checks the browser target with secure JavaScript randomness enabled.
