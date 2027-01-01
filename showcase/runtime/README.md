# Bundled runtimes

The Windows x64 exreader.dll is the aggregate Release library from this checkout, built with UCRT GCC and the default codec selection. It is the same binary as build/native/libexreader.dll, with the filename used by the launcher. Its direct runtime imports are Windows system libraries. The PDF-only WebAssembly build is in wasm/ at the repository root.

[Artifact sizes, hashes and compiler versions](../../docs/reports/SHOWCASE_REPORT.md) · [EXReader and dependency license texts](notices.zip) · [Project license](../../LICENSE)

The browser serves pdf.js 6.5.438 from the adjacent pdfjs.zip. The main module, real worker, CMaps, ICC profile, codecs and standard fonts come from the integrity-checked npm archive. Their license files remain beside the assets within that zip. The reader, comparison preview and both EXReader timing paths use all 14 local faces, with Liberation Sans Regular first. The browser requests the same set for every document. [Pinned download and packaging code](../prepare_assets.py) · [Upstream source](https://github.com/mozilla/pdf.js)

To regenerate the notice archive after a native SDK installation, run the following command from the repository root. The second directory is the Emscripten source directory inside the SDK.

~~~sh
python showcase/prepare_assets.py --notices build/showcase-sdk build/emsdk-4.0.21/upstream/emscripten
~~~
