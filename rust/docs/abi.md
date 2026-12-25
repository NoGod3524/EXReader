# Native C ABI

The Rust library implements the first 118 entry points of the public SDK. They cover structured documents, format conversion, streaming TXT, 7Z, OPDS, dictionaries, fixed-page host providers, selections, search, and CFI mapping. A host supplies drawing or text callbacks to `exr_fixed_create`. Opening a PDF through the C ABI requires additional functions from `pdf.h`. Use the [Rust PDF API](pdf.md) for that workflow in this batch.

## Build and link

From `rust/`, run the following in an x64 MSVC developer shell.

```powershell
cargo build --locked -p exreader-abi
cargo test --locked -p exreader-abi
cargo clippy --locked -p exreader-abi --all-targets -- -D warnings
python -B crates/exreader-abi/tools/verify.py
```

Include the original headers from the repository's `include/` directory. The shared build produces `target/debug/exreader_abi.dll` and its import library `exreader_abi.dll.lib`. Link that import library and load the matching DLL at runtime. For a static build, define `EXR_STATIC` and link `exreader_abi.lib` with the Rust target's native system dependencies. The tested MSVC link adds `userenv.lib ws2_32.lib bcrypt.lib ntdll.lib advapi32.lib shell32.lib`. Each host must use one implementation for the lifetime of its objects.

## Export inventory

| Header in `include/exr/` | Rust exports | SDK declarations |
| --- | ---: | ---: |
| `audio.h` | 0 | 76 |
| `base.h` | 8 | 8 |
| `core.h` | 0 | 0 |
| `dictionary.h` | 6 | 6 |
| `document.h` | 69 | 69 |
| `edit.h` | 0 | 46 |
| `font_manager.h` | 0 | 12 |
| `formats.h` | 29 | 29 |
| `graphics.h` | 1 | 25 |
| `layout.h` | 0 | 107 |
| `library.h` | 0 | 50 |
| `opds.h` | 5 | 5 |
| `pdf.h` | 0 | 22 |
| `pdf_edit.h` | 0 | 20 |
| `reflow.h` | 0 | 5 |
| `render.h` | 0 | 5 |
| `text.h` | 0 | 38 |
| `textindex.h` | 0 | 9 |
| `version.h` | 0 | 0 |
| **Total** | **118** | **532** |

The single graphics export is `exr_draw_style_defaults`, used by the fixed-page provider example. The remaining 414 functions have declaration-only contracts. Linking a host that calls any of those functions needs a later ABI batch.

## Lifetime and callback rules

- The host supplies aligned, live input ranges and separate writable output slots. Use UTF-8 for C strings. Use the supplied length for fixed text, which can contain NUL bytes.
- Opaque handles own their Rust data. Document views stay valid until the document is freed. A TXT paragraph view lasts until the next cursor operation. The dictionary metadata view lasts until dictionary release. Serialize calls on a handle, and keep dictionaries on their owning thread.
- Free owned results with their documented SDK function. For example, release navigation with `exr_navigation_free`, bitmap storage with `exr_bitmap_free`, and individual exported buffers with `exr_free`. A nested string belongs to its enclosing allocation. Keep the returned root pointer unchanged and release each allocation once.
- Callbacks run synchronously. Keep contexts live, and prevent exceptions, unwinding, or reentry into the active handle. TXT sources remain host-owned. A successful 7Z source open or fixed provider creation transfers the release obligation. Failed opens leave the context with the host.
- Initialize versioned structs to zero, set `struct_size` to the available storage size, and populate the required prefix. The original fixed render call reads through `control` only. Pass a current options object for extended render and tile calls.
- The boundary checks handle type, null pointers, shape, and arithmetic limits. The host must still provide valid memory. The Rust error boundary catches unwinding panics in SDK code. Process aborts and host memory faults remain outside that mechanism.

## Verification

`tools/verify.py` emits probes under `rust/target/abi-consumers`. Its `signatures` mode compares C++ types from the published headers against the Rust function and callback declarations. Its `layout` mode compiles the original ABI prefix assertions and compares C and Rust record sizes, alignments, and field offsets. The `exports` mode reads the actual DLL export table. The `consumers` mode builds C and C++ programs against the Rust import library, runs them on original fixtures, and reports the union of imported SDK names. Import counts measure interface coverage. Behavioral checks use the consumers’ assertions.

The C++ consumer exercises cross-page search with empty and failing pages, character geometry, provider metadata ownership, extended drawing, full versus tile pixels, rendering limits, TXT short reads, EPUB edits, CFI vectors, and CFI location round trips. Rust boundary tests exercise uninitialized outputs, wrong handle types, callbacks, sized text containing NUL, and the original provider prefix.

### Results on Windows x64 with MSVC

- The DLL exported 118 SDK names. The combined import tables of the tested consumers contained all 118. The static archive linked and ran the original viewport consumer, passing 43 assertions.
- C++ type checks matched 532 functions, 40 callbacks and 994 fields. C and Rust agreed on size and alignment for all 176 public concrete records and on 994 field offsets. All 33 opaque records correspond to forward declarations. The original `test_abi.c` prefix assertions compiled independently.
- Fifteen unmodified C programs passed. They include `test_fixed`, `test_fixed_text`, `test_viewport`, `test_opds`, `test_annotation`, `test_anchor`, `test_html_raw`, `test_rtf_fallback`, `test_export_xml`, `test_mobi`, `test_convert_component`, `test_sevenz`, the `bounded_txt_scan` and `txt_anchor_resolve` checks, and `dictionary_probe` with all four local Python groups.
- The independent C++ consumer passed 532 assertions, including 25 valid and 38 invalid syntax vectors. Rust tests passed for the ABI, core and formats crates.
- The 7Z host tests observed zero reads at the body start during listing of a solid archive, one on the first extraction, and no additional body-start reads on repeat extraction. The shared reader caches one verified block up to 8 MiB. The Rust borrowed-source convenience API still snapshots its input to avoid borrowing past the call.
- Target-sized fields are represented using `usize` and pointers. The native checks above cover x64 MSVC. Re-run the layout and signature probes with matching Rust and host compilers before distributing a different target.

## Refresh generated declarations

Ordinary builds use the checked-in declarations. To regenerate them, install bindgen-cli 0.73.2, libclang, rustfmt and Python 3.10 or newer. Make `bindgen` available on PATH or set `BINDGEN` to its executable. Set `LIBCLANG_PATH` if libclang needs an explicit search directory. In a developer shell with the MSVC and Windows SDK include paths configured, run from `rust/`.

```powershell
python -B crates/exreader-abi/tools/generate.py
cargo fmt -p exreader-abi
cargo build --locked -p exreader-abi
python -B crates/exreader-abi/tools/verify.py
```

Any additional generator arguments are passed to clang, for example repeated `-isystem` arguments for the compiler, UCRT and shared SDK include directories. Generation reads `exreader.h`, `exr/dictionary.h`, `exr/opds.h` and `exr/reflow.h`. It verifies the public symbol set and the opaque-handle list, then writes layout definitions to `raw.rs` and function pointer aliases to `contracts.rs`. Each export has a compile-time assignment to its corresponding alias. The generator groups repeated libclang diagnostics about builtin types and unresolved references. Run the independent host checks after regeneration, especially when changing target or compiler. Pointer counts and offsets use target-sized Rust types.
