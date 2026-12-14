# Render Lab on Windows

[Raw timings and hashes](reader-display.json) · [Scheduler tests](../../tools/production_tiles.test.mjs) · [Existing zoom evidence](../../tools/hell_corpus/wild/zoom.md)

The visible tile queue now biases its focal point towards vertical scrolling by at most 192 physical pixels. New viewport requests replace the pending list. Only one render is in flight. Discard its errors and results when the corresponding tile is no longer visible. A visible error still reaches the user. The previous image stays during the zoom debounce. There is no new preloading or cancellation claim. The current scheduler evicts nonvisible tiles, without a device-specific byte budget.

Reproduction on Windows with Node 24.19.0, Python 3.14.7 and Chrome installed at the default location, from the repository root:

```powershell
npm install --prefix "$d/ui" --no-audit --no-fund playwright-core@1.65.2
$env:NODE_PATH="$d/ui/node_modules"
node --test tools/production_tiles.test.mjs
node tests/test_showcase.mjs
node tools/production_reader.mjs
```

At e9e5d8eb8c1107c9d8102db1c11adf5f234ba6f7 both scheduling checks passed. The existing showcase test initially stopped twice because the Windows output code page could not represent the checkout path in build and server messages. The final run passed static export, 2× tiles, navigation, links, form editing, drop, invalid-file recovery, comparison and JSON export with zero showcase errors, external requests and private writes. The test launched a loopback server. The WASM module was unchanged from the baseline, with prebuilt compiler provenance NOT VERIFIED.

Five new headless Chrome contexts shared one browser. Each loaded the same Atlas PDF on loopback in an 1100 × 800 viewport at 2×. Navigation start to the ready tile canvas plus two animation frames took a median **499.7 ms**. Requesting the next page through Playwright took **180.7 ms** by the same endpoint. Browser startup is excluded. These intervals include client scheduling and automation, with other tests active. No physical display measurement or speedup inference.

No bitmap budget change. The previously documented 10240 × 6400 Flate reduction can still lose detail. New high-zoom fidelity measurements, live HTTP Range latency, cross-page selection, reading order, assistive technology, signatures, OCG UI, directional prefetch and fast-scroll previews are NOT VERIFIED in this run.
