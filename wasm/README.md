# EXReader PDF in WebAssembly

The playground links the native exr_pdf static component into an Emscripten module. The checked-in exreader.js and exreader.wasm are ready for a modern browser worker or Node 22+. The C adapter owns one document per module instance. Create a second engine to open another document concurrently.

~~~js
import { createPDFEngine } from "./pdf.mjs";

const engine = await createPDFEngine();
try {
  engine.open(new Uint8Array(await file.arrayBuffer()));
  console.log(engine.pageCount, engine.text(0));
  const { width, height, rgba } = engine.render(0, 640);
  canvas.width = width;
  canvas.height = height;
  canvas.getContext("2d").putImageData(new ImageData(rgba, width, height), 0, 0);
} finally {
  engine.destroy();
}
~~~

Pass a Uint8Array of font bytes as the fallback option for unembedded fonts. The workbench supplies Liberation Sans from its bundled pdf.js distribution. Page indexes start at zero. Render returns a JS-owned, tightly packed RGBA buffer. Text is decoded as UTF-8 using the length returned by the C engine. close() releases the document and retains the font for the next open. destroy() releases both. File bytes are copied into the module. The build has a 512 MiB linear-memory ceiling.

The module includes the PDF reading path, text, FreeType and baseline image support. PDF encryption, JPEG 2000, ICC conversion and editing are omitted in this build. The shipped native DLL includes additional components. Browser verification and artifact hashes are recorded in the [showcase report](../SHOWCASE_REPORT.md) and [paired raw runs](../showcase/evidence/head-to-head.json).

## Rebuild with Emscripten 4.0.21

Use an activated Emscripten shell, CMake 3.24+ and Ninja. The separate CMake project leaves native presets and public headers intact. The first build fetches the engine’s pinned sources.

~~~sh
emcmake cmake -S wasm -B build/wasm -G Ninja
cmake --build build/wasm --target exreader_web
cmake -E copy_if_different build/wasm/exreader.js wasm/exreader.js
cmake -E copy_if_different build/wasm/exreader.wasm wasm/exreader.wasm
node showcase/quickstart/pages.mjs
~~~

For a worktree-local Windows SDK, unpack the official emsdk 4.0.21 tag into build/emsdk-4.0.21. Run the commands below in a command prompt, then the build commands above. Activation applies to this shell. [Emscripten installation](https://emscripten.org/docs/getting_started/downloads.html)

~~~bat
python build\emsdk-4.0.21\emsdk.py install 4.0.21
python build\emsdk-4.0.21\emsdk.py activate 4.0.21 --embedded
call build\emsdk-4.0.21\emsdk_env.bat
~~~
