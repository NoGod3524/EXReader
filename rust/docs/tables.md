# Table layout and pagination

The Rust reflow engine builds a grid from table sections, rows and cells in
[table.rs](../crates/exreader-reflow/src/layout/table.rs). It tracks spans before
[sizing columns](../crates/exreader-reflow/src/layout/table/sizing.rs). Automatic
layout measures cell contents, including nested tables. Fixed layout uses
column and first-row constraints. Separate borders use horizontal and vertical
spacing. Collapsed borders share an edge, with conflicts resolved in
[borders.rs](../crates/exreader-reflow/src/layout/table/borders.rs).

## Pagination and drawing

A row span couples the rows it crosses. The engine lays out this group together,
aligns the cells, and chooses page cuts that avoid splitting lines where possible.
A continuation retains the position in the group for the next page. A repeated
header must leave at least one eighth of the page for body content. Border
segments are emitted for the rows visible on each page. The renderer draws the
gap in a double rule from the double-border flag. Very short segments whose
aspect ratio reverses the apparent edge direction are split during layout.

A horizontal fixed-layout row can stream text in 4096-byte chunks when a cell
exceeds 4096 bytes. This path requires separate borders, no header, a single
uncoupled row with automatic height, and one text leaf per cell with automatic
height and top or baseline alignment. Other rows use the group layout path.

The grid limits are 64 columns, 4096 rows, 4096 cells and 8 levels of nesting.
The pagination guard is 65,536 pages. A group has a virtual block extent of
1,000,000 CSS pixels. The 128 active float cursors include surrounding floats
and floats in nested cells. Clearing floats releases capacity for later content.

## Reproduction

From the Rust workspace run

~~~powershell
cargo test --locked -p exreader-reflow --test reflow_tests --test table_layout_tests
cargo clippy --locked -p exreader-reflow --no-deps --all-targets -- -D warnings
cargo build --locked -p exreader-abi
~~~

For native checks, build the original hosts against the public headers and the
Rust import library. Place the matching Rust DLL beside the executables. Set
`$hostDir` to that directory and run from the Rust workspace.

~~~powershell
$fixtures = (Resolve-Path ../tests/fixtures).Path
foreach ($name in 'border_edges','rtf_table','table_alignment','table_border',
    'table_columns','table_dashed','table_fragments','table_header',
    'table_intrinsic','table_spacing') {
    & "$hostDir/test_$name.exe" $fixtures
    if ($LASTEXITCODE) { throw "$name failed ($LASTEXITCODE)" }
}
& "$hostDir/test_table_history_l03.exe"
if ($LASTEXITCODE) { throw "table history failed ($LASTEXITCODE)" }
& "$hostDir/sdk_cpp_main.exe" "$fixtures/fonts/primary.ttf" "$fixtures/table-fragments-12.epub"
if ($LASTEXITCODE) { throw "C++ consumer failed ($LASTEXITCODE)" }
~~~

The two arguments enable the [C++ consumer](../../tests/sdk_cpp/main.cpp) path
that seeks page 20, returns to page 2, renders a 180 by 100 bitmap and checks
checkpoint restoration. It also checks streamed chapter bytes against the
projection length. See [layout ABI](layout-abi.md) for handle lifetimes.
