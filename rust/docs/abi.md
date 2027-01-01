# Native C ABI

The native Rust library exports **533 of 533** public SDK functions across all public headers, including structured documents, conversion, TXT streams, 7Z, OPDS, dictionaries, fixed-page providers, PDF, canvas drawing, fonts, shaping, hyphenation, layout, rendering, [editable DOCX](edit-abi.md), [editable reflow](reflow.md), and [audio, SQLite library and text index](library-audio-abi.md). Use the original C headers with the Rust static or shared library.

`exr_fixed_open` opens a PDF, CBZ, PPT or PPTX by path. For owned input, call `exr_fixed_open_memory` with the appropriate format. A PDF range reader can use `exr_fixed_open_source` with a cache budget and chunk size. Keep the callback and context alive until `exr_fixed_free`. The reader requests the page directory and content as needed. Authentication and some document-wide operations can require the complete file. The [Rust PDF API](pdf.md) describes the corresponding reader.

For repeated exact searches on one fixed document, pass the previous
`exr_search_match.end` to `exr_document_search`. Use `start + 1` to include
overlapping hits. Offsets count UTF-8 bytes across pages, including empty
pages with no intervening separator. The handle remembers the page where
the hit began and reloads it on continuation. It keeps no copy of the text.
Start at zero after a provider edit that changes earlier offsets.
Rust callers can use `FixedSearchCursor::find` or collect non-overlapping
hits in one pass with `FixedDocument::search_all` and `SearchOptions::exact()`.

## Build and link

From `rust/`, run the following in an x64 MSVC developer shell.

```powershell
cargo build --locked -p exreader-abi
cargo test --locked -p exreader-abi
cargo clippy --locked -p exreader-abi --all-targets -- -D warnings
python -B crates/exreader-abi/tools/verify.py signatures layout exports static
```

