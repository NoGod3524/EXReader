# Incremental editable DOCX layout

`exreader_reflow::EditPager` accepts `exreader_formats::docx_edit::EditDocument` directly. The lightweight `EditDoc` API uses the same paginator. The font and geometry stay fixed for the lifetime of a pager. Build a new pager when the viewport or font changes.

```rust
use std::sync::Arc;
use exreader_core::error::Result;
use exreader_formats::docx_edit::EditDocument;
use exreader_reflow::{EditPager, FontSet, LayoutConfig};

fn update(doc: &mut EditDocument, font: Arc<FontSet>, block: u64) -> Result<()> {
    let mut pager = EditPager::create(doc, Some(font), &LayoutConfig::default())?;
    pager.set_cache(8, 8 * 1024 * 1024)?;
    doc.set_run_text(block, 0, "Revised text")?;
    pager.layout_after(doc, block)?;
    let page = pager.get_cached(0)?;
    println!("{} lines", page.lines().len());
    Ok(())
}
```

## Revisions and source coordinates

Call `layout_after` after editing, undo, redo, or replacing the model. The block ID is a hint. The pager checks every block and includes disjoint changes in the reported half-open range. Revision numbers belong to the pager. A no-op keeps the revision and clears the dirty range. Failed or cancelled updates leave the previous snapshot, cached pages and statistics intact. Use `create_with_control` and `layout_after_with_control` for synchronous progress and cancellation.

Glyphs carry the stable model block ID as their node. Source offsets count UTF-8 bytes in concatenated text runs with one separator byte per block. Capture `anchor_capture(page, id, offset)` before editing. The offset is relative to the start of the block and must lie on a UTF-8 boundary on that page. The returned `page_offset` is relative to the page. `anchor_restore` accepts the current or immediately preceding revision. Insertions have right affinity. A surviving split suffix follows its new ID. A deleted block falls forward to a surviving successor or back to the end of a predecessor. An empty model has one blank page and no valid text anchor.

## Work and storage

The model's immutable block allocations survive across snapshots. Replacement documents with different allocations use exact content comparison. The pager shapes changed paragraphs with the shared inline flow engine, including full paragraph context for ligatures and bidirectional runs. It compares complete shaped lines before retaining a prefix within a long changed paragraph. Pagination stops at a verified unchanged suffix with a matching block and continuation line. Page row plans are shared across this boundary, and cached layouts move in place with corrected source ranges.

`reflow_statistics()` counts generated pages, reused pages and actual cache invalidations. `work_statistics()` reports paragraphs and bytes submitted for shaping, rows placed and prefix/suffix reuse. Snapshot scanning and page-directory updates still scale with document size. A single long paragraph requires reshaping that paragraph even for a one-byte change.

`get_cached` borrows a page. `get` returns an owned copy. `set_cache` bounds the materialized single-page LRU by page count and optionally by byte count. `cached_bytes` measures those layouts. The model, previous block references, intrinsic paragraph lines and glyphs, and page plans are separate storage. Calling `layout()` explicitly assembles a full layout, retained until the next changed revision. Ordinary pagination never assembles that full layout.

The projection supports text paragraphs, explicit page breaks, direct font, size, color, bold and italic settings, alignment, indentation, line and paragraph spacing, keep-lines and page-before. It uses the host viewport. User CSS, numbering, keep-next, opaque blocks and runs, tables, footnotes and images return `Unsupported`. A text run or paragraph can retain its original XML template. The pager reads its structured text and formatting.

## Verification

Run from `rust/` using the repository fixture font.

```sh
cargo test -p exreader-reflow --test docx_reflow -- --nocapture
cargo test -p exreader-reflow --test docx_reflow single_key_timings -- --ignored --nocapture --test-threads=1
```

The first command covers the twelve scenarios in [the SDK regression suite](../../tests/test_docx_reflow.c), real DOCX serialization and decoding, additional boundary edits, unsupported inputs and cache identity. It compares fresh and updated layouts page by page and compares rendered pixels on sampled pages. The second runs 31 keystrokes per position and document size, printing the median times and worst individual ratio for each group. Its median threshold for 200 and 1,000 paragraphs is 10% of rebuilding the pager.

On the 400 × 232 fixture with a 16-pixel margin, a 1,000-paragraph replacement changing the last character shapes 25 bytes, places 10 rows and regenerates one of 100 pages. Changing the last character of a 40,001-byte single paragraph shapes 40,001 bytes, places nine rows and regenerates one of 89 pages. A leading insertion before a forced break at paragraph 51 regenerates six pages and reuses five shifted suffix pages.
