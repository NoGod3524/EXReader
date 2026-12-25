# PDF Annotation Appearances and Optional Content Rendering

`exreader-pdf` composes a disposable, page-local PDF revision whenever a rendered or drawn page has annotations or optional-content configuration. Original document bytes and exported incremental revisions are never modified.

## Existing `/AP` Normal Appearances

- Normal appearance lookup reads `/AP /N`. When `/N` is a state dictionary, the active state is chosen from `/AS` (preserving NUL-escaped names) or, for AcroForm `/Widget` annotations with `/NeedAppearances true` or absent `/AS`, from the inherited `/V` name. An empty `/AP /N << >>` or `/AP /N null` falls through to synthesis; a non-empty state dictionary with a missing or unmatched state paints nothing.
- Existing Form streams are validated strictly before interpretation: non-zero `/BBox` (with `[0 0 0 0]` skipped cleanly), invertible `/Matrix`, `/Subtype /Form`, `/FormType 1`, dictionary `/Resources`, boolean `/Group` flags (`/I`, `/K`), and balanced `q`/`Q` and `BT`/`ET` operators.
- Form streams omitting `/Resources` inherit the page's effective `/Resources` dictionary.
- Annotation flags `/F` enforce `Hidden` (bit 2), `NoView` (bit 6), `Invisible` (bit 1 for non-standard subtypes), `NoZoom` (bit 4), and `NoRotate` (bit 5). `NoZoom` and `NoRotate` anchor the upper-left corner `(x0, y1)` in PDF space so full-page renders and arbitrary non-aligned tiles agree pixel-for-pixel.

## Appearance Synthesis

When a supported annotation subtype omits a usable `/AP /N` stream, `exreader-pdf` synthesizes a Form XObject in the disposable view:

- **Text markup** (`Highlight`, `Underline`, `StrikeOut`, `Squiggly`): `Highlight` paints convex quad hulls in a single nonzero-winding fill with `/BM /Multiply` and `/CA` opacity so underlying black ink survives and overlapping quads do not double-apply alpha. Line markups support Z-order, perimeter-order, and rotated quads, rejecting malformed `/QuadPoints` (`EXR_FORMAT`) and excessive squiggly interval counts (`EXR_LIMIT`).
- **Geometry** (`Square`, `Circle`, `Polygon`, `PolyLine`, `Ink`, `Line`): supports DeviceGray, DeviceRGB, DeviceCMYK, and empty transparent (`[]`) `/C` and `/IC` arrays, `/BS` widths, solid/dashed/beveled/inset/underline borders, single-point and repeated-point `Ink` taps, line endings (`/LE`), and coordinate/vertex budgets.
- **Text and stamps** (`FreeText`, `Stamp`) and **AcroForm widgets** (`Tx`, `Ch`, `Btn`): walks `/Parent` with cycle detection (`EXR_FORMAT`), inherits `/FT`, `/Ff`, `/V`, `/DA`, `/Q`, `/MaxLen`, `/Opt`, and `/DR /Font` (falling back to `/AcroForm` and page `/Resources`). Supports password masking, comb cells across the full widget width, choice display labels and `/I` indices, borderless `/MK << >>` widgets, beveled/inset borders, checkboxes, and radio groups (`/Opt`, `/AP /N` states, `/Kids` indices, stale `/AS`).
- **Fonts**: inherited simple PDF fonts from `/DR /Font` or page `/Resources /Font` are used directly for printable ASCII runs when embedded or permitted. Otherwise, glyph outlines are emitted via `skrifa` from the host fallback font chain and, on native targets only, the bundled Noto Sans Regular face (SIL OFL 1.1). On `wasm32` without a host fallback font, borders and shapes still render while fallback glyph text is omitted.

## Optional Content and Cache Invalidation

- Visibility expressions (`/VE`) on `/OCMD` dictionaries are validated and evaluated without short-circuiting malformed operands. Cycles and invalid operators/arity/operands return `EXR_FORMAT`; nesting beyond 64 levels or more than 4,096 operands returns `EXR_LIMIT`. A `/VE null` entry falls back to `/P` and `/OCGs`.
- Page `/Resources` (`/Properties`, `/XObject`, `/Pattern`, and `/ExtGState /SMask /G`) and kept annotation appearance streams have their `/OCMD` memberships rewritten in the disposable view so layer toggles and radio groups (`RBGroups`) update both page content and annotation rendering identically on `PdfDocument` and sparse `PdfSourceDocument`.
- Calling `set_layer_visibility` increments the OCG revision and clears cached page overlays. Failed or cancelled overlay builds never populate the cache.

## Drawing Sink Contract

`exreader-abi`'s `pdf_draw` adapter maps `hayro-interpret` paths into device coordinates (preserving `stroke_matrix` for stroked paths), skips absent `exr_draw_sink::state` callbacks, and dispatches `EXR_DRAW_SAVE`/`EXR_DRAW_RESTORE` even for state-only observers with no clip callback.