The default `icc` feature converts colors with ICC profiles, like `EXR_ENABLE_ICC=ON` in the root `CMakeLists.txt`. It statically links LittleCMS. Add `--no-default-features` to the Cargo commands for a library without it. Both builds export the same functions. Without ICC, CMYK uses an arithmetic approximation. Running original clients needs the options in [Selecting a build](#selecting-a-build).

Include the original headers from the repository's `include/` directory. The shared build produces `target/debug/exreader_abi.dll` and its import library `exreader_abi.dll.lib`. Link that import library and load the matching DLL at runtime. For a static build, define `EXR_STATIC` and link `exreader_abi.lib` with the Rust target's native system dependencies. The tested MSVC link adds `userenv.lib ws2_32.lib bcrypt.lib ntdll.lib advapi32.lib shell32.lib winmm.lib`. Each host must use one implementation for the lifetime of its objects.

## Export inventory

| Header in `include/exr/` | Rust exports | SDK declarations |
| --- | ---: | ---: |
| `audio.h` | 76 | 76 |
| `base.h` | 8 | 8 |
| `core.h` | 0 | 0 |
| `dictionary.h` | 6 | 6 |
| `document.h` | 69 | 69 |
| `edit.h` | 46 | 46 |
| `font_manager.h` | 12 | 12 |
| `formats.h` | 29 | 29 |
| `graphics.h` | 25 | 25 |
| `layout.h` | 107 | 107 |
| `library.h` | 50 | 50 |
| `opds.h` | 5 | 5 |
| `pdf.h` | 22 | 22 |
| `pdf_edit.h` | 20 | 20 |
| `reflow.h` | 5 | 5 |
| `render.h` | 5 | 5 |
| `text.h` | 39 | 39 |
| `textindex.h` | 9 | 9 |
| `version.h` | 0 | 0 |
| **Total** | **533** | **533** |

All 533 declared SDK functions are exported in `exreader_abi.dll`. The export check compares the DLL symbol table with the functions in registered Rust modules and fails for any missing, unexpected, or undeclared SDK export. See [library-audio-abi.md](library-audio-abi.md) for verification details on the 135 audio, SQLite library, and text index exports.

## Lifetime and callback rules

- The host supplies aligned, live input ranges and separate writable output slots. Use UTF-8 for C strings. Use the supplied length for fixed text, which can contain NUL bytes.
- Opaque handles own their Rust data. Document views stay valid until the document is freed. A TXT paragraph view lasts until the next cursor operation. The dictionary metadata view lasts until dictionary release. Serialize calls on a handle, and keep dictionaries on their owning thread.
- Free owned results with their documented SDK function. For example, release navigation with `exr_navigation_free`, bitmap storage with `exr_bitmap_free`, and individual exported buffers with `exr_free`. A nested string belongs to its enclosing allocation. Keep the returned root pointer unchanged and release each allocation once.
- Callbacks run synchronously. Keep contexts live, and prevent exceptions, unwinding, or reentry into the active handle. TXT sources remain host-owned. A successful 7Z source open or fixed provider creation transfers the release obligation. Failed opens leave the context with the host.
- `exr_font_create` copies its inputs. `exr_font_create_borrowed` retains one host lease for all faces. Descriptors can be discarded after creation. Keep the bytes immutable until the last dependent font, layout or PDF releases the lease. The callback fires once on that thread and never on failed creation. `exr_font_source` returns a borrowed view valid for the lifetime of the font. Memory document inputs are copied during open. A copied PDF form, annotation, navigation or text snapshot remains valid after the document closes.
- Drawing commands borrow paths, image samples and styles for the duration of the callback. Keep the originating canvas alive while using a canvas sink. Drawing failures propagate to `exr_canvas_take`. Free a failed canvas and create a new one.
- Initialize versioned structs to zero, set `struct_size` to the available storage size, and populate the required prefix. The original fixed render call reads through `control` only. Pass a current options object for extended render and tile calls.
- The boundary checks handle type, null pointers, shape, and arithmetic limits. The host must still provide valid memory. The Rust error boundary catches unwinding panics in SDK code. Process aborts and host memory faults remain outside that mechanism.

## Verification

`tools/verify.py` emits probes under `rust/target/abi-consumers`. Its `signatures` mode compares C++ types from the published headers against the Rust function and callback declarations. Its `layout` mode compiles the original ABI prefix assertions and compares C and Rust record sizes, alignments, and field offsets. The `exports` mode reads the actual DLL export table. The `consumers` mode builds C and C++ programs against the Rust import library, runs them on original fixtures, and reports the union of imported SDK names. Import counts measure interface coverage. Behavioral checks use the consumers’ assertions.

The C++ consumer exercises cross-page search with empty and failing pages, character geometry, provider metadata ownership, extended drawing, full versus tile pixels, rendering limits, TXT short reads, EPUB edits, CFI vectors, and CFI location round trips. Rust boundary tests exercise uninitialized outputs, wrong handle types, callbacks, sized text containing NUL, and the original provider prefix.

### Selecting a build

`--bin` names the directory containing `exreader_abi.dll` and `exreader_abi.dll.lib`, for example a release build. The `static` mode also needs `exreader_abi.lib` there. The `signatures` and `layout` modes need no built library. Clients and temporary files go to `rust/target/abi-consumers`. Give concurrent runs separate `--out` directories, because the files in an output directory are overwritten.

A default build uses ICC and needs `--icc` for the `consumers` and `corpus` modes, together with a static LittleCMS and miniz. These libraries serve only the test clients. Running `verify.py` without a mode includes `consumers`.

```powershell
cargo build --release --locked -p exreader-abi
$deps = 'path/to/dependencies'
$icc = @(
    '--icc',
    '--lcms-include', "$deps/lcms/include",
    '--lcms-lib', "$deps/lcms-build/exr_lcms.lib",
    '--miniz-include', "$deps/miniz",
    '--miniz-include', "$deps/miniz-build",
    '--miniz-lib', "$deps/miniz-mt/miniz.lib"
)
python -B crates/exreader-abi/tools/verify.py signatures layout exports static consumers corpus --bin target/release --out target/abi-release @icc
```

A build without ICC omits these options.

```powershell
cargo build --release --locked -p exreader-abi --no-default-features --target-dir target/noicc
python -B crates/exreader-abi/tools/verify.py signatures layout exports static consumers corpus --bin target/noicc/release --out target/abi-noicc
```

The ICC options have the same meaning as in the [native client runner](native-tests.md#icc-builds--icc-构建). The affected clients are `canvas_cmyk` in `consumers` and `fixed_pdf`, `native_inks`, `pdf_color`, `pdf_groupcs`, `pdf_intent`, `pdf_matte` and `pdf_shading_mesh7` in `corpus`. They are compiled with `EXR_ENABLE_ICC=1` and the runtime of the supplied libraries. Every other client, fixture and argument is identical in both modes. Before compiling, the tool paints DeviceCMYK through the DLL and stops if the measured colors do not match the selected mode.

`python -B crates/exreader-abi/tools/test_verify.py` checks option handling and compile commands without a compiler or a built library.

### Results on Windows x64 with MSVC

- An earlier 280-export build was used for the following import coverage measurement. The combined import tables of the default consumers contained 250, covering all 234 non-editor exports and 16 editor exports. The separate [editor checks](edit-abi.md) exercise the other editing operations. The static archive linked and ran the original viewport consumer, passing 43 assertions.
- C++ type checks matched 533 functions, 40 callbacks and 994 fields. C and Rust agreed on size and alignment for all 176 public concrete records and on 994 field offsets. All 33 opaque records correspond to forward declarations.
- The default consumers passed 33 unmodified C programs and three C++ hosts. The Python drivers covered four dictionary groups and five PDF groups for search, scans, encryption, contracts and coordinates. The 52 Rust tests across the ABI and PDF packages included a compiled documentation example.
- The engine C++ host passed 119 checks, including font selection and variation, glyph palettes and bitmap ownership, canvas failure propagation, form edits, PDF vector callbacks and file opens for CBZ, PPT and PPTX. The other C++ hosts exercised 533 independent SDK assertions and an editable DOCX file round trip.
- With an 8 KiB cache, the range-source host read 1,742 bytes through page zero of the 3,153,614-byte ordinary PDF and 1,536 bytes through page zero of the 3,153,508-byte linearized PDF. The reader-layer host compared 172 tiles and 10,752 RGBA pixels. Tests for a seven-page document verified that an invalid final crop fails locally while earlier pages remain readable.
- The native PDF hosts passed 991 authentication, 492 annotation-writing and 2,878 metadata-writing checks. Navigation covered structure cycles, nested marked-content scopes and link targets. The hybrid slide-deck host rendered all 15 pages.
- The 7Z host tests observed zero reads at the body start during listing of a solid archive, one on the first extraction, and no additional body-start reads on repeat extraction. The shared reader caches one verified block up to 8 MiB. The Rust borrowed-source convenience API still snapshots its input to avoid borrowing past the call.
- Target-sized fields are represented using `usize` and pointers. The native checks above cover x64 MSVC. Re-run the layout and signature probes with matching Rust and host compilers before distributing a different target.

### Historical corpus comparison

Run `python -B crates/exreader-abi/tools/verify.py corpus` for the additional PDF and shaping comparison. It runs all 34 hosts, including 12 from the default suite, and exits with a failure if any host fails. An earlier build passed 12 of 34. The other 22 exposed these differences.

- `fixed_pdf`, `pdf_ccitt`, `pdf_fastpath` and `pdf_shading` disagreed on missing-font handling, malformed image or shading errors, or the work charged to a small tile.
- `pdf_appearance`, `pdf_ap_synthesis`, `pdf_markup` and `pdf_type3` showed differences in annotations or glyph pixels.
- `alpha_source`, `mask_functions`, `mask_scope`, `native_inks`, `pdf_groupcs`, `pdf_intent`, `pdf_matte`, `pdf_shading_mesh7`, `zero_opacity`, `blend` and `pdf_color` disagreed on transparency, shading or color output.
- `pdf_parity`, `ot_variation` and `shaping` showed a text-spacing difference, a glyph substitution difference and a missing vertical advance in a horizontal run.

A PDF draw sink receives vector paths, glyph outlines and image commands. Custom mesh shading is unsupported. See [presentation drawing](presentations.md) for path, image and text callbacks in PPT and PPTX. A fixed document's memory estimate excludes some renderer, decoder and font allocations.

## Refresh generated declarations

Ordinary builds use the checked-in declarations. To regenerate them, install bindgen-cli 0.73.2, libclang, rustfmt and Python 3.10 or newer. Make `bindgen` available on PATH or set `BINDGEN` to its executable. Set `LIBCLANG_PATH` if libclang needs an explicit search directory. In a developer shell with the MSVC and Windows SDK include paths configured, run from `rust/`.

```powershell
python -B crates/exreader-abi/tools/generate.py
cargo fmt -p exreader-abi
cargo build --locked -p exreader-abi
python -B crates/exreader-abi/tools/verify.py signatures layout exports static
```

Any additional generator arguments are passed to clang, for example repeated `-isystem` arguments for the compiler, UCRT and shared SDK include directories. Generation reads `exreader.h`, `exr/dictionary.h`, `exr/opds.h` and `exr/reflow.h`. It verifies the public symbol set and the opaque-handle list, then writes layout definitions to `raw.rs` and function pointer aliases to `contracts.rs`. Each export has a compile-time assignment to its corresponding alias. The generator groups repeated libclang diagnostics about builtin types and unresolved references. Run the independent host checks after regeneration, especially when changing target or compiler. Pointer counts and offsets use target-sized Rust types.
