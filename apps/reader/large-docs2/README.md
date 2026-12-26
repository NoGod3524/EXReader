# Source-backed fixed documents for 2.0

Use the C ABI in `large_docs2.h` from JNI, Swift or Objective-C++. This module requires the PDF/CBZ and library components of SDK 3.42.0. Keep existing small-file paths. The source ceiling is 134217728 bytes. Decoder, archive member, page and SDK work limits still apply.

## Integration

- **Android** — In `examples/android/app/src/main/cpp/CMakeLists.txt`, add this directory with an explicit binary directory after the SDK package lookup and link `exreader2_large_docs` to `exreader_host` (the library owning the C JNI handles). Alternatively compile `large_docs2.cpp` directly into that target with C++20. Keep `exreader_host_jni.c` as C. Link the SDK once via `EXReader::exreader` and use the C++ linker. In `ExReader2Activity`, stream SAF input into private staging. Route large books through `NativeLibrary` and `FixedSession` before reading any byte array. Use the live SDK book ID and library. Derive base scale from the viewport, skip the full-resolution width probe and request just the current matrix for `ReaderView`. Feed the returned stride-aware RGBA and transformed text quads to the existing page pipeline.
- **Apple** — Compile the source as C++20 and expose the header in the bridging header or module map alongside the same SDK. In `apps/reader/apple2/Sources/ReaderEngine.swift`, route large imports before constructing `Data`. Adapt `examples/apple/HostSDK.swift`'s `HostLibrary.fixed` and `HostFixed` to retain the opaque owner, borrow the fixed handle and close only the owner on deinit or failed initialization. Resolve page IDs and geometry lazily. Use the existing host font and cancellation box on each operation.

## Ownership and limits

1. Stream into a new private, non-shared regular file under an app-controlled directory. Limit the actual copied bytes, close the writer, then call `exr2_large_import` with its absolute UTF-8 path. Never pass arbitrary external paths, symlink parents or content URIs. The caller owns directory trust and immutability through return. The bridge checks the final file, length and SHA-256. It returns a lowercase digest, byte count and exact SDK deduplication result. For an existing verified SDK import the caller can go straight to open.
2. CBZ import uses a cancellable SDK source. PDF file import reopens that private path and uses the SDK's disk-backed temporary snapshot. Budget storage for staging, snapshot and SQLite. Verify `tmpfile()` in the target sandbox, especially on Android. Surface an import error if unavailable. Hashing polls cancellation. Once PDF commit begins it must finish and the host must reconcile its result, even after a UI cancellation. Do not retry with whole-file memory input. A password-required PDF may be rejected by SDK file import.
3. Open on a serial worker with current-size options and a fallback font (including for the fixtures). The font is retained by the SDK. PDF uses a retained library source with 64 KiB reads and a 2 MiB range cache. CBZ uses the SDK's streaming fixed reader after checking the stored format. Use `exr_fixed_page_count` and `exr_fixed_page_at` on the borrowed handle. Avoid `exr_fixed_pages`, which materializes the directory. Free each rendered bitmap with `exr_bitmap_free`. Render one page at a time, scale down for the 4096-pixel edge and 8 million pixel limits. Budget decoded images, compositing and host copies separately.
4. Call `exr2_large_text` for selection and search. Free returned text with `exr_fixed_text_free`. Check `exr2_large_permits` before other SDK features, including COPY for extraction and ANNOTATE for annotations. An inaccessible or absent text layer must leave rendering available. Keep existing stricter host checks. Avoid SDK helpers that reopen PDFs with whole-file mappings.
5. Never free the borrowed handle. Close the owner once after all synchronous operations and borrowed uses finish. Sources retain their library beyond close. Deletion or another connection's commit can invalidate a source, so reopen after external writes. Serialize mutations and prefer one shared connection. Keep large-book progress in 2.0 client state. In particular, avoid SDK updates to the `books` row such as `exr_library_fixed_progress`. A separate Windows SDK 3.42 probe on a 128 MiB CBZ reached 270532 KiB peak working set from 5428 KiB during that update alone. This probe is excluded from CTest.

## Verified private read cache

Use a dedicated canonical directory inside app-private cache storage. Only the host may write it. Serialize SDK operations and keep cache files immutable during use. The SDK remains authoritative. Verify the SDK book ID, format, length and SHA-256 against the catalog before using the cache. A host can retain the exact verified SDK source for a session and check validity by reading it before reuse. Invalidate that association when a book is deleted or replaced. A fresh process must verify the SDK identity again.

After a successful import commit, call `exr2_large_cache_store` before releasing staging. It verifies the staged bytes during a bounded copy and atomically publishes a digest-named entry. The budget is 256 MiB across PDF and CBZ, with oldest entries evicted first. `exr2_large_open_cached` checks the SDK length and format, then hashes the entire cache file on every open. PDF uses its existing bounded range provider. CBZ uses the SDK file reader with a verified .cbz extension. Disabled, missing, corrupt or inaccessible entries fall back to the original SDK source. Call `exr2_large_cache_restore` with a verified identity to regenerate an entry, and `exr2_large_cache_remove` on removal.

Hashing cached bytes adds a linear cost to opening, especially for PDFs with small directories. It avoids repeated SQLite blob traversal when accessing late pages. Cache tests report component timings separately for opening, first and last rendering, reopening, and rebuilding. These measurements exclude UI work and host verification of SDK bytes.

## Verification

From the repository root, set `SDK_LIB` to an absolute path to the real shared library (Linux .so or MinGW .dll), with its runtime dependencies on the loader path. An installed exact CMake package also works without this override.

```sh
cmake -S apps/reader/large-docs2 -B "$BUILD" -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR2_SDK_LIBRARY="$SDK_LIB"
cmake --build "$BUILD"
ctest --test-dir "$BUILD" --output-on-failure -V
```

Use a fresh disposable build directory. `-DFIXTURE_DIR=...` redirects test data. Each run generates about 344 MiB of inputs plus databases and temporary snapshots. Import and reading run in separate processes. Tests log process peaks in KiB and PDF source bytes fetched, check exact hashes, limits, cancellation, truncation, deduplication, permissions, search, selection, lifetime and first/last page pixels. Peaks depend on platform and decoded content. PDF import touches a file-backed mapping and can have a larger working set than reading.

Generate fixtures on a CI host without linking the SDK or including them in a package.

```sh
c++ -std=c++20 -O2 apps/reader/large-docs2/tests/fixtures.cpp -o "$BUILD/large_fixtures"
"$BUILD/large_fixtures" "$BUILD/samples"
"$BUILD/large_fixtures" "$BUILD/boundary" --boundary
```

Both directories contain `panels.pdf` and `panels.cbz`. The samples have 12 pages and exceed 36 MiB each. Boundary files have 42 pages and are exactly 128 MiB. Use `adb push` to an emulator test inbox or copy into the simulator test inbox located with `xcrun simctl get_app_container booted "$BUNDLE_ID" data` after installation. Exercise the same private staging flow as production. Verify alternating colored panels on first and last pages and searchable PDF text “Panel 1”.
