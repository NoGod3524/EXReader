# Show HN submission

**Title**

Show HN: EXReader, an MIT-licensed C11 PDF and EPUB engine with a render lab

**URL**

[EXReader on GitHub](https://github.com/NoGod3524/EXReader)

**First comment**

I wanted to put a book on screen in a native app, keep ownership of the pixels, and use one C SDK for fixed-page PDFs and reflowable EPUB books. EXReader grew out of that work. Its own code is MIT-licensed. The native SDK runs without a browser or WebView.

The easiest way to see the PDF path is to open the local render lab. On Windows x64, double-click showcase/Start-Showcase.cmd with Python and Chrome or Edge installed. Drop a PDF, pick native or WebAssembly, then click “Race EXReader vs pdf.js.” Both sides render the same bytes. You can turn on a pixel diff, flip pages together and inspect where the time went. The repository includes the runtimes and fonts for offline use.

I included a published NIST technical book alongside two synthetic inputs because a fast drawing loop tells you little about a parser opening a real publication. On my Intel Core Ultra 7 256V the native DLL rendered all 36 pages of the NIST book at 640 px in 429.7 ms. The pdf.js worker took 957.6 ms, using the median of four runs for each. The harness saves per-page times, raw samples, canvas hashes and the engine versions. If your documents have unusual fonts, complex transparency or rotated crop boxes, I’d be interested in which pages look different and which part takes longer.

Yinuo Xu

## Technical FAQ

**How does it compare with pdf.js on speed?**

The report gives open time, first-page time and full-deck time for each document. Each pair gets a fresh browser, engine order alternates, and a deck includes every page once. Native goes through the exported DLL functions via ctypes. pdf.js uses its browser worker and Canvas 2D. Data transfer for previews and pixel analysis happen after rendering. A smaller ratio than one means pdf.js finished sooner. [Measurements and environment](reports/SHOWCASE_REPORT.md) · [Raw samples](../showcase/evidence/head-to-head.json)

**What about the 62× figure in the native audit?**

That figure concerns batched text-range selection in two builds of EXReader on the same input. Other operations moved much less. The balanced audit also recorded a slight increase in median time on its mixed PDF deck. The browser comparison has its own inputs, clocks and results. [Native before/after source](validation/audit-perf-20261210.json)

**Do those memory numbers include a whole browser?**

Yes. Native peak RSS includes the fresh Python host and DLL. The browser measurement samples the dedicated Chromium process tree every 25 ms. Shared resident pages can count more than once, and brief peaks can fall between samples. This helps size the two host arrangements. It cannot isolate either renderer’s allocator.

**Would you replace MuPDF or PDFium with this today?**

I would test the documents a particular app needs. EXReader supports native PDF rendering and text access plus EPUB reflow. Font substitution, transparency, unusual encodings and forms deserve a visual check. The workbench’s diff marks every unequal pixel, including antialiasing. A pixel difference alone does not identify which implementation is correct. PDF JavaScript, XFA and signature writing fall outside the supported editing surface. [Format capabilities](CAPABILITY-MATRIX.md)

**Can I embed the engine in a closed-source application?**

The project’s MIT grant permits embedding and redistribution with its notices. Bundled libraries, fonts and data retain their own licenses. Optional FAAD2 AAC decoding produces a GPL-covered linked build and is off in the supplied DLL. MuPDF offers its open-source engine under the AGPL and offers commercial terms separately. [EXReader license](../LICENSE) · [Dependency notices](../THIRD_PARTY_NOTICES.md) · [MuPDF licensing](https://mupdf.com/releases)

**What runs in WASM?**

The browser loads a real Emscripten build of the C PDF reader. It opens in-memory bytes, reports page count, paints RGBA and returns UTF-8 text. The small build omits PDF crypto, ICC conversion, JPEG 2000 and editing. The native DLL includes more codecs. WASM runs in a dedicated worker. You can rebuild the module or use it from Node. [Source and build instructions](../wasm/README.md)

**Is the native parser safe for hostile inputs? How much fuzzing has it seen?**

The SDK has input, allocation and rendering limits, malformed-input tests and fuzz drivers for parsing, fonts, layout and rendering. The December audit includes a second-seed parse run of 2,000 mutations, 147 of which reached a parsed document. Its render run completed three pipelines, none on PDF, so that run gives little evidence about PDF rendering under fuzz. The workbench runs native work in a short-lived child with a timeout. It inherits the local user’s privileges. A service accepting untrusted files needs its own OS sandbox and resource policy. Report suspected vulnerabilities privately. [Audit evidence](validation/audit-perf-20261210.json) · [Security policy](../SECURITY.md)

**Can it read my Kindle books, Word files or audiobooks?**

The native SDK can read DRM-free MOBI/KF8, reflow supported DOCX content, and expose audiobook metadata and optional decoders. Each format has its own capability boundaries. The playground races PDFs. [Format matrix](CAPABILITY-MATRIX.md)
