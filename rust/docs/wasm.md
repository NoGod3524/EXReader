# Rust PDF WebAssembly SDK

The `exreader-wasm` crate binds `exreader-pdf` and `exreader-core` to the JavaScript API declared in [pdf.d.ts](../wasm/pdf.d.ts). The public entry point is [pdf.mjs](../wasm/pdf.mjs). This build uses Rust, wasm-bindgen and the existing MIT-licensed JavaScript Worker and HTTP helpers. It is independent of the Emscripten engine and its build artifacts.

## Build and verify

Run the following from `rust/`. Use a Rust toolchain compatible with the workspace manifest, Node.js 24, npm and a matching wasm-bindgen CLI. The build driver also accepts an absolute executable path through `WASM_BINDGEN`.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
node wasm/build.mjs
node wasm/smoke.mjs
node wasm/test.mjs streaming semantics cases
node wasm/test.mjs reader
node wasm/browser.mjs
```

The build uses Cargo.lock, the size-optimized `wasm` profile and an 8 MiB stack. It writes `wasm/pkg/exreader.js` and `wasm/pkg/exreader_bg.wasm`. Build both together when updating the crate. For an unoptimized diagnostic build, use `node wasm/build.mjs --debug`.

Production builds remove the Wasm name and producers sections with wasm-bindgen. Set `WASM_OPT` to a local Binaryen wasm-opt executable for an additional `-Oz` pass. The npm distribution also works with `WASM_OPT_JS` set to the absolute path of its Node script. Choose one of these options. This extra pass keeps the complete module together and requires no runtime dependencies. Debug builds skip both size reductions.

The following commands use Binaryen 123.0.0 from the public npm registry. Only the initial tool installation requires npm access.

```sh
npm install --prefix ./target/wasm-tools --no-package-lock --no-save --ignore-scripts binaryen@123.0.0
WASM_OPT_JS="$PWD/target/wasm-tools/node_modules/binaryen/bin/wasm-opt" node wasm/build.mjs
```

Release builds remap the project, user home, Cargo and rustup directories to generic names in compiler-generated paths. The driver passes these arguments through `CARGO_ENCODED_RUSTFLAGS` to the build process only, preserving inherited flags and paths containing spaces. Debug builds keep the original source paths.

The browser test runs a local headless Chromium executable, a fresh test profile under `target/` and a temporary loopback origin. Set `CHROME` when the executable is outside the default location. The test exercises native DOM selection, safe links, internal navigation, XFA preview and persistence, range reads and pixel agreement between the main module and real Workers.

```sh
cargo fmt -p exreader-wasm -- --check
cargo test --locked -p exreader-wasm
cargo clippy --locked -p exreader-wasm --all-targets -- -D warnings
cargo clippy --locked -p exreader-wasm --target wasm32-unknown-unknown -- -D warnings
cargo test --locked -p exreader-pdf --test pdf_text_sdk
```

## Package

Build first. The tarball contains the compiled module, wrappers, Workers, declarations and MIT license. The package is private and can be installed from a local archive. On Windows, use `npm.cmd` if the shell blocks npm.ps1.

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

## Resource limits

Memory-backed documents and whole-document HTTP operations are limited to 128 MiB. Range sources accept logical lengths up to 2,147,483,647 bytes. The HTTP origin must supply correct byte ranges and identity encoding. An initial 200 response falls back to a bounded full download. For cross-origin reads, expose range and validator headers to the browser.

A missing range unwinds the synchronous operation. The JavaScript driver awaits the missing chunk and retries against the bounded Rust cache. No Wasm references live across that await. A single working set can use up to 128 MiB and 262,144 chunks. Chunk sizes range from 1 byte to 4 MiB. Small chunks can make retries expensive. Active HTTP requests and queued operations can be aborted immediately. Synchronous CPU work observes cancellation at JavaScript scheduling boundaries. Use Workers for expensive rendering.

## Compatibility checks

The test driver redirects imports and fixture URLs in temporary copies under `target/wasm-tests/`. It leaves the repository tests untouched.

| Command | Coverage |
| --- | --- |
| `node wasm/smoke.mjs` | Local bytes, invalid input, exact tile crops, transactional edits, signed-field metadata, XFA, Worker and pool ownership |
| `node wasm/test.mjs streaming` | Original streaming suite, including sparse 2 GiB reads, cancellation and parallel range loading |
| `node wasm/test.mjs semantics` | Sixteen independent original reader checks covering tagged text, CMaps, mixed scripts, credentials, signatures and dynamic forms |
| `node wasm/test.mjs cases` | All 29 separately callable reader checks, including the rendering comparisons |
| `node wasm/test.mjs reader` | Original complete reader script, including both size assertions |

### Current results

With Node.js 24.19.0, both production builds passed the direct, Worker and pool smoke tests, the original streaming suite, all 16 semantic checks and all 29 independent reader cases. These include calibrated gray and default ICC spaces, invalid scan padding, reduced one-bit previews, partial Flate rows and columns, and large-image tile limits.

| Build | Wasm bytes | gzip level 9 | Brotli | npm archive |
| --- | ---: | ---: | ---: | ---: |
| wasm-bindgen 0.2.130 | 5,690,207 | 2,341,898 | 1,852,887 | 2,362,979 |
| With Binaryen 123.0.0 `-Oz` | 5,228,307 | 2,404,873 | 1,909,454 | 2,424,311 |

The extra pass reduces the raw module but increases both compressed sizes. It remains optional. Each local npm archive contained 13 files. Both unpacked SDKs passed the Node smoke test.

The original `reader` script stops at its 2.35 MiB raw limit. Both builds also exceed the 1 MiB Brotli limit. The module retains the synchronous in-memory API, including rendering, text extraction and font resolution, without sidecar downloads.
