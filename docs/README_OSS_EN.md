# EXReader

A zero-WebView, MIT-licensed C11 engine for PDF and EPUB. Open a PDF, paint a page into an RGBA buffer, or ask for its text. For EPUB, the native engine lays out and paginates the book at the host’s chosen viewport. The host owns the window, controls and storage.

[中文](README_OSS_ZH.md) · [Offline landing page](../showcase/landing.html) · [Recorded benchmark charts](../showcase/evidence/charts.html)

![The same vector page rendered by the native EXReader DLL and a pdf.js browser worker](../showcase/evidence/render-comparison.png)

## Try your own PDF

On Windows x64 with Python 3.10+ and Chrome or Edge, double-click **showcase/Start-Showcase.cmd**. The checkout includes the Release DLL, PDF WASM module, pdf.js worker, fonts and three PDFs. You can disconnect from the network before starting.

1. Select the vector deck, NIST technical book or large content stream, or drop your PDF.
2. Choose **Native DLL** or **WebAssembly** and click **Race EXReader vs pdf.js**.
3. Flip through the canvases and switch on the pixel diff. In WASM mode, **Extract page text** reads the selected page with the C engine.

The native path sends file bytes to a loopback Python server and opens them through ctypes in a fresh process. In WASM mode the document stays in the browser. The SDK accepts in-memory files up to 128 MiB, 10,000 PDF pages and bitmaps up to 16,384 pixels tall. The lab reports renderer errors and stops a native or WASM worker that exceeds its two-minute time budget.

On another platform, point the same server at a local shared-library build. [Build and run instructions](reports/SHOWCASE_REPORT.md)

~~~sh
python showcase/server.py --open --port 0 --library /path/to/libexreader.so
~~~

## Embed it

| Host | Run from the repository root |
| --- | --- |
| Python | python showcase/quickstart/pages.py showcase/samples/shs.pdf |
| Node 22+ | node showcase/quickstart/pages.mjs showcase/samples/shs.pdf |
| C11 | Open with exr_fixed_open, inspect exr_fixed_pages, paint with exr_fixed_render, then release the bitmap and document. |
| CMake | find_package(EXReader CONFIG REQUIRED COMPONENTS pdf) and link EXReader::exr_pdf. |

The Python sample uses the bundled Windows DLL and accepts a different library as its second argument. The Node sample loads the included WASM module and extracts text. Build the C example against an installed SDK using the CMake tab on the landing page. The first source build fetches pinned dependencies. [Runnable examples](../showcase/quickstart) · [C interface](../include/exr/pdf.h) · [WASM API and build](../wasm/README.md)

## What the engines measure

On an Intel Core Ultra 7 256V, the native DLL rendered all 36 pages of the NIST book in **429.7 ms**. The pdf.js browser worker took **957.6 ms**, a **2.23×** full-deck speedup for EXReader. These are medians of four runs at 640 px. [Recorded samples](../showcase/evidence/head-to-head.json)

Both engines get the same bytes and render every page once at the same target width. Open time, first-page render time and full-deck time answer different questions. Divide the pdf.js deck time by the EXReader deck time to get the displayed speedup. The JSON includes raw page times, page dimensions, runtime identities and hashes of both first-page canvases.

Native peak RSS includes Python and the DLL. Browser peak RSS samples the dedicated browser process tree, including workers. The charts show those scopes and the document-by-document results. The earlier native optimization audit compares two EXReader builds and has its own chart. [Head-to-head report](reports/SHOWCASE_REPORT.md) · [Raw browser runs](../showcase/evidence/head-to-head.json) · [Native audit](validation/audit-perf-20261210.json)

## Where it fits

| Capability | Scope |
| --- | --- |
| PDF | Fixed pages, layers, text geometry and optional reading order. Font substitution can change the appearance. Supports selected AcroForm calculations, XFA field layout and preview, and updates to existing data. Detached signatures and document timestamps can use host-provided offline certificate and revocation checks. Document scripts and signing remain unsupported. [Scope and samples](../tools/hell_corpus/wild/forms/README.md) |
| EPUB | Reflow, pagination and chapter navigation with a CSS subset. Fixed-layout EPUB and media overlays have narrower coverage. |
| MOBI and DOCX | DRM-free MOBI/KF8 reading and DOCX paragraph, image and table reflow. Word print pagination and protected Kindle books have different requirements. |
| Audiobooks | Optional native audio components support PCM and MP3. M4B metadata and audio decoding have separate capabilities. Optional FAAD2 AAC decoding changes the distribution license. |
| WebAssembly | The PDF build exposes open, page count, RGBA and text. It omits PDF crypto, JPEG 2000, ICC conversion, editing and the audiobook modules. |

A native app can ship the C runtime without a browser. MuPDF also supports native C, PDF, EPUB and MOBI, with AGPL or commercial terms. PDFium offers a C interface over Chromium’s C++ PDF stack. pdf.js provides an Apache-licensed browser renderer. Check the page handling, package size and host memory that matter for your application. [Comparison and upstream sources](../showcase/landing.html#compare) · [Detailed format matrix](CAPABILITY-MATRIX.md)

EXReader’s own code is MIT. Redistribute the notices for the components in your build. The default build leaves GPL-covered FAAD2 off. Report security issues privately through the project’s security policy. [License](../LICENSE) · [Third-party notices](../THIRD_PARTY_NOTICES.md) · [Security policy](../SECURITY.md)
