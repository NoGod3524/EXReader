# Rust PDF WebAssembly SDK

The `exreader-wasm` crate binds `exreader-pdf` and `exreader-core` to the JavaScript API declared in [pdf.d.ts](../wasm/pdf.d.ts). The public entry point is [pdf.mjs](../wasm/pdf.mjs). This build uses Rust, wasm-bindgen and the existing MIT-licensed JavaScript Worker and HTTP helpers. It is independent of the Emscripten engine and its build artifacts.

## Build and verify

Run the following from `rust/`. Use a Rust toolchain compatible with the workspace manifest, Node.js 24, npm and a matching wasm-bindgen CLI. The build driver also accepts an absolute executable path through `WASM_BINDGEN`.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
node wasm/build.mjs
node wasm/tools/size.mjs
node wasm/smoke.mjs
node wasm/test.mjs streaming semantics cases
node wasm/test.mjs reader
node wasm/browser.mjs
```

Run automated builds inside the repository guard. Under `EXR_QA_DIR`, the driver assembles the entire package in `wasm-sdk/`. All checks and the size tool use this copy, including its generated glue. Package that folder inside the same guard run. The paths below describe manual builds outside the agent environment.

The build uses Cargo.lock, the size-optimized `wasm` profile and an 8 MiB stack. It writes `wasm/pkg/exreader.js` and `wasm/pkg/exreader_bg.wasm`. Build both together when updating the crate. For an unoptimized diagnostic build, use `node wasm/build.mjs --debug`.

Production builds remove the Wasm name and producers sections with wasm-bindgen. Set `WASM_OPT` to a local Binaryen wasm-opt executable for an additional `-Oz` pass. The npm distribution also works with `WASM_OPT_JS` set to the absolute path of its Node script. Choose one of these options. This extra pass keeps the complete module together and requires no runtime dependencies. Debug builds skip both size reductions.

The following commands use Binaryen 123.0.0 from the public npm registry. Only the initial tool installation requires npm access.

```sh
npm install --prefix ./target/wasm-tools --no-package-lock --no-save --ignore-scripts binaryen@123.0.0
export WASM_OPT_JS="$PWD/target/wasm-tools/node_modules/binaryen/bin/wasm-opt"
node wasm/build.mjs --optimize-transfer
node wasm/tools/size.mjs
```

With either Binaryen setting, `--optimize-transfer` selects code folding and two rounds of function merging in place of `-Oz`. The first merge can expose equivalent callers for the second round. This option needs a production build and leaves the synchronous API, data segments and standalone module layout intact. Omit the flag to minimize the raw module with `-Oz`. Unset both Binaryen variables to build with wasm-bindgen alone.

[The size diagnostic](../wasm/tools/size.mjs) validates the output and reports byte counts for the whole module, the code and data section payloads, and all remaining bytes. Pass one or more module paths to compare local builds. It uses the same gzip level and Brotli defaults as the reader test. The repeated body byte total excludes the first occurrence of each byte sequence. Different signatures and function references may prevent merging identical bodies.

Release builds remap the project, user home, Cargo and rustup directories to generic names in compiler-generated paths. The driver passes these arguments through `CARGO_ENCODED_RUSTFLAGS` to the build process only, preserving inherited flags and paths containing spaces. Debug builds keep the original source paths.

The browser test runs a local headless Chromium executable, a fresh test profile in the QA folder or under `target/` and a temporary loopback origin. Set `CHROME` when the executable is outside the default location. The test exercises native DOM selection, stream-scoped tagged content, image descriptions, AcroForm controls and edits, safe links, internal navigation, XFA preview and persistence, range reads and pixel agreement between the main module and real Workers.

```sh
cargo fmt -p exreader-wasm -- --check
cargo test --locked -p exreader-wasm
cargo clippy --locked -p exreader-wasm --all-targets -- -D warnings
cargo clippy --locked -p exreader-wasm --target wasm32-unknown-unknown -- -D warnings
cargo test --locked -p exreader-pdf --test pdf_text_sdk
```

## Package

Build first. The tarball contains the compiled module, wrappers, Workers, declarations, MIT license and the default CMYK profile notice. The package is private and can be installed from a local archive. On Windows, use `npm.cmd` if the shell blocks npm.ps1.

```sh
npm pack ./wasm --offline --ignore-scripts --cache ./target/npm-cache --pack-destination ./target
node -e "require('node:fs').mkdirSync('target/wasm-unpacked',{recursive:true})"
tar -xf target/exreader-pdf-wasm-3.42.0.tgz -C target/wasm-unpacked
node wasm/smoke.mjs target/wasm-unpacked/package/pdf.mjs
node wasm/browser.mjs target/wasm-unpacked/package/pdf.mjs
```

For browser deployment, preserve the relative layout of all files in the archive. Serve `.mjs` and `.js` as JavaScript and `.wasm` as `application/wasm`. Module Workers and the binary must be accessible under the host's resource policy. The crypto dependencies use browser or Node Web Crypto. Serve over HTTPS or on a trusted loopback origin.

## Calling the SDK

```js
import { createPDFEngine, createPDFWorkerPool } from "./wasm/pdf.mjs";

