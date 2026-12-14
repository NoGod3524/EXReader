# EXReader for Node.js

Install the tarball built for your OS and architecture with
`npm install --offline /path/to/exreader-3.42.0.tgz`. The ESM package includes
TypeScript declarations and the native executable and shared library.

```js
import { openDocument } from 'exreader';
const doc = await openDocument('book.pdf');
console.log(await doc.extractText(0), (await doc.renderPagePng(0)).length);
```

Use `doc.pageCount` for PDF or EPUB page count. `renderPagePng` returns a Node
`Buffer`. For PDF, pass `{ dpi: 150 }` as the second argument to render at 150
dpi. `doc.search('keyword')` returns case-sensitive matches with page-local
UTF-8 byte offsets, up to 1,000 matches by default. Page indexes are zero-based.
`openDocument(path, { font })` accepts a font covering your book's scripts.

Each operation uses a short-lived native process that reopens the path. Keep
the document file available and unchanged while using its JavaScript object.
No persistent handle needs closing. Pass an AbortSignal per operation, for example
`await doc.search('keyword', { signal: AbortSignal.timeout(5000) })`. Cancellation
stops that call's bridge process. It leaves other calls on the document alone.
Bridge failures have `code === 'EXREADER_BRIDGE'`, an `operation` and a native
process error in `cause`. PNG buffers belong to the caller.

To build and run the native tests, use `python bindings/node/build_package.py --test`
from the repository. The result goes to `dist/<platform>/`.
