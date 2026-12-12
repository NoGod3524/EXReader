# EXReader PDF for WebAssembly

The checked-in [WASM module](exreader.wasm) and [Emscripten loader](exreader.js) expose the extended PDF reader. Both factories report **`extended === true`** with this pair. Use the Worker to keep rendering off the UI thread, or call the same engine directly from Node.

[Render lab](../showcase/index.html) · [Type declarations](pdf.d.ts) · [Reader source](pdf.mjs) · [Measured results](../PDFJS_PARITY_REPORT.md#web-delivery-and-performance) · [Native SDK](../README.md)

## Run the lab offline

```sh
python showcase/server.py --port 0
```

Run from the repository root and visit the printed loopback URL. The viewer uses real viewport tiles, selectable glyphs and link targets from the module. **Try a form** opens a two-page sample with editable fields and bookmarks. **Compare with PDF.js** uses the bundled PDF.js 6.5.438 Worker. Files you pick or drop and all edited revisions stay in the browser.

## Ship the module

Copy these files together. Keep the same relative paths when hosting under a site prefix.

```text
wasm/
  pdf.mjs           public entry point
  layers.mjs        DOM helpers
  worker-client.mjs asynchronous proxy
  pdf-worker.mjs    Worker entry point
  exreader.js       Emscripten loader
  exreader.wasm     compiled engine
  package.json      ESM package marker for Node
  pdf.d.ts          TypeScript declarations
  pdf.d.mts         NodeNext declaration entry
```

Serve `.js` and `.mjs` as JavaScript and `.wasm` as `application/wasm`. Use localhost or HTTPS. The JS modules load their siblings relative to their own URLs. The SDK does not depend on PDF.js. The lab supplies a Liberation Sans fallback from its [local asset bundle](../showcase/runtime/README.md) for documents with unembedded fonts. Supply your own licensed font bytes with `{ fallback }` when needed.

| Checked-in artifact | Bytes |
| --- | ---: |
| `exreader.wasm` | 2,234,743 |
| gzip level 9 | 1,011,705 |
| Brotli, Node defaults | 831,780 |
| `exreader.js` | 18,882 |

The [build](CMakeLists.txt) enables mbedTLS PDF crypto, LittleCMS ICC conversion, OpenJPEG JPX and PDF editing. Compressed sizes cover the binary alone. The [report](../PDFJS_PARITY_REPORT.md#web-delivery-and-performance) records SHA-256 `b2690a329c0be2e0da39a542baf9277db918ccab5777d640b9c774895b057c26`. Older binaries without the reader extensions still support open, page count, full-page rendering, text and close. Check `extended` before using a separately supplied pair.

## Browser Worker

This example expects a `File` and a canvas. It uses the static lab’s local font URL. Outside the lab, point the fetch at your font asset. A single Worker owns one open document. To keep turning pages, reuse the Worker and destroy it when the viewer closes.

```js
import { createPDFWorkerEngine } from "./wasm/pdf.mjs";

export async function preview(file, canvas) {
  const font = await fetch("./pdfjs/standard_fonts/LiberationSans-Regular.ttf");
  if (!font.ok) throw new Error("Missing fallback font");
  const pdf = await createPDFWorkerEngine({ fallback: await font.arrayBuffer() });
  try {
    await pdf.open(await file.arrayBuffer());
    const { width, height, rgba } = await pdf.render(0, 640);
    canvas.width = width;
    canvas.height = height;
    canvas.getContext("2d").putImageData(new ImageData(rgba, width, height), 0, 0);
    return { pages: pdf.pageCount, text: await pdf.text(0) };
  } finally {
    await pdf.destroy();
  }
}
```

**Binary compatibility.** Distribute matching Emscripten JS and WASM files together with the sibling modules. Older pairs with `extended === false` still support `open`, `pageCount`, `render`, `text` and `close`, and reject unsupported calls without emulating tiles via full-page bitmaps. Older extended pairs supply spans and words while `readingOrder` and `mcids` default to empty arrays.

## Node ESM

From the repository root, run `node showcase/quickstart/pages.mjs` or use an `.mjs` entry point like this.

```js
import { readFile } from "node:fs/promises";
import { createPDFEngine } from "./wasm/pdf.mjs";

const pdf = await createPDFEngine();
try {
  pdf.open(await readFile("showcase/samples/shs.pdf"));
  console.log(pdf.pageCount, pdf.pageInfo(0), pdf.text(0).slice(0, 160));
} finally {
  pdf.destroy();
}
```

The direct factory initializes asynchronously. Its document methods are synchronous. The Worker proxy serializes method calls and returns promises. Read `pageCount` after the corresponding `open`, `close` or edit resolves. All page indices start at zero.

## React and bundlers

A client component can use [the React preview](../README.md#react) with a static copy of the runtime. For example, copy the module files to `public/exreader/` and leave the Worker and Emscripten module paths intact. Supply a font at the preview’s fetch URL. The offline export includes the font and notices in `build/pages-showcase/pdfjs/standard_fonts/`. Replace the static import in `preview.mjs` with this factory. Adjust both URLs for a subdirectory deployment.

```js
async function createPDFWorkerEngine(options) {
  const url = new URL("/exreader/pdf.mjs", window.location.origin);
  const api = await import(/* webpackIgnore: true */ /* @vite-ignore */ url.href);
  return api.createPDFWorkerEngine(options);
}
```

Call it inside an effect or user event. The example creates a Worker per preview and destroys it in `finally`. For a multi-page viewer, own the engine for the lifetime of the open file, ignore stale requests when switching files, and keep DOM and canvas work on the main thread.

## Tiles, selection and links

The [lab renderer](../showcase/tiles.mjs) chooses visible tiles from the scroll position. It scales the previous raster during a zoom gesture and discards tiles that leave the viewport. This smaller example draws one tile at the upper left of a page. Pass an open direct or Worker engine and a relatively positioned element.

```js
import { renderTextLayer, renderAnnotationLayer } from "./wasm/pdf.mjs";

export async function drawTile(pdf, index, sheet, onNavigate) {
  const info = await pdf.pageInfo(index);
  const zoom = 1.5;
  const scale = zoom * window.devicePixelRatio;
  const tile = await pdf.renderTile(index, {
    x: 0, y: 0, scale,
    w: Math.min(768, Math.ceil(info.width * scale)),
    h: Math.min(768, Math.ceil(info.height * scale)),
  });
  const canvas = document.createElement("canvas");
  canvas.width = tile.width;
  canvas.height = tile.height;
  canvas.style.width = tile.width / window.devicePixelRatio + "px";
  canvas.style.height = tile.height / window.devicePixelRatio + "px";
  const image = new ImageData(tile.rgba, tile.width, tile.height);
  canvas.getContext("2d").putImageData(image, 0, 0);

  const text = document.createElement("div");
  const links = document.createElement("div");
  Object.assign(sheet.style, {
    position: "relative", overflow: "hidden",
    width: canvas.style.width, height: canvas.style.height,
  });
  sheet.replaceChildren(canvas, text, links);
  renderTextLayer(text, await pdf.textLayer(index), info, { scale: zoom });
  renderAnnotationLayer(links, await pdf.annotations(index), info, { scale: zoom, onNavigate });
}
```

- **Coordinates & page labels** — `pageInfo(i)` includes crop bounds, rotation, dimensions, the six-value source-to-viewport matrix, and `label` from PDF `/PageLabels` (prefixes, Roman numerals, letters or decimal; empty when absent). The DOM helpers use CSS scale. Tile rectangles use integer pixels in the scaled viewport.
- **Text & reading order** — `textLayer(i, { rtl, vertical, yDown })` returns UTF-8 byte ranges, glyph spans, word quads, and a geometric `readingOrder` permutation (global line + column index up to three horizontal columns, RTL and vertical support). The selectable DOM layer keeps provider order and preserves positioning separators as text nodes.
- **Links** — `links(i)` exposes internal destinations and HTTP, HTTPS or mailto links. The helper creates external anchors with `noopener noreferrer` and passes internal page indices to `onNavigate`. It exposes notes and leaves form controls to the host.
- **Inspection & tagged structure** — `metadata()` returns a key/value map. `outline()` and `structure()` return flattened entries with parent and page references (`null` when missing), roles, alt text, and `mcids` references that join to `textLayer(i).mcids` by `(page, stream, mcid)`.

## Fill and save an AcroForm

Run this ESM example at the repository root. It appends an update to a copy of the [Field notes fixture](../showcase/samples/interactive/field-notes.pdf).

```js
import { readFile, writeFile } from "node:fs/promises";
import { createPDFEngine } from "./wasm/pdf.mjs";

const pdf = await createPDFEngine();
try {
  pdf.open(await readFile("showcase/samples/interactive/field-notes.pdf"));
  console.log(pdf.formFields(0).map(field => field.name));
  pdf.setFormField("Station", "West bank");
  pdf.setFormField("Tide", "Slack");
  const revision = pdf.setFormField("Reviewed", "Yes");
  await writeFile("field-notes-edited.pdf", revision, { flag: "wx" });
} finally {
  pdf.destroy();
}
```

Each successful `setFormField(name, value)` reopens the updated document and returns the **complete PDF** with the earlier bytes preserved. `save()` copies the latest revision. In the browser, put the returned bytes in an `application/pdf` Blob and revoke its object URL after download. Incremental edits retain prior values and cannot provide secure redaction.

The [field snapshot](pdf.d.ts) includes effective flags, values, options and page widgets. Use export values for controls, including the checkbox’s `onState` or `"Off"`. Text supports explicit line breaks, widget-width multiline wrapping (preserving stored values), eligible comb fields, and custom entries on editable single-select combos. Bidirectional appearances, pushbuttons, XFA and action execution remain outside the supported writing scope. Native validation rejects read-only, signed or otherwise restricted edits.

## Ownership and limits

| Operation | Contract |
| --- | --- |
| `open(bytes, { password })` | Accepts `ArrayBuffer` or `Uint8Array`. Strings are encoded as UTF-8. Password bytes can be passed directly. Navigation and forms reparse unencrypted source bytes. Opening with a password does not enable encrypted editing. |
| `render(i, width)` | Caller-owned RGBA. Target width is 1–4,096 pixels and output height is limited to 16,384. |
| `renderTile(i, rect)` | Each edge is at most 4,096 pixels. The engine allocates a tile-sized canvas. Interpreting the page and decoding source images can consume additional memory. |
| Snapshots and memory | Serialized snapshots are bounded at 32 MiB. WASM linear memory can grow to 512 MiB. Source, scratch and returned buffers can coexist. The lab caps input at 128 MiB. |
| `close()` / `destroy()` | Close releases the document and retains the fallback font. Destroy also releases the font and terminates a Worker. Returned arrays remain valid. |

### Reading a tagged page

~~~js
const layer = await pdf.textLayer(0);
const items = await pdf.structure();
const ranges = new Map();
for (const range of layer.mcids) {
  const key = `${range.stream}/${range.mcid}`;
  if (!ranges.has(key)) ranges.set(key, []);
  ranges.get(key).push(range);
}
let matched = false;
for (const item of items) {
  for (const ref of item.mcids) {
    if (ref.page !== 0) continue;
    for (const range of ranges.get(`${ref.stream}/${ref.mcid}`) ?? []) {
      matched = true;
      console.log(item.role, range.text);
    }
  }
}
// Other pages can have tags even when this page has no matching text.
if (!matched) {
  for (const {word, line, column} of layer.readingOrder)
    console.log(column, line, layer.words[word].text);
}
~~~

## Rebuild with Emscripten 4.0.21

Use an activated Emscripten shell, CMake 3.24+ and Ninja. The separate [CMake project](CMakeLists.txt) fetches pinned dependencies on first configuration. Replace the JS and WASM pair together.

```sh
emcmake cmake -S wasm -B build/wasm -G Ninja
cmake --build build/wasm --target exreader_web
cmake -E copy_if_different build/wasm/exreader.js wasm/exreader.js
cmake -E copy_if_different build/wasm/exreader.wasm wasm/exreader.wasm
```

For a worktree-local Windows setup, unpack the [Emscripten SDK](https://emscripten.org/docs/getting_started/downloads.html) 4.0.21 tag into `build/emsdk-4.0.21`. In a command prompt, run these commands before the CMake steps.

```bat
python build\emsdk-4.0.21\emsdk.py install 4.0.21
python build\emsdk-4.0.21\emsdk.py activate 4.0.21 --embedded
call build\emsdk-4.0.21\emsdk_env.bat
```

## Verify a checkout

Use Node 24, Python 3.10+ and an installed Chrome. Set `CHROME` to the executable path when necessary. The [headless browser test](../tests/test_pdf_browser.mjs) runs the reader checks and the [Showcase suite](../tests/test_showcase.mjs). Run `node tests/test_showcase.mjs` on its own to check the static export, loopback server, editing and live comparisons.

```sh
node showcase/quickstart/pages.mjs
node tests/test_wasm_reader.mjs --require-extended
python tests/pdf_parity_corpus.py
npm install --prefix build --no-audit --no-fund playwright-core@1.65.2 typescript@5.9.3
node build/node_modules/typescript/bin/tsc --noEmit --strict --module NodeNext --target ES2022 wasm/pdf.d.mts wasm/pdf.d.ts
node tests/test_pdf_browser.mjs
```

### Reproduce the Node benchmark

The [benchmark](../tools/pdf_web_bench.mjs) uses the shipped WASM binary and the PDF.js distribution in this checkout. These commands work independently of the browser checks and native SDK.

```sh
npm install --prefix build --no-audit --no-fund @napi-rs/canvas@1.0.13
python -m zipfile -e showcase/pdfjs.zip build/pdfjs
python tests/pdf_parity_corpus.py
node tools/pdf_web_bench.mjs
```

The runner writes `build/parity/web-bench.json`. Each sample has five pairs of fresh Node processes, alternating which engine runs first. For each engine, take the median of `openMs`, `renderMs` and `peakKiB` separately. Divide the memory figure by 1,024 for MiB. The first-page time ratio is the sum of the two PDF.js timing medians divided by the corresponding EXReader sum. Machine load affects these timings.

[Parity study and known differences](../PDFJS_PARITY_REPORT.md) · [Reader CI](../.github/workflows/pdf-reader.yml) · [Project license](../LICENSE) · [Third-party notices](../THIRD_PARTY_NOTICES.md)