export async function firstPage(bytes, fallback) {
  const pdf = await createPDFEngine({fallback});
  try {
    const count = pdf.open(bytes);
    const info = pdf.pageInfo(0);
    const text = pdf.textLayer(0, {bidi: true});
    const bitmap = pdf.render(0, 800);
    return {count, info, text, bitmap};
  } finally {
    pdf.destroy();
  }
}

export async function loadTiles(url, tiles, signal) {
  const pool = await createPDFWorkerPool({workers: 2});
  try {
    await pool.openUrl(url, {signal, chunkSize: 65536});
    return await Promise.all(
      tiles.map(tile => pool.renderTile(0, tile, {signal, priority: 1}))
    );
  } finally {
    await pool.destroy();
  }
}
```

- Each engine owns one active document. Successful opens and edits replace the current document. Failed in-memory opens and edits preserve it. The caller retains input buffers. Results are owned copies and can outlive the session. Call `close()` to release the document or `destroy()` to release the instance.
- `createPDFEngine` supports synchronous memory-backed operations. Await operations using `openUrl`, an abort signal or a Worker. `createPDFWorkerEngine` implements the asynchronous API. Pool workers independently open the document and run page jobs concurrently. Pool document changes are barriers. The pool supports the methods listed by `PDFWorkerPool`.
- Page numbers are zero-based. Coordinates in snapshots use original page space. Apply `pageInfo().matrix` to obtain display coordinates at scale 1. XFA controls already use top-left positions in points. Full renders use widths up to 4096 pixels and heights up to 16384. Tiles allow 4096 pixels per side. Pixel data is straight RGBA.
- Text spans, words and MCID ranges refer to UTF-8 byte positions in `text`. `readingText` is a separate copy in reading order. The browser helpers project spans, links and XFA inputs into host-owned elements.
- Supply up to 32 fallback faces as font bytes or `{data, faceIndex}` records. The first supplied face is the form-writing font. PDF passwords supplied as byte arrays must be valid UTF-8 and are limited to 1024 bytes.
- `setFormField`, `setCalculatedFormFields`, `setXfaFields` and `setCalculatedXfaFields` return a new PDF revision. `previewXfaFields` addresses template paths without writing. `save()` returns a copy. `setLayerVisibility` changes the current view only.
- `verifySignature` reports integrity. Explicit trust validation requires DER trust anchors and a UTC validation time. Supply CRLs for a complete revocation decision. A matching certificate fingerprint alone does not establish trust.

## Page layers

Use a dedicated element per layer. `renderStructureLayer` follows the structure
tree, maps a marked-content identifier within its page and stream, and
slices the text using UTF-8 byte offsets. It exposes headings, lists, table
roles and image descriptions. Unclaimed text remains readable. An untagged
page uses `readingText`. With both layers present, mark the visual text layer
`aria-hidden="true"` so assistive technology reads the text only once.
Keep the link and form layers available to the keyboard.

```js
import {renderStructureLayer, renderFormLayer} from "./wasm/pdf.mjs";

