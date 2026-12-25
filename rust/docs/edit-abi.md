# Editable DOCX C ABI

The Rust SDK exports all **46 of 46** functions declared by [edit.h](../../include/exr/edit.h). The compiler checks every exported signature against the generated contract types. Consumers use the unchanged public headers with the native `exreader_abi` library.

| Functions | Count | Runtime checks |
| --- | ---: | --- |
| Defaults, create, free, open, read, write | 6 | C seed copies, C++ disk round-trip, Python ZIP/XML verification |
| Block, section and part views, memory use | 6 | Snapshot equality, history retention, nested pointer identity |
| Header/footer text and flags | 4 | L13 inheritance, variants, fields, settings and strict namespaces |
| Paragraph and run commands | 7 | UTF-8 boundaries, split, insert, replace, formatting, aliasing, deletion |
| Footnotes | 5 | Body and cell references, renumbering, rollback and package round-trip |
| Table and cell commands and views | 10 | L03, E3 and E4 row, grid, cell and protection cases |
| Image insertion, deletion and position | 3 | E5 PNG, JPEG, GIF, BMP, VML and imported drawing anchors |
| Begin, commit, rollback, undo and redo | 5 | Transaction ownership, first-error retention, exact history depth |

## Ownership

Serialize access to each document. A seed is deep-copied. Block IDs survive unrelated mutations. Nested table arrays, text and immutable payloads are associated with the specific model block allocation. The bridge can reuse these projections when undo brings a block back. Weak references let the model release old allocations when history entries expire. Hosts should reacquire borrowed views after changes as prescribed in the header. Only a live image view belonging to the supplied document is accepted for position queries.

A transaction belongs to one document. A failed command latches its first error, including invalid wire arguments. A failed commit rolls the group back. Commit and rollback consume their handles. Freeing the document also releases an open transaction. Release successful DOCX and header/footer output buffers with `exr_free`. The model can open an empty document for editing. The reading API still requires displayable content.

## Reproduce

From the repository root in an x64 MSVC developer PowerShell session, use the Rust SDK and run the original consumer suites.

```powershell
Push-Location rust
$env:CARGO_TARGET_DIR = "$PWD/target"
cargo build --locked -p exreader-abi
cargo test --locked -p exreader-abi --test edit_abi
cargo test --locked -p exreader-formats --test docx_edit_tests --test formats_tests
Pop-Location

$root = "$PWD"
$dll = "$root/rust/target/debug/exreader_abi.dll"
$lib = "$dll.lib"
Push-Location rust/target/debug
cl /nologo /std:c11 /utf-8 /MD /I"$root/include" "$root/tests/test_docx_edit.c" $lib psapi.lib
cl /nologo /std:c11 /utf-8 /MD /I"$root/include" "$root/tests/test_table_history_l03.c" $lib
cl /nologo /std:c++17 /utf-8 /EHsc /MD /I"$root/include" "$root/rust/crates/exreader-abi/tests/edit_consumer.cpp" $lib
foreach ($case in 'insert','split','para-props','run-props','delete','transaction','rollback','history','preservation','boundaries','mixed','benchmark') {
    ./test_docx_edit.exe $case
    if ($LASTEXITCODE) { throw $case }
}
./test_table_history_l03.exe
./edit_consumer.exe edit-roundtrip.docx
Pop-Location

foreach ($case in 'roundtrip','parts','unknown','sections','properties','edits','split','namespaces','section-scope','section-edits','section-boundaries','new','errors') {
    python -B tests/test_docx_edit_io.py --library $dll $case
    if ($LASTEXITCODE) { throw $case }
}
python -B tests/test_docx_edit_table_image.py --library $dll all
foreach ($name in 'edit_e3','edit_e4','edit_images_e5','edit_insert_run','edit_footnotes','header_footer','editor_e2e') {
    python -B "tests/test_docx_$name.py" --library $dll
    if ($LASTEXITCODE) { throw $name }
}
python -B tests/docx/check_realworld_matrix.py --library $dll --strict
```

The standalone editor checks passed all 12 C scenarios, L03, the C++ host and three in-process ABI tests. The Python checks passed 13 I/O groups, 14 table and image groups, seven additional suites and the strict matrix. All 30 fixtures passed 18 metrics each, both unchanged and edited, for 540/540 cells in each matrix. The C allocator-injection tests include private C implementation files and do not exercise a public SDK binary.

For incremental layout behavior and work counters see [editable reflow](reflow.md).
