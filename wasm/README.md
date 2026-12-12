# EXReader PDF in WebAssembly

A direct engine owns one document. The worker uses the same methods asynchronously. Create another instance to hold a second document. Inputs are copied and the returned RGBA and PDF arrays belong to the caller. Page indices start at zero.

~~~js
import { createPDFWorkerEngine } from "./pdf.mjs";

const pdf = await createPDFWorkerEngine({ fallback: fontBytes });
try {
  await pdf.open(await file.arrayBuffer());
  const { width, height, rgba } = await pdf.render(0, 640);
  canvas.width = width;
  canvas.height = height;
  canvas.getContext("2d").putImageData(new ImageData(rgba, width, height), 0, 0);
  console.log(pdf.pageCount, await pdf.text(0));
} finally {
  await pdf.destroy();
}
~~~

**Binary compatibility.** The checked-in Emscripten pair supports the extended reader API. Both the direct and Worker factories report `extended === true`. With an older basic pair the factories report `extended === false` and the wrapper rejects unsupported calls. It never emulates tiles by allocating a full-page bitmap. Distribute the complete wasm directory together, including the sibling modules, and serve JavaScript and WASM with their correct MIME types.

## Extended reader API

~~~js
import { createPDFEngine, renderTextLayer, renderAnnotationLayer } from "./pdf.mjs";

const pdf = await createPDFEngine({ fallback: fontBytes });
try {
  if (!pdf.extended) throw new Error("Install the rebuilt module pair");
  pdf.open(fileBytes, { password });
  const info = pdf.pageInfo(0);
  const scale = 4;
  const tile = pdf.renderTile(0, {
    x: 0, y: 0, w: Math.min(512, Math.ceil(info.width * scale)),
    h: Math.min(512, Math.ceil(info.height * scale)), scale
  });
  renderTextLayer(textContainer, pdf.textLayer(0), info, { scale });
  renderAnnotationLayer(annotationContainer, pdf.annotations(0), info, {
    scale, onNavigate: page => console.log("Go to page", page)
  });
  console.log(tile, pdf.links(0), pdf.metadata());
} finally {
  pdf.destroy();
}
~~~

- Use sibling containers in a relatively positioned full-page wrapper. Overlay and canvas scales must agree. The helpers replace only their container's children. Page geometry is in PDF source space. The six-element matrix maps it to a rotated, cropped viewport at scale 1. Tile rectangles use integer pixels in the scaled viewport. Each edge is at most 4,096 pixels.
- Spans and words retain UTF-8 byte ranges and source quads. Ligatures may span multiple characters. Text positioning can add a space or newline between the ranges of two glyphs. The selectable overlay preserves these separators as text nodes without assigning them glyph boxes. Word grouping follows provider order. The helper does not infer columns or perform BiDi reordering.
- Pass a password string for UTF-8 or a Uint8Array for exact password bytes. Navigation and form operations reparse unencrypted source bytes. An authenticated read does not enable encrypted editing.
- `outline()` and `structure()` return flattened entries. Structural roles and alt text are supplied where present. Missing page and parent references use null. `formFields(page)` exposes flags, values, options and widgets. `setFormField(name, value)` accepts one string or an array of strings and returns the full incremental revision. `save()` returns an independent copy. Unsupported actions and signed documents remain subject to native writer restrictions. The DOM helper exposes links and notes. It does not supply an AcroForm widget UI.
- Use a fallback font for unembedded fonts. `close()` retains the font, and `destroy()` releases it. The bounded snapshot adapter accepts up to 32 MiB of serialized data. Linear memory is capped at 512 MiB. The source, render scratch and returned data can coexist during calls.
- For native module declarations see `pdf.d.ts` and the NodeNext entry `pdf.d.mts`. The Worker reports pageCount after the corresponding operation resolves.

## Rebuild with Emscripten 4.0.21

Use an activated Emscripten shell, CMake 3.24+ and Ninja. The separate CMake project leaves native presets and public headers intact. The first build fetches the engine’s pinned sources.

~~~sh
emcmake cmake -S wasm -B build/wasm -G Ninja
cmake --build build/wasm --target exreader_web
cmake -E copy_if_different build/wasm/exreader.js wasm/exreader.js
cmake -E copy_if_different build/wasm/exreader.wasm wasm/exreader.wasm
node showcase/quickstart/pages.mjs
node tests/test_wasm_reader.mjs --require-extended
python tests/pdf_parity_corpus.py
npm install --prefix build playwright-core@1.65.2
node tests/test_pdf_browser.mjs
~~~

For a worktree-local Windows SDK, unpack the official emsdk 4.0.21 tag into build/emsdk-4.0.21. Run the commands below in a command prompt, then the build commands above. Activation applies to this shell. [Emscripten installation](https://emscripten.org/docs/getting_started/downloads.html)

~~~bat
python build\emsdk-4.0.21\emsdk.py install 4.0.21
python build\emsdk-4.0.21\emsdk.py activate 4.0.21 --embedded
call build\emsdk-4.0.21\emsdk_env.bat
~~~