export async function mountPage(pdf, page, scale, semantic, forms, proposeEdit) {
  const snapshot = await pdf.textLayer(page, {bidi: true});
  renderStructureLayer(semantic, snapshot, await pdf.structure(), {page});
  renderFormLayer(forms, await pdf.formFields(page), await pdf.pageInfo(page),
                  {scale, onChange: proposeEdit});
}
```

AcroForm changes are proposals. The caller handles editing, saving,
reporting errors and rebuilding the form layer after a calculation or a
rejected edit. A multiple-selection field returns an array of export values.
Read-only, unsupported, password, rich-text and file-selection fields stay
passive. A host without an edit handler gets a read-only layer.

`setCalculatedFormFields` accepts `AFSimple_Calculate`, `AFRange_Validate`
and one numeric assignment to `event.value`. Expressions can use decimal
numbers, parentheses, unary signs, arithmetic, `this.getField("name").value`,
`Number`, and `Math.round`, `abs`, `ceil`, `floor`, `min` or `max`. The
interpreter enforces calculation order, rejects cycles, extra statements,
unrecognized operations and nonfinite results, and limits the expression
to 32 nested levels and 4,096 operands. The PDF supplies no executable JS
to the host. XFA uses its separate template and calculation APIs.

## Portable color

The default `exreader-wasm` feature `portable-icc` uses moxcms to transform
embedded profiles and display CMYK. Native builds with `icc` retain
LittleCMS even if both features are enabled. Both backends validate the
tag directory and data budgets before opening a profile. An unusable
embedded profile selects its PDF Alternate. The bundled display profile
is also used in the reverse direction for CMYK transparency groups. Test
the portable backend separately with
`cargo test --locked -p exreader-pdf --features portable-icc --lib`.
The transforms can differ in gamut mapping and channel rounding.

## Resource limits

Memory-backed documents and whole-document HTTP operations are limited to 128 MiB. Range sources accept logical lengths up to 2,147,483,647 bytes. The HTTP origin must supply correct byte ranges and identity encoding. An initial 200 response falls back to a bounded full download. For cross-origin reads, expose range and validator headers to the browser.

A missing range unwinds the synchronous operation. The JavaScript driver awaits the missing chunk and retries against the bounded Rust cache. No Wasm references live across that await. A single working set can use up to 128 MiB and 262,144 chunks. Chunk sizes range from 1 byte to 4 MiB. Small chunks can make retries expensive. Active HTTP requests and queued operations can be aborted immediately. Synchronous CPU work observes cancellation at JavaScript scheduling boundaries. Use Workers for expensive rendering.

## Compatibility checks

The test driver redirects imports and fixture URLs in temporary copies in the QA folder or under `target/`. It leaves the repository tests untouched.

| Command | Coverage |
| --- | --- |
| `node wasm/smoke.mjs` | Local bytes, invalid input, exact tile crops, transactional edits, signed-field metadata, XFA, Worker and pool ownership |
| `node wasm/test.mjs streaming` | Original streaming suite, including sparse 2 GiB reads, cancellation and parallel range loading |
| `node wasm/test.mjs semantics` | Sixteen independent original reader checks covering tagged text, CMaps, mixed scripts, credentials, signatures and dynamic forms |
| `node wasm/test.mjs cases` | All 29 separately callable reader checks, including the rendering comparisons |
| `node wasm/test.mjs reader` | Original complete reader script, including both size assertions |

### Size and compatibility

A Windows check with portable ICC, WebAssembly bindgen 0.2.130,
Binaryen 123.0.0 and Node 24.19.0 produced these results for the
first color-enabled SDK. Subsequent PDF fixes can change the byte counts.

| Build | Raw | gzip level 9 | Brotli | Code payload | Data payload |
| --- | ---: | ---: | ---: | ---: | ---: |
| wasm-bindgen | 6,281,488 | 2,709,341 | 2,184,587 | 4,434,650 | 1,825,356 |
| Driver `--optimize-transfer` | 6,070,368 | 2,702,223 | 2,179,917 | 4,224,866 | 1,825,388 |

The transfer build passed the streaming tests, all 16 semantic tests,
all 29 reader cases and the package checks in Node and headless Chrome.
The package also rendered page 1 of `2023.acl-long.905`, page 3 of
`2023.acl-long.635` and page 5 of `22-913_3204` at 640 pixels wide. The
original Emscripten size assertions still fail for the Rust package.

### Before portable ICC

The following measurements use a single wasm-bindgen 0.2.130 output compiled with Rust 1.99.0. Both optional passes use Binaryen 123.0.0. Node.js 24.19.0 measured the complete module in bytes.

| Build | Raw | gzip level 9 | Brotli | Code payload | Data payload |
| --- | ---: | ---: | ---: | ---: | ---: |
| wasm-bindgen | 5,590,800 | 2,315,659 | 1,843,595 | 4,003,268 | 1,567,724 |
| Binaryen `-Oz` | 5,143,435 | 2,383,170 | 1,901,569 | 3,606,113 | 1,524,962 |
| Driver `--optimize-transfer` | 5,400,530 | 2,309,756 | 1,837,739 | 3,814,300 | 1,567,724 |

The transfer pass removed 190,270 raw bytes and 5,856 Brotli bytes compared with wasm-bindgen alone. Repeated function body bytes fell from 73,070 to 6,055. The data section stayed the same size. The module includes 264,741 bytes across the 14 standard font programs and 250,740 bytes of precompressed CMaps. Even the smallest measured code section alone exceeds the raw size limit.

A second measurement after a PDF code change reduced the module from 5,591,445 to 5,401,176 raw bytes and from 1,844,661 to 1,839,086 Brotli bytes. Both variants exposed the same 31 exports and four imports. The optimized build passed direct, Worker and pool smoke tests, the streaming suite, all 16 semantic checks and all 29 independent reader cases.

The original `reader` command checks a maximum raw size of 2.35 MiB and a Brotli size strictly below 1 MiB. All three builds exceed both limits. The command stops at the raw assertion. Run the independent suites above for feature coverage.
