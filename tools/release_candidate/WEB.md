# EXReader WebAssembly PDF evaluation package

Install the local tarball with `npm install --offline ./exreader-wasm-<version>.tgz`.
This private ESM package ships the engine, loader, Worker modules and TypeScript declarations.

```js
import { readFile } from 'node:fs/promises';
import { createPDFEngine } from 'exreader-wasm';
const pdf = await createPDFEngine({ fallback: await readFile('NotoSans-Regular.ttf') });
try {
  await pdf.open(await readFile('book.pdf'));
  const { width, height, rgba } = await pdf.render(0, 640);
  console.log(width, height, rgba.length, await pdf.text(0));
} finally { pdf.destroy(); }
```

Provide your own licensed font file for unembedded fonts. The example uses Noto Sans Regular.
For static hosting, keep the module files together and serve .wasm as application/wasm.
Distribute LICENSE, THIRD_PARTY_NOTICES.md and notices.zip with the engine.
