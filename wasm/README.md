# EXReader PDF for WebAssembly

The checked-in [WASM module](exreader.wasm) and [Emscripten loader](exreader.js) expose the extended PDF reader. The direct engine and single Worker report **`extended === true`** with this pair. Use the Worker to keep rendering off the UI thread, or call the same engine directly from Node.

[Render lab](../showcase/index.html) · [Type declarations](pdf.d.ts) · [Reader source](pdf.mjs) · [Browser results](../tools/hell_corpus/wild/integration/README.md#full-browser-runs) · [Delivery and parity](../PDFJS_PARITY_REPORT.md#web-artifacts) · [Native SDK](../README.md)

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
  range.mjs         HTTP range validation and statistics
  worker-client.mjs asynchronous proxy
  worker-pool.mjs   priority queue and concurrent dispatch
  pdf-worker.mjs    Worker entry point
  exreader.js       Emscripten loader
  exreader.wasm     compiled engine
  package.json      ESM package marker for Node
  pdf.d.ts          TypeScript declarations
  pdf.d.mts         NodeNext declaration entry
```

Serve `.js` and `.mjs` as JavaScript and `.wasm` as `application/wasm`. Use localhost or HTTPS. The JS modules load their siblings relative to their own URLs. The SDK does not depend on PDF.js.

Pass licensed font bytes as `{ fallback }` for unembedded fonts and for labels the reader draws when a PDF omits an annotation's appearance stream (`/AP`). The lab uses [14 local faces](../showcase/fonts.mjs) from its [asset bundle](../showcase/runtime/README.md), with Liberation Sans Regular first. Without a fallback, synthesized annotations retain their graphics and omit the label glyphs. Existing appearance streams still use the PDF's resources. Native builds embed Noto Sans by default.

| Artifact | `179838178` bytes | Current bytes |
| --- | ---: | ---: |
| `exreader.wasm` | 3,999,148 | 2,453,682 |
| gzip level 9 | 1,752,362 | 1,239,135 |
| Brotli, Node defaults | 1,400,982 | 1,045,627 |
| `exreader.js` | 27,755 | 28,394 |

The [build](CMakeLists.txt) enables Asyncify, mbedTLS PDF crypto, LittleCMS ICC conversion, OpenJPEG JPX and PDF editing. Node v24.19.0 compressed the binary alone. The loader and module come from [one verified build](https://github.com/NoGod3524/EXReader/actions/runs/53021155524). The WASM SHA-256 is `a17f57c57bbafd82b99979ea15bb4ace350baa531305b47a8274743a67a49496`. The [parity report](../PDFJS_PARITY_REPORT.md#web-artifacts) records measurements for its original binary. Older binaries without the reader extensions still support open, page count, full-page rendering, text and close. Check `extended` before using a separately supplied pair.

## Font families and optional content

See the [text recovery audit](../tools/hell_corpus/wild/unicode/compose.md) for measured
differences between a single fallback and additional reference fonts.

Pass one font or an array of 1–32 faces as `fallback` on the direct engine, Worker or pool. Put the general fallback first. For the Latin Standard 14 fonts, the reader uses the available family and style information to choose among sans, serif and monospaced faces and their bold and italic variants. The [12-face comparison](../tools/hell_corpus/wild/host-fonts.json) used host-supplied fonts. Applications must provide their own font bytes. The [text audit](../tools/hell_corpus/wild/unicode/README.md) shows how exact host-font matches can resolve a subset's missing Unicode entries, including script-style math glyphs. This recovery only affects extraction.

Each array entry accepts font bytes or `{data, faceIndex}` for a zero-based face within a collection. When a TrueType subset lacks a Unicode mapping, extraction can use an exact, unique outline match from a supplied face with the same PostScript name and design units. The engine reads no installed fonts on its own. Unknown or ambiguous shapes retain a replacement character.

After opening a document, the same calls work with all three engines.

```js
const layers = await pdf.ocgs();
const layer = layers.find(item => item.objectNumber && !item.locked);
if (layer) {
  await pdf.setLayerVisibility(layer.objectNumber, !layer.visible);
  try {
    const page = await pdf.render(0, 640);
    console.log(layer.name, page.width, page.height);
  } finally {
    await pdf.setLayerVisibility(layer.objectNumber, null);
  }
}
const fields = await pdf.signatures();
```

Use the PDF object number for an override. `parent` indexes the snapshot. A boolean updates page and tile rendering, annotation appearances and the next `annotations()` and `links()` results. `null` restores that layer's file default. Showing a member of [a radio group](https://opensource.adobe.com/dc-acrobat-sdk-docs/standards/pdfstandards/pdf/PDF32000_2008.pdf#page=238) hides its peers. A visible locked peer blocks the entire change. Call `ocgs()` again to see each layer's `visible` and `defaultVisible` values. A pool applies each change to all Workers before dispatching subsequent renders. Reopening clears overrides. The source bytes and extracted text, including text in hidden layers, stay unchanged.

The painter honors marked content and XObject visibility. Nested `/And`, `/Or` and `/Not` visibility expressions (`/VE`) override the four `/OCMD` policies. Each expression is limited to 64 levels and 4,096 operands. Text extraction is independent of visibility. After a successful `open` or `openUrl`, snapshots use the same authenticated reader. This includes layers, navigation, form fields, XFA and signatures. The host can inspect encrypted PDFs without resubmitting a password. A signature field's `coversDocument` only describes its byte ranges. For cryptographic integrity, verify that field by its zero-based index.

```js
// expectedFingerprint comes from the host's trusted configuration.
const check = await pdf.verifySignature(0, {certificateSha256: expectedFingerprint});
const acceptedByPin = check.integrityValid && check.certificatePinMatches === true;
console.log(check.status, check.padding, acceptedByPin);
```

The verifier checks one CMS signer using RSA PKCS#1 v1.5, RSA-PSS or ECDSA with SHA-256/384/512. Later revisions report `incomplete-coverage`. With no pin or no certificate, `certificatePinMatches` is `null`. Without a trust policy, `chainChecked` is false and `trusted` is absent. For an intact [RFC 3161](https://www.rfc-editor.org/rfc/rfc3161.html) document timestamp, `timestampUtc` is the signed assertion. The PDF imprint (`imprintBits`) and CMS digest (`digestBits`) can use different algorithms.

To check a chain, supply DER CA certificates and an explicit UTC instant. Each array accepts up to 32 entries totaling at most 4 MiB. The host chooses the roots independently of the PDF.

```js
const report = await pdf.verifySignature(0, {
  trustAnchors: [rootDER],
  validationTime: "20261213000000Z",
  crls: [rootListDER, issuerListDER],
});
console.log(report.status, report.chainStatus, report.revocationStatus, report.trusted);
```

`trusted` requires a valid signature, a valid path, complete current CRLs and a match for any supplied pin. A missing CRL leaves revocation `unknown`. The reader never fetches certificates or consults a system clock or trust store. The [native contract](../docs/API.md#exr_pdf_signature_verify_ex) describes the supported offline policy.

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

## Open a URL and cancel obsolete work

```js
import { createPDFWorkerEngine } from "./wasm/pdf.mjs";

const pdf = await createPDFWorkerEngine();
const controller = new AbortController();
try {
  await pdf.openUrl("/documents/manual.pdf", {
    chunkSize: 65536, signal: controller.signal,
  });
  const first = await pdf.render(0, 640, { signal: controller.signal });
  console.log(first.width, pdf.pageCount, pdf.streamStats());
  // Cancel on a page turn, zoom change or unmount.
  const obsolete = pdf.renderTile(0, { x: 0, y: 0, w: 64, h: 64, scale: 2 },
    { signal: controller.signal });
  controller.abort();
  await obsolete;
} catch (error) {
  if (error.name !== "AbortError") throw error;
} finally {
  await pdf.destroy();
}
```

`openUrl(url, { chunkSize, password, signal, fetch })` starts with a GET for `Range: bytes=0-65535` by default. The first response is reused. A valid 206 supplies the total size via `Content-Range`. A 200 supplies the full PDF in one request. For cross-origin files, allow the requesting origin and expose `Content-Range` and any validators (`ETag` or `Last-Modified`). Allow `If-Range` when using validators. Serve byte ranges with identity encoding. A changed length, inconsistent validator, invalid range or truncated body rejects the operation. Supply a fetch-compatible function to set headers or control credentials. With a Worker this function runs in the calling context and receives a cancellable signal.

The native reader caches up to 4 MiB of raw chunks per instance, capped at 4096 chunks. Set `chunkSize` in bytes from 1 to 4 MiB. A byte source may span up to 2,147,483,647 bytes. Decoded streams, images, indexes and output buffers have their own limits. A conventional PDF uses the header, trailer and cross-reference sections to locate pages. With a self-contained linearized first-page section, the reader can render the designated first page before loading the main cross-reference table. Its zero-based index is given by `/P` and defaults to zero. Later page access, metadata and internal link destinations may require additional ranges. `outline`, `structure`, `formFields`, `xfaFields`, `ocgs` and unsigned signature fields can use individual ranges. Checking a signed field’s byte coverage loads the original revision for verification, including any preamble. Editing and `save` also require the complete file. Whole-document operations and the 200 fallback have a 128 MiB limit.

`streamStats()` returns a copy of `{ linearized, contentLength, rangeSupported, chunksFetched, bytesFetched }`. Counts include completed response bodies and repeated reads after eviction. A 200 counts as one response. Opening bytes, editing successfully or closing clears the statistics to `null`.

The Worker removes aborted requests from the queue and rejects them with `AbortError`. Active fetches receive the abort. The bridge yields through Emscripten Asyncify at SDK progress checkpoints, including between batches of content operators. A long operator or codec call can delay cancellation until the next checkpoint. The document remains usable for the next render. Cancellation requires no shared memory or cross-origin isolation.

## Render several pages concurrently

```js
import { createPDFWorkerPool } from "./wasm/pdf.mjs";

const pool = await createPDFWorkerPool({ workers: 2 });
try {
  await pool.open(await file.arrayBuffer());
  const [visible, next, layer] = await Promise.all([
    pool.render(0, 800, { priority: 10 }),
    pool.render(1, 240, { priority: 1 }),
    pool.textLayer(0, { priority: 5 }),
  ]);
  console.log(visible.width, next.width, layer.text);
} finally {
  await pool.destroy();
}
```

The default is the smaller of four and the reported hardware concurrency, with one Worker when unavailable. Each Worker owns a WASM instance, document and cache. Account for those copies when choosing `workers`. The pool accepts the same `fallback` and `wasmBinary` bytes as a single Worker. `open`, `openUrl` and `close` wait for earlier jobs and finish on all Workers before later jobs start. If an open fails, the pool closes all copies. With a URL each Worker requests its own ranges and the pool reports aggregate transfer counts.

Higher numeric priorities run first among waiting `render`, `renderTile` and `textLayer` jobs. Ties use submission order. Priority defaults to zero. Pass `signal` alongside `priority` to cancel a job. Running jobs continue until completion or cancellation. `destroy()` rejects outstanding work and terminates every Worker. Use a single Worker for editing.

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

The direct factory initializes asynchronously. Calls on bytes opened with `open(bytes)` stay synchronous unless a signal is supplied. Await operations after `openUrl`, when passing a signal, or while another asynchronous operation is pending. TypeScript uses `PDFResult<T>` for methods that can also return a promise. The Worker returns promises for document operations. Both engines expose `pageCount` and `streamStats()` synchronously. Read them after the operation resolves. Page indices start at zero.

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

Use `renderTile` to request just the visible rectangle at high zoom. For [large Flate images](../tools/hell_corpus/wild/zoom.md), a cropped view can stream a source of up to 64 Mi pixels through a box filter. The output texture for this path contains at most 4 Mi pixels. A rectangle covering the entire page uses the full-page limits. Use integer tile origins and keep the scale fixed across adjacent tiles.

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
- **Text & reading order** — `textLayer(i, { rtl, vertical, yDown, bidi })` returns UTF-8 byte ranges, glyph spans, word quads and a geometric `readingOrder` permutation for up to eight horizontal columns. A full-width heading can separate sections with different gutters. Set `bidi: true` for mixed-direction horizontal lines. The reader counts words with strong characters to infer the page direction. `rtl: true` forces a right-to-left base. Numbers stay left-to-right within the run. Each word is indivisible. `readingText` joins the ordered words and inserts line and column breaks. Byte ranges and DOM selection refer to `text`, which stays in source order.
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

The [field snapshot](pdf.d.ts) includes effective flags, values, options and page widgets. Use export values for controls, including the checkbox’s `onState` or `"Off"`. Text supports explicit line breaks, widget-width multiline wrapping (preserving stored values), eligible comb fields, and custom entries on editable single-select combos. Use the dedicated methods below for calculations and XFA. Bidirectional appearances and pushbuttons remain outside the writing scope.

### Calculations and XFA datasets

Each method runs on the direct engine and the single Worker. A pool can read XFA snapshots. Send related changes together so a rejected value leaves the entire batch unchanged.

```js
// On an AcroForm with units, rate and a computed total, supply the inputs.
const revision = await pdf.setCalculatedFormFields({units: "4", rate: "2.75"});
const fields = await pdf.formFields(0);
console.log(revision.length, fields.find(f => f.name === "total")?.values);
```

For appearance updates, supply a fallback font covering all input and calculated values, including decimal digits. Without a host font, printable ASCII uses Helvetica. If the supplied font lacks a required glyph, the update is rejected.

The calculator recognizes complete `AFSimple_Calculate` calls (SUM, AVG, PRD, MIN, MAX) in the PDF's calculation order and inclusive `AFRange_Validate` checks. It updates field values and appearances. Only decimal text and single-choice values are accepted as operands. The reader never executes embedded JavaScript.

```js
// On a different document with a repeated XFA group, use its exact indexed path.
const items = await pdf.xfaFields();
const row = items.find(item => item.path === "order[0].row[1].amount[0]");
if (row) await pdf.setXfaFields({[row.path]: "12.50"});
```

XFA updates modify existing simple data values in a datasets packet or XDP stream. They preserve other XML and packet bytes. A hybrid form must have matching writable text fields with identical paths and old values. Writers require eligible unsigned documents. Adding dataset rows, executing arbitrary scripts and writing signatures remain unsupported. See [the native API](../docs/API.md#exr_pdf_xfa_write) for limits.

### Preview a dynamic form

`xfaLayout()` returns positioned fields with a zero-based page, bounds in points from the top left, an indexed `templatePath` and a nullable dataset `path`. An exact match to a PDF widget uses the widget's final rectangle and sets `fromWidget`. Pure dynamic templates can have more layout pages than the PDF's placeholder page tree. Supply a container and its width and height in points for each layout page.

```js
import {renderXfaLayer} from "./wasm/pdf.mjs";

const edits = Object.create(null);
const fields = await pdf.xfaLayout();
const info = await pdf.pageInfo(0);
renderXfaLayer(overlay, fields, info, {
  page: 0, scale: 1.5, preview: true,
  async onChange(templatePath, value) {
    edits[templatePath] = value;
    const next = await pdf.previewXfaFields(edits);
    displayTotals(next.filter(field => field.calculation === "computed"));
  },
});
```

Preview edits use template paths and last only for the call. They work even when a blank template has no datasets. The default overlay mode supplies dataset paths and disables unbound controls. To persist eligible edits and recalculate the form, call `setCalculatedXfaFields({[field.path]: value})` with a non-null path. A rejected update leaves the previous document open. The worker pool exposes the read and preview methods. Use the direct engine or one Worker to write a revision.

The [layout and calculation contract](../docs/API.md#exr_pdf_xfa_layout_read) lists the supported numeric grammar. Check each field's `calculation` status before using a total. An unsupported formula or missing source leaves the prior value visible. The overlay supplies controls and accessible labels. Rich text, full template artwork, event-driven changes and general JavaScript are outside this subset.

## Ownership and limits

| Operation | Contract |
| --- | --- |
| `open(bytes, { password })` | Accepts `ArrayBuffer` or `Uint8Array`. Strings are encoded as UTF-8. Password bytes can be passed directly. Read-only snapshots share the opened document’s authentication. Incremental editing of encrypted input is unsupported. |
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

### Size and streaming checks

The packed Adobe CMaps stay in the module. The PDF reader can decode CJK text on the first synchronous call, including offline. The [table packer](../tools/pack_pdf_tables.py) compresses the CMaps and Unicode preparation data losslessly. WASM omits the 569,208-byte Noto Sans file. Zero-filled runs in initialized memory make the on-disk saving smaller than the font file.

The following sizes are bytes. Code and data count section payloads, so the total also includes framing and other sections.

| Revision | Code | Data | Total |
| --- | ---: | ---: | ---: |
| `75258d97f` | 1,623,223 | 668,229 | 2,297,692 |
| `d24f5427e` | 2,457,756 | 669,124 | 3,133,588 |
| `179838178` | 2,567,439 | 1,424,926 | 3,999,148 |
| Current | 1,680,427 | 764,779 | 2,453,682 |

The first increase was mostly code. The second added 755,802 bytes of data, including the font and the CMaps. With a host font and the Release `-O3` defaults, the module measured 3,442,797 bytes with default Asyncify instrumentation, 2,672,989 with the targeted callbacks and 2,579,654 with Asyncify disabled for measurement. The last configuration cannot stream PDFs.

Asyncify has two suspension points, a byte-range fetch and a worker yield. The [link options](CMakeLists.txt) name indirect calls that can reach them. Binaryen follows direct callers. Rendering can fetch more data after open, including a shading function, an image mask or a Form inside a tiling pattern. The streaming test places each in a separate range and compares the pixels with an in-memory render.

When changing the toolchain, optimization flags or callbacks, inspect a build with `-DCMAKE_EXE_LINKER_FLAGS=-sASYNCIFY_ADVISE=1` and rerun both suites below. Inlining can move a callback into its caller. The reader test validates the module and checks the 2.35 MiB raw and 1 MiB Brotli budgets.

### Compiler comparison

This build links at `-Oz` with LTO for the private codecs. It uses `-Os` for most graphics and radial shading, `-O2` for mesh shading and the ICC wrapper, and `-O3` for LittleCMS tone curves and interpolation. The bridge, most PDF sources, selected graphics files and private dependencies use `-Oz`. The [font packer](../tools/pack_pdf_names.py) stores compressed glyph names and a dense array of Adobe glyph values indexed by the original glyph number. It checks the name boundaries and reserves 0xffff for names with no mapping. The Web module inflates the differences between adjacent 16-bit entries once and restores the exact original values. The table below records the earlier compiler comparison. The [paint measurements](../tools/hell_corpus/wild/speed/README.md) cover subsequent gradient, mesh and colour changes. SIMD worked in all three runtimes, but the full `-msimd128` build exceeded both limits.

| Emscripten 4.0.21 flags | Raw bytes | Brotli bytes | Node 24.19 | Node 26.15 | Chrome 158 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `-O3` | 2,672,989 | 1,044,748 | 1.21× | 1.29× | 1.24× |
| `-Os` | 2,208,020 | 954,053 | 1.06× | 1.15× | 1.10× |
| `-Oz` | 2,135,656 | 933,625 | 1.01× | 1.05× | 1.05× |
| `-O3 -msimd128` | 2,758,060 | 1,058,130 | 1.16× | 1.23× | 1.17× |
| Release mix | 2,444,635 | 993,464 | 1.13× | 1.23× | 1.20× |

The Windows x64 comparison used the same 31 first pages or requested tiles from the [PDF benchmark corpus](../docs/validation/PDFJS_200_BENCHMARK.md) in each runtime. All builds used the host font and targeted Asyncify. Every image matched `179838178`. After one warm-up, each case rotated the build order across seven timed renders. The table reports the median of the per-case speedups, dividing the original median time by each build's median time. Compare within each column because machine load varied between runs.

For the full comparison, the [WASM benchmark driver](../tools/hell_corpus/run_pdfjs.mjs) ran each PDF in a fresh Node 26.0.0 process per build, alternating which build went first. Both used the same Liberation Sans fallback. The 472 documents covered 644 pages and three additional tiles. Raster hashes, text and errors matched across the two builds, including the original rendering failures. Both rendered 439 complete documents.

On the 438 documents timed by all three engines in the published corpus, the median of the seven-run render medians fell from 13.7244 to 9.6044 ms (1.43×). The median per-document speedup was 1.17×. Summing the document medians gave 37.60 s before and 31.43 s after. These measurements compare the original and release binaries on the same inputs. The older 7.998 ms and 13.832 ms results came from different benchmark runs with 425 and 438 eligible documents.

## Verify a checkout

Use Node 24 or 26, Python 3.10+ and an installed Chrome. Set `CHROME` to the executable path when necessary. The [headless browser test](../tests/test_pdf_browser.mjs) runs the reader checks and the [Showcase suite](../tests/test_showcase.mjs). Run `node tests/test_showcase.mjs` on its own to check the static export, loopback server, editing and live comparisons.

```sh
node showcase/quickstart/pages.mjs
node tests/test_wasm_reader.mjs --require-extended --require-reader-pro
node tests/test_wasm_streaming.mjs
python tests/pdf_parity_corpus.py
npm install --prefix build --no-audit --no-fund playwright-core@1.65.2 typescript@5.9.3
node build/node_modules/typescript/bin/tsc --noEmit --strict --target ES2022 --module NodeNext --moduleResolution NodeNext --lib ES2022,DOM wasm/pdf.d.mts wasm/pdf.d.ts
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
