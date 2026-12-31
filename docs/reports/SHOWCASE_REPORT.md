# EXReader render lab validation

The [full-page comparison in Chrome and Firefox](../../tools/hell_corpus/wild/integration/README.md#full-browser-runs) covers all 1,000 public documents on `f9f6fdc11` in both direct and Worker modes. The [zoom follow-up](../../tools/hell_corpus/wild/zoom.md) covers the subsequent change to cropped image tiles. Each timing table retains its measured build.

## Run it

On Windows x64 with Python 3.10+ and Chrome or Edge installed, double-click [Start-Showcase.cmd](../../showcase/Start-Showcase.cmd). It opens a dedicated browser on an available loopback port. The DLL, WASM, pdf.js, fonts and PDFs are in the checkout. The standalone [landing page](../../showcase/landing.html) and [recorded charts](../../showcase/evidence/charts.html) also open directly from disk.

Choose a sample or drop a PDF, select **Native DLL** or **WebAssembly**, and click **Race EXReader vs pdf.js**. The arrows move both previews to the same page. Magenta marks unequal pixels. In WASM mode, **Extract page text** returns the C reader’s UTF-8 text layer.

~~~sh
python showcase/server.py --open --port 0
~~~

Linux and macOS can supply an aggregate shared library using `--library`. A manually opened browser tab can run the race. The dedicated Chromium-family browser launched by `--open` also supplies process-tree memory measurements. The live workbench requires its local HTTP server.

## Recorded head-to-head

The historical charts below cover revision `bd2b15a6c`. The raw samples identify each binary by SHA-256. See [build provenance](#build-provenance) for the current viewer and the [PDF comparison](../validation/PDFJS_200_BENCHMARK.md) for the larger corpus.

[Raw per-page samples](../../showcase/evidence/head-to-head.json) · [Interactive charts](../../showcase/evidence/charts.html) · [Canvas comparison](../../showcase/evidence/render-comparison.png)

Windows 11 build 26300, Intel Core Ultra 7 256V, headless Chrome 158.0.8127.108 and pdf.js 6.5.438. The run used four fresh paired observations per document and runtime, for 24 races. The build and test jobs had finished before capture. CPU affinity used the OS default.

Each paired cell lists **EXReader / pdf.js**. The speedup compares their median full-deck times.

| PDF · EXReader runtime | Pages | Open (ms) | First page (ms) | Full deck (ms) | Peak RSS (MB) | Speedup |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| NIST text book · DLL | 36 | 1.08 / 15.50 | 9.91 / 151.35 | 429.71 / 957.60 | 34.05 / 656.92 | 2.23× |
| Vector deck · DLL | 16 | 0.42 / 7.95 | 16.30 / 77.35 | 257.04 / 333.60 | 29.02 / 578.91 | 1.30× |
| Large stream · DLL | 1 | 0.63 / 6.85 | 91.01 / 408.95 | 91.01 / 408.95 | 31.32 / 761.67 | 4.49× |
| NIST text book · WASM | 36 | 4.75 / 13.75 | 39.40 / 161.25 | 487.05 / 989.25 | 677.87 / 656.29 | 2.03× |
| Vector deck · WASM | 16 | 2.30 / 8.20 | 42.30 / 68.00 | 273.65 / 325.80 | 588.80 / 580.71 | 1.19× |
| Large stream · WASM | 1 | 2.30 / 6.60 | 123.00 / 423.65 | 123.00 / 423.65 | 666.42 / 758.01 | 3.44× |

The native and WASM first-page RGBA hashes matched on every corresponding run. The following counts compare those pixels with pdf.js. An unequal antialiased edge counts as one differing pixel. Both buffers and the difference overlay are available in the workbench.

| First page | Dimensions | Unequal pixels / total | Unequal | Mean absolute RGB difference (0–255) |
| --- | ---: | ---: | ---: | ---: |
| NIST text book | 640 × 829 | 28,110 / 530,560 | 5.30% | 2.853 |
| Vector deck | 640 × 440 | 66,362 / 281,600 | 23.57% | 2.557 |
| Large stream | 640 × 440 | 4,228 / 281,600 | 1.50% | 0.485 |

## What was timed

- Both sides get identical, SHA-256-identified bytes. Each page gets a 640 px target width, the document’s crop/rotation and an opaque white background. EXReader receives Liberation Sans as a host fallback. pdf.js uses its bundled fonts with system-font substitution disabled.
- Open covers the in-memory open and page-count query. Engine loading, worker setup, upload, preview serialization, hashing and the overlay are outside the timing. Native renders through ctypes. WASM returns JavaScript-owned RGBA in its worker. pdf.js awaits canvas rendering and reads a pixel to flush drawing.
- First page is the first cold page on the newly opened document. Full deck sums the first sequential render of every page, including page one. Both runs must finish with matching page counts and dimensions before the lab shows a ratio.
- Native memory is the fresh Python + DLL process’s OS high-water RSS. Browser memory starts before worker setup and samples the dedicated browser tree at a 25 ms target interval. The browser figure includes runtime overhead, can count shared pages in several processes and can miss brief peaks. The report uses decimal MB.
- Each measured pair uses a fresh headless browser. Engine order alternates across repeats. Each table entry is the median for that metric. The speedup is pdf.js median full-deck time divided by EXReader median full-deck time. A value below 1 means pdf.js finished sooner.

## Earlier native optimization audit

The balanced before/after experiment measured the median for mixed-script boundary analysis at 31.77 → 14.49 ms, and a batch of fixed-page text selections at 12.4556 → 0.2001 ms. Those are 2.19× and 62.25× improvements within EXReader. The same experiment’s 120-page mixed-PDF median moved from 1.51285 to 1.55765 ms per page. The landing page’s **Native before / after** dataset includes all eleven workloads from balanced_summary. [Original audit JSON](../validation/audit-perf-20261210.json) · [Audit report](NATIVE_PERFORMANCE.md)

## Build provenance

The bundled Windows x64 Release library was built with UCRT GCC 16.2.0, CMake 4.4.2, Ninja, the default codecs and `EXR_REPRODUCIBLE=ON`. The SHA-256 of the 532 sorted PE export names, one per line with a final LF, is `1210be355c7d0e5c71f0bd51003952efac5d5b148fd5245a6a93bb6aa0fa2601`. All 396 stable names were present.

| Shipped artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| Windows x64 exreader.dll | 11,083,776 | ebe4318804e14ce0b841cb295c794f33a9ee2c2495de8b64579fb9f381a1bb34 |
| PDF exreader.wasm | 2,444,703 | 4515c0b2ac630291d2c65ed45c417737151232017b34ec0c29584a85ca48e106 |
| Emscripten exreader.js | 28,272 | c001bc639df9e488db0b47ae4849a4d7acea1e02085144ceac820af7466f1613 |
| notices.zip | 68,690 | 84a12f6e775ef4d8661a38981bfaff298562f483f3b5f5bbd7b8d6597eee4313 |

Emscripten 4.0.21 built the PDF module with Mbed TLS, Little CMS for ICC colour conversion and OpenJPEG for JPEG 2000. The extended reader supports range requests, RGBA rendering, text extraction and incremental editing in both direct and Worker modes. [WASM rebuild and API](../../wasm/README.md) · [Runtime notices](../../showcase/runtime/README.md)

## Reproduce

The workbench uses Python’s standard library. The automated driver additionally needs Python Playwright and a Chromium-family browser. It detects common Chrome/Edge installations and accepts --browser PATH. With Playwright-managed Chromium, install it with python -m playwright install chromium.

~~~sh
python -m pip install playwright==1.65.3
python showcase/run_head_to_head.py --repeats 4
python showcase/run_head_to_head.py --runtime native --pdf path/to/document.pdf
~~~

The default output is `build/showcase/results/head-to-head.json` plus a standalone `charts.html`. With `--update-landing`, the driver stages the bundled races and the landing page in `build/showcase/release-capture`. After the browser checks pass, it refreshes the checked-in evidence and the hero image from the captured canvas. The JSON includes input, native DLL, WASM, pdf.js module and harness hashes.

~~~sh
cmake -S . -B build/native -G Ninja -DCMAKE_C_COMPILER=gcc -DCMAKE_BUILD_TYPE=Release -DEXR_REPRODUCIBLE=ON -DEXR_BUILD_FUZZ=ON
cmake --build build/native
ctest --test-dir build/native --output-on-failure
cmake --install build/native --prefix build/showcase-sdk
~~~

On MinGW, the aggregate target produces `build/native/libexreader.dll`. Pass that path using `--library` to exercise a new build. The shipped copy is `showcase/runtime/windows-x64/exreader.dll`. The C quickstart links the installed static component through CMake. The Python and Node quickstarts open the bundled NIST publication through the DLL and WASM respectively. [Examples](../../showcase/quickstart)

## Launch readiness

- [x] Built the Windows x64 Release DLL, inspected its 497 exports and matched their SHA-256 to the audit. The full native CTest suite, including the enabled fuzz-driver tests, passed **595/595** in **132.79 seconds**.
- [x] Built the PDF WASM module with Emscripten 4.0.21. Headless Chrome opened each sample, counted and rendered every page, and extracted readable text from the NIST publication and the vector deck. Native and WASM produced identical first-page RGBA bytes on all three documents.
- [x] Completed 24 paired browser races with **zero console errors and zero warnings**. The archive records every page time, canvas dimensions, pixel differences and process-memory scope. [Raw runs](../../showcase/evidence/head-to-head.json)
- [x] Verified drag-and-drop, file picking, synchronized page navigation and the diff overlay. Both engines reported errors for an invalid upload, and the next valid PDF rendered successfully. The command-line driver also completed a separate 120-page upload and kept two different uploads named `sample.pdf` separate.
- [x] Opened the landing page and recorded charts from disk, exercised all four quickstart tabs and both chart datasets, and checked the dark theme and 390 px mobile layout. The browser interface check recorded zero external requests. [Landing](../../showcase/landing.html) · [Recorded charts](../../showcase/evidence/charts.html)
- [x] Ran the CMake-built C program, Python ctypes example and Node WASM example against the NIST publication. All three returned 36 pages. Node also returned its first-page text. [Quickstarts](../../showcase/quickstart)
- [x] Verified that a failed benchmark refresh preserved all four archived evidence files byte for byte. The bilingual developer guides and Show HN draft are ready for local review. [English](../README_OSS_EN.md) · [中文](../README_OSS_ZH.md) · [Show HN draft](../SHOW_HN_LAUNCH.md)
