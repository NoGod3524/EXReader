// SPDX-License-Identifier: MIT
// One engine and one PDF per process. The parent supplies an isolated cwd with
// build/pdfjs and node_modules, the layout expected by tools/pdfjs_node.mjs.
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { performance } from "node:perf_hooks";

const job = JSON.parse(readFileSync(process.argv[2], "utf8"));
const data = readFileSync(job.file);
const digest = bytes => createHash("sha256").update(bytes).digest("hex");
if (digest(data) !== job.sha256) throw new Error("Stale PDF input");

const result = { pages: 0, surfaces: [], text: [], timings: [], errors: [] };
const warnings = new Set();
const shorten = err => String(err).replace(/\s+/gu, " ").slice(0, 200);
const root = resolve("build/pdfjs");
const peak = () => process.resourceUsage().maxRSS / 1024;
const fail = (stage, e) => result.errors.push(stage + " / " + shorten(e));

async function pdfjsAdapter() {
  // Keep recoverable renderer warnings as evidence. A resolved render promise
  // alone does not tell us whether an item was silently dropped.
  console.warn = console.log = (...args) => warnings.add(shorten(args.join(" ")));
  const { canvas, pdfjs } = await import("../pdfjs_node.mjs");
  warnings.delete("Warning: Please use the `legacy` build in Node.js environments.");
  if (typeof Math.sumPrecise !== "function") throw new Error("Missing Math.sumPrecise");
  const require = createRequire(resolve("build/package.json"));
  const version = require("@napi-rs/canvas/package.json").version;
  if (pdfjs.version !== "6.5.438" || version !== "1.0.13") {
    throw new Error("Expected PDF.js 6.5.438 and @napi-rs/canvas 1.0.13");
  }
  let task, doc;
  return {
    async open() {
      task = pdfjs.getDocument({
        data: new Uint8Array(data), useSystemFonts: false, isEvalSupported: false,
        standardFontDataUrl: join(root, "standard_fonts") + "/",
        cMapUrl: join(root, "cmaps") + "/", cMapPacked: true,
        wasmUrl: join(root, "wasm") + "/", iccUrl: join(root, "iccs") + "/",
        useWorkerFetch: false, verbosity: 1,
      });
      doc = await task.promise;
      return doc.numPages;
    },
    async render(index, tile) {
      const page = await doc.getPage(index + 1);
      const scale = tile?.scale ?? job.width / page.getViewport({ scale: 1 }).width;
      const viewport = page.getViewport({ scale });
      const width = tile?.w ?? Math.ceil(viewport.width);
      const height = tile?.h ?? Math.ceil(viewport.height);
      if (width < 1 || height < 1 || width > 4097 || height > 16384) throw new Error("Invalid viewport");
      const target = canvas.createCanvas(width, height);
      const ctx = target.getContext("2d");
      const transform = tile ? [1, 0, 0, 1, -tile.x, -tile.y] : null;
      await page.render({ canvas: target, canvasContext: ctx, viewport, transform,
                          background: "white", annotationMode: pdfjs.AnnotationMode.ENABLE }).promise;
      return { width, height, rgba: ctx.getImageData(0, 0, width, height).data };
    },
    async text(index) {
      const page = await doc.getPage(index + 1);
      const content = await page.getTextContent();
      return content.items.map(i => (i.str ?? "") + (i.hasEOL ? "\n" : "")).join("");
    },
    async close() { await task?.destroy(); },
    destroy() {},
  };
}

async function wasmAdapter() {
  const { createPDFEngine } = await import("../../wasm/pdf.mjs");
  const fallback = readFileSync(join(root, "standard_fonts/LiberationSans-Regular.ttf"));
  const exr = await createPDFEngine({ fallback });
  return {
    open: () => exr.open(data),
    render: (index, tile) => tile ? exr.renderTile(index, tile) : exr.render(index, job.width),
    text: index => exr.text(index),
    close: () => exr.close(),
    destroy: () => exr.destroy(),
  };
}

const init = performance.now();
const engine = await (job.engine === "wasm" ? wasmAdapter() : pdfjsAdapter());
if (job.profile) Object.assign(result, { init_ms: performance.now() - init, trials: [] });
const indices = job.indices ?? Array.from({ length: job.pages }, (_, i) => i);
const targets = indices.map(i => [i, job.region ?? null]);
if (job.tile) targets.push([0, job.tile]);

async function trial(first) {
  const start = performance.now();
  let count;
  try {
    count = await engine.open();
  } catch (e) {
    fail("open", e);
    return;
  }
  const open = performance.now() - start;
  if (first) result.pages = count;
  if (job.pages !== null && count !== job.pages) fail("page count", count + " vs " + job.pages);
  let render = 0, firstPage = null;
  for (const [slot, [index, tile]] of targets.entries()) {
    if (index >= count) continue;
    let image;
    try {
      const before = performance.now();
      image = await engine.render(index, tile);
      render += performance.now() - before;
      if (slot === 0) firstPage = open + render;
    } catch (e) {
      fail(job.region ? "tile p" + (index + 1) : tile ? "tile" : "render p" + (index + 1), e);
      continue;
    }
    const { width, height, rgba } = image;
    if (!width || !height || rgba.byteLength !== width * height * 4) throw new Error("Bad RGBA");
    const hash = digest(rgba);
    if (first) {
      writeFileSync(join(job.output, slot + ".rgba"), rgba);
      result.surfaces.push({ slot, width, height, hash });
    } else if (hash !== result.surfaces[slot].hash) {
      fail("repeat", "different pixels at target " + slot);
    }
  }
  if (job.profile) result.trials.push([open, firstPage, render]);
  if (first) {
    result.peak_mib = peak();
    for (const i of indices) {
      if (i >= count) {
        result.text.push(null);
        continue;
      }
      try {
        result.text.push(await engine.text(i));
      } catch (e) {
        fail("text p" + (i + 1), e);
        result.text.push(null);
      }
    }
  } else {
    result.timings.push([open, render]);
  }
}

try {
  for (let i = 0; i <= job.rounds; i++) {
    try {
      await trial(i === 0);
    } finally {
      await engine.close();
    }
    if (result.errors.some(e => !e.startsWith("text "))) break;
  }
} finally {
  engine.destroy();
}
if (warnings.size) result.warnings = [...warnings].slice(0, 6);
writeFileSync(join(job.output, "result.json"), JSON.stringify(result));
