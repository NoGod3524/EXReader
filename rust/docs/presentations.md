# PowerPoint drawing in the Rust SDK

`PptDocument::draw` and `PptxDocument::draw` replay a prepared slide into
a synchronous [PresentationSink](../crates/exreader-fixed/src/paint.rs).
Page and tile rendering share the same geometry, fills, glyph placement and
table borders. The native [ABI adapter](../crates/exreader-abi/src/native/presentation.rs)
uses the base callbacks of either draw sink version. Callback arguments,
including pixel data, remain borrowed only for that call.

## Matrices and paint order

Path coordinates are local to the shape. Apply the supplied six-number affine
matrix once. It already includes the caller transform, group transforms and
shape placement. Image matrices map the unit square to the target, regardless
of bitmap resolution. A gradient is an interpolated ramp. Tiled image fills
send each tile with its own translation.

An inherited or explicit slide background precedes slide items. Tables paint
cell fills before borders and text. Text arrives as glyph outlines in source
drawing order. The raster canvas may batch same-style glyphs. Font availability
affects fallback, advances and wrap positions. PPTX run properties inherit
paragraph defaults. The primary language subtag (two to four letters) is
passed to shaping. Region and script subtags are omitted from the four-byte
language field. Explicit line breaks are preserved. When wrapping is enabled,
tracking participates in measured width and a long word may break at shaped
cluster boundaries.

## Partial sinks, errors and cancellation

A missing path callback skips vector shapes, glyphs and text clips. A missing
image callback skips image fills and gradients. Texture and table text clips
require both state and clip callbacks. Without that pair, supported primitives
are sent unclipped. Hosts needing exact clipping should supply both.

Every successful save has one restore, including after a failed clip, failed
paint or cancellation. A failed save has no matching restore. A previous error
takes precedence over a restore error. The adapter checks cancellation between
primitives and keeps cleanup available after cancellation.

## Regression checks

Run the Rust integration tests from the Rust workspace.

```sh
cargo test --locked -p exreader-fixed --test presentation_draw --test ppt_tests --test pptx_tests
```

The original host tests exercise the same reader through the public ABI.
From the repository root, set `LIBRARY` to the built dynamic library.

```sh
python tests/test_pptx_shapes.py --library "$LIBRARY" group-transforms
python tests/test_pptx_fills.py --library "$LIBRARY" sink
python tests/test_pptx_tables.py --library "$LIBRARY" sink
python tests/test_pptx_text.py --library "$LIBRARY" wrap
```
