# Layout, Publication, Pager and Session ABI

This note documents the ownership, cache, positioning, CFI sentinel, and callback safety rules for the `exr_layout_*`, `exr_publication_*`, `exr_pager_*`, `exr_session_*`, `exr_toc_pages_*`, and `exr_*cfi*` exports in `exreader-abi` (`include/exr/layout.h`, `include/exr/reflow.h`, `include/exr/render.h`).

## Handle ownership and lifetimes

- **Publications (`exr_publication`)**: Created via `exr_publication_open*` or `exr_publication_create`. For host-supplied providers (`exr_publication_create`), directory strings (publication title, part IDs, paths, titles, and navigation fields) are validated and copied during creation. Each part title is bounded to 65,536 bytes and cumulative directory strings are bounded by `Limits::MAX_DIRECTORY_STRING_BYTES`. On any failure before handle publication, the provider `context` remains owned by the host (`release` is not called). On success, an internal reference-counted lease owns `context` so sessions derived from the publication keep the provider alive even after `exr_publication_free`.
- **Documents and layouts**: `exr_publication_load`, `exr_layout_create*`, `exr_pager_next`, and `exr_toc_pages_create` transfer ownership of the returned handle to the caller (`exr_document_free` / `exr_layout_free`). `exr_document` handles returned by `exr_publication_load` and `exr_publication_cfi_resolve` record their originating `(publication_id, part)` tuple so `exr_publication_cfi_create*` rejects mismatched snapshots.
- **Borrowed views**:
  - `exr_publication_parts`, `exr_publication_navigation`, `exr_publication_toc`, `exr_publication_footnotes`, and `exr_publication_missing_targets` return pointers backed by the publication's arena; they remain valid until `exr_publication_free` (and `missing_targets` refreshes after `exr_publication_locate` / `exr_publication_target_at`).
  - `exr_pager_get` returns a borrowed `const exr_layout *` owned by the pager's resident LRU view list. Each resident page retains its pointer identity until evicted by cache capacity/budget, cache reconfiguration, or `exr_pager_free`.
  - `exr_session_get` returns borrowed `(const exr_document *, const exr_layout *)` pairs owned by the session's resident LRU view list. Cached parts keep their handle identities across cache hits until evicted by LRU capacity, `exr_session_set_budget`, `exr_session_set_hyphenator`, `exr_session_clear`, or `exr_session_free`.
  - `exr_txt_pager_create` takes ownership of the `exr_source` release obligation only on `EXR_OK`; failed or cancelled creation leaves the source with the host.

## Caching, checkpoints and positioning

- **Pagers (`exr_pager`)**: Both reflow document pagers and editable pagers manage a single resident LRU cache mirrored into `exr_layout` view handles. `exr_pager_set_cache` updates page count and byte budget and immediately evicts excess views. `exr_pager_set_checkpoints` configures snapshot intervals and byte budgets for backward/random page seeks without rebuilding from page 0.
- **Positioned layouts (`exr_layout_create_positioned`)**: Validates `struct_size`, page bounds, paint command indices, box flags (including `EXR_BOX_BORDER` invariants), and font availability before building an immutable layout whose explicit `exr_paint` order is preserved during `exr_render_page*`.
- **Layout configuration validation**: `exr_layout_config` page dimensions, margins, font size (`4..=256`), line height (`1..=5`), paragraph spacing (`0..=1024`), and minimum content area are checked before loading any publication part or starting layout.

## Reflowing illustrated books

An ordinary link to a chapter can begin with a Chinese chapter number.
The inferred chapter break skips the label of an `a[href]` link, including
nested spans. A named anchor without a destination can still mark a title.
Explicit heading markup and page breaks continue to follow the document.

An unresolved image has a default placeholder of 160 by 80 layout units.
A single dimension may reduce that size. Enlarging the placeholder requires
both dimensions, since there is no natural aspect ratio to infer the other
dimension from. Resolved images continue to use their own dimensions.

