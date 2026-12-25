# Python PDF bookmark library

The Python binding loads two dynamic libraries from the wheel's
`exreader/_native/` directory. Its PDF table of contents uses the separate
`exreader-outline` library. The ordinary SDK exports remain in `exreader`.
The private crate links the Rust PDF and core crates directly.

## Build and stage

Run these commands in the Rust workspace on the target platform.

```sh
cargo build --locked --release -p exreader-outline
cargo test --locked -p exreader-outline
```

Copy the appropriate artifact beside the main SDK library in the **staged**
Python package. Cargo writes it under `target/release/` or the equivalent
target-triple output directory. The wheel loader expects a hyphen.

| Platform | Cargo artifact | Installed file |
| --- | --- | --- |
| Windows | `exreader_outline.dll` | `exreader-outline.dll` |
| Linux | `libexreader_outline.so` | `libexreader-outline.so` |
| macOS | `libexreader_outline.dylib` | `libexreader-outline.dylib` |

Build both libraries for the same operating system and CPU architecture as
Python. On Windows, `dumpbin /exports exreader-outline.dll` should list only
`exreader_read_outline`.

## Callback and lifetime

```c
typedef int (*outline_sink)(const char *title, size_t level, size_t page);
exr_status exreader_read_outline(const char *path, outline_sink sink, exr_error *error);
```

The path is a NUL-terminated UTF-8 string. The function runs synchronously.
Each callback borrows a NUL-terminated UTF-8 title for that invocation.
Copy a title before returning if it is needed later. The first level is
one, pages are zero-based, and `SIZE_MAX` denotes an unresolved or external
destination. A zero return stops traversal with `EXR_CANCELLED`. A missing
title omits that callback while retaining the depth of descendants.
The error record is optional.

The visitor resolves explicit destinations, local GoTo actions, legacy
catalog destination names and string keys in the destination name tree.
It uses the original page object directory even when the file is read through
a sparse source. Files above 128 MiB use the range reader up to 2,147,483,647
bytes. The range reader's own resource limits still apply to materialized
objects and snapshots.

## Limits and verification

Repeated bookmark nodes and malformed title types return `EXR_FORMAT`.
The visitor counts all nodes, including untitled parents, and enforces 64
levels, 10,000 entries, 64 KiB per encoded or decoded title and 8 MiB of
decoded titles in total. Destination name lookup allows keys up to 4,096
bytes, 32 tree levels and 1,048,576 work units shared by the document.
The main SDK navigation API keeps its existing independent limits.

The [Rust regressions](../crates/exreader-outline/tests/bookmarks.rs)
exercise both ordinary and sparse documents. The
[FFI tests](../crates/exreader-outline/src/tests.rs) use the Python binding's
bookmark fixture. From a staged checkout with the native libraries, font and
Python dependencies installed, run the original binding suite from its root.

```sh
python -B -m pytest -p no:cacheprovider -q --tb=short bindings/python/tests/test_exreader.py
```
