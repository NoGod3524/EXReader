# EXReader PDF WebAssembly SDK

Use this ES module package from Node.js or a browser with WebAssembly, module Workers, Fetch and Web Crypto. The distribution includes the Rust PDF engine, JavaScript entry point, Worker modules and TypeScript declarations.

```js
import { createPDFWorkerEngine } from "exreader-pdf-wasm";

export async function inspect(bytes) {
  const pdf = await createPDFWorkerEngine();
  try {
    const pages = await pdf.open(bytes);
    const page = await pdf.pageInfo(0);
    const layer = await pdf.textLayer(0, {bidi:true});
    return {pages, page, text:layer.readingText};
  } finally {
    await pdf.destroy();
  }
}
```

Use `createPDFEngine` for a synchronous in-memory document and `createPDFWorkerPool` for parallel page jobs. Await HTTP-backed operations. Serve the complete directory as static files with `.wasm` using `application/wasm` and `.mjs` using `text/javascript`. Use a secure context for browser crypto operations.

Page indexes are zero-based. Text offsets count UTF-8 bytes in `text`. Rendered buffers use straight RGBA. Pass an ordered `fallback` list of font bytes or `{data,faceIndex}` entries for missing fonts. Save the returned revision bytes after successful edits.

Pass a dedicated element to `renderStructureLayer(element, layer, structure, {page})` to expose tagged reading order and image descriptions. When using both this semantic tree and `renderTextLayer`, hide only the duplicate visual text from assistive technology. Keep the annotation and form layers accessible.

`renderFormLayer(element, fields, pageInfo, {scale, onChange})` renders AcroForm widgets from `formFields(page)`. Without a change handler the widgets are read-only. The host validates proposals, applies them with `setFormField` or `setCalculatedFormFields`, persists the returned bytes and refreshes the widgets. An edit that fails leaves the document unchanged. Document scripts are never passed to a JavaScript engine.

The default WebAssembly module includes portable ICC conversion and the [CMYK profile notice](pkg/default-cmyk-profile.txt).

The current renderer has known differences in synthesized annotations, color profiles, scanned images and optional-content layers. See `rust/docs/wasm.md` in the repository for verification commands and limits. Source builds run `node wasm/build.mjs` from the Rust workspace before packaging.