For a publication part whose decoded illustrations exceed the whole-layout
budget, a reader can retry with a pager. Consume and free each page from
`exr_pager_next` as it arrives. Use a fresh pager for `exr_pager_get` when
the reader needs random access. Each page must still fit the image budget.
The document and its font have to stay alive while a pager uses them.

Run `cargo test --locked -p exreader-reflow --test flow_ranges --test flow_fragments`
in the Rust workspace to exercise both layout paths.

## Callback re-entry and borrow safety

- Publication, pager, and session handles are wrapped in `RefCell` guards (`borrow_book`, `borrow_pager`, `borrow_pager_mut`, `borrow_session`, `borrow_session_mut`).
- Any re-entrant SDK call from a host callback (`load`, `read_at`, `cancelled`, `progress`, or `exr_pager_read_text` sink) into the active handle is rejected with `EXR_ARGUMENT` instead of aliasing mutable Rust state.
- Calling `exr_publication_free`, `exr_pager_free`, or `exr_session_free` from inside an active callback on that same handle is ignored while the borrow is live so in-flight requests cannot use-after-free.
- In `exr_pager_read_text`, the sink's returned `exr_status` determines whether streaming continues even if the sink itself reused the lent `exr_error` slot for a rejected nested SDK call.

## CFI sentinel handling

- All CFI resolution and point-mapping APIs (`exr_document_cfi_point_at`, `exr_document_cfi_point_offset`, `exr_document_cfi_path_resolve`, `exr_document_cfi_resolve`, `exr_document_cfi_range_resolve`, `exr_publication_cfi_resolve`, `exr_pager_cfi_resolve`) initialize output slots to absent sentinels (`SIZE_MAX` for `node`, `offset`, `chapter`, `part`, and `0` for `side`) before validating or executing. Failed or cancelled queries never leave node `0` or offset `0` in caller outputs.

## Verification and reproduction

Build and run the Rust ABI regression suite from `rust/`:

```powershell
cargo build --locked -p exreader-abi
cargo test --locked -p exreader-abi --test layout_abi
cargo clippy --locked -p exreader-abi --no-deps --all-targets -- -D warnings
```

Run unmodified MSVC C/C++ host suites against a copied `exreader_abi.dll` and `exreader_abi.dll.lib` (see `abi.md` for compile flags).

### Measured outcomes (Windows x64 MSVC)

- **Rust regression suite (`layout_abi.rs`)**: 8/8 tests pass (re-entrant free protection for pager/publication/session, TXT source ownership on failure, CFI absent-location sentinels, text-sink status isolation, invalid page option rejection, oversized part title rejection, and session LRU handle identity preservation).
- **C/C++ hosts passing**: `test_cfi` (834 checks), `test_cfi_compat` (all 6 scenarios: parse, invalid, mapping, roundtrip, cross, contracts), `test_chapter_reader` (both `default` with 35,976 checks and `oversized` with 90 checks), `test_checkpoints` (4,944 checks), `test_control` (108 checks), `test_batch`, `test_toc_page` (22,463 checks), `test_locate_report` (entries + reset), `test_navigation` (128 checks), `test_positioned` (18,083 checks), `test_style_footnotes` (styles, footnotes, anchors, toc), `test_publication_index` (all 7 scenarios), `test_document_search` (all 6 scenarios), `test_content_ranges` (all 5 scenarios), `test_core_component`, `test_dll_unload` (64 checks), and `sdk_cpp/main.cpp` (basic mode).

See [table layout and pagination](tables.md) for grid limits and the C++ checkpoint test with both a font and a multi-page EPUB.

### Cross-layer regression checks

Run `test_cfi_text` for cancellation during assertion resolution and `test_lazy`
for oversized lines and image boundaries. Check navigation and cache behavior
with `test_toc`, `test_budget`, `test_page_cache` and `test_pager`.
