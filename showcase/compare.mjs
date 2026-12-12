// SPDX-License-Identifier: MIT
// The head-to-head runner uses fresh workers. Previews, hashes and pixel
// inspection never contribute to the per-engine timings.
import { createPDFWorkerEngine } from "./wasm/pdf.mjs";

const $ = id => document.getElementById(id);
const ms = new Intl.NumberFormat("en", { maximumFractionDigits: 2 });
const pdfjsAssets = new URL("./pdfjs/", import.meta.url);
const params = new URLSearchParams(location.search);
const token = params.get("track");
const engineName = engine => engine === "wasm" ? "WebAssembly" : "Native DLL";

async function post(path, signal) {
  const response = await fetch("./api/" + path, {
    method: "POST", signal, headers: { "X-Showcase": "1", "X-Session": token || "" },
  });
  const json = response.headers.get("content-type")?.includes("application/json");
  const data = json ? await response.json() : await response.arrayBuffer();
  if (!response.ok || data.error) throw new Error(data.error || "HTTP " + response.status);
  return data;
}

async function measuredBrowser(run, rss) {
  if (rss) {
    const sample = await post("memory/start");
    if (sample.id) {
      let value, memory;
      try {
        value = await run();
      } finally {
        memory = await post("memory/stop?id=" + encodeURIComponent(sample.id));
      }
      return Object.assign(value, memory);
    }
  }
  const heap = () => performance.memory?.usedJSHeapSize;
  let peak = heap();
  if (!Number.isFinite(peak)) return run();
  const timer = setInterval(() => { peak = Math.max(peak, heap()); }, 25);
  try {
    const value = await run();
    return Object.assign(value, {
      heap_bytes: Math.max(peak, heap()),
      memory_scope: "Shared page JS heap sampled every 25 ms. May exclude worker and WASM allocations.",
    });
  } finally {
    clearInterval(timer);
  }
}

async function openJS(bytes, signal) {
  const pdfjs = await import("./pdfjs/build/pdf.min.mjs");
  pdfjs.GlobalWorkerOptions.workerSrc = new URL("build/pdf.worker.min.mjs", pdfjsAssets).href;
  signal?.throwIfAborted();
  const worker = new pdfjs.PDFWorker();
  let task;
  try {
    await worker.promise;
    if (!(worker.port instanceof Worker))
      throw new Error("pdf.js could not start a real browser worker");
    const data = bytes.slice();
    const t = performance.now();
    task = pdfjs.getDocument({
      data,
      worker,
      cMapUrl: new URL("cmaps/", pdfjsAssets).href,
      cMapPacked: true,
      standardFontDataUrl: new URL("standard_fonts/", pdfjsAssets).href,
      wasmUrl: new URL("wasm/", pdfjsAssets).href,
      iccUrl: new URL("iccs/", pdfjsAssets).href,
      useSystemFonts: false,
      isEvalSupported: false,
    });
    const doc = await task.promise;
    if (!doc.numPages || doc.numPages > 10000) throw new Error("The in-memory reader accepts 1 to 10,000 pages");
    return {
      doc, version: pdfjs.version,
      open_ms: performance.now() - t,
      close: async () => {
        try {
          await task.destroy();
        } finally {
          worker.destroy();
        }
      },
    };
  } catch (e) {
    try {
      if (task) await task.destroy();
    } finally {
      worker.destroy();
    }
    throw e;
  }
}

async function drawJS(doc, index, canvas) {
  const page = await doc.getPage(index + 1);
  try {
    const unit = page.getViewport({ scale: 1 });
    const viewport = page.getViewport({ scale: 640 / unit.width });
    const w = Math.ceil(viewport.width),
      h = Math.ceil(viewport.height);
    if (!(w > 0 && h > 0 && w <= 16384 && h <= 16384))
      throw new Error("Page exceeds the workbench pixel budget");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    await page.render({ canvasContext: ctx, canvas, viewport, background: "white" }).promise;
    ctx.getImageData(0, 0, 1, 1);
    return [w, h];
  } finally {
    page.cleanup();
  }
}

async function raceJS(bytes, signal, progress) {
  const handle = await openJS(bytes, signal),
    canvas = document.createElement("canvas");
  try {
    const page_ms = [],
      dimensions = [];
    for (let i = 0; i < handle.doc.numPages; i++) {
      signal.throwIfAborted();
      progress(i + 1, handle.doc.numPages);
      const t = performance.now();
      dimensions.push(await drawJS(handle.doc, i, canvas));
      page_ms.push(performance.now() - t);
    }
    return {
      pages: handle.doc.numPages,
      open_ms: handle.open_ms,
      first_ms: page_ms[0],
      deck_ms: page_ms.reduce((a, b) => a + b, 0),
      page_ms,
      dimensions,
      version: handle.version,
      real_worker: true,
    };
  } finally {
    canvas.width = canvas.height = 0;
    await handle.close();
  }
}

async function raceWasm(bytes, signal) {
  const worker = new Worker(new URL("./wasm-worker.mjs", import.meta.url), { type: "module" });
  let timer, abort;
  try {
    signal.throwIfAborted();
    return await new Promise((resolve, reject) => {
      abort = () => reject(signal.reason);
      signal.addEventListener("abort", abort, { once: true });
      timer = setTimeout(() => reject(new Error("WASM worker timed out")), 120000);
      worker.onerror = e => reject(new Error(e.message));
      worker.onmessage = ({ data }) => {
        if (data.ready) return worker.postMessage({ op: "race", bytes });
        if (data.error) reject(new Error(data.error));
        else resolve(data);
      };
      worker.postMessage({ op: "init" });
    });
  } finally {
    clearTimeout(timer);
    signal.removeEventListener("abort", abort);
    worker.terminate();
  }
}

function paint(canvas, { width, height, rgba }) {
  canvas.width = width;
  canvas.height = height;
  canvas
    .getContext("2d", { willReadFrequently: true })
    .putImageData(new ImageData(rgba, width, height), 0, 0);
  canvas.dataset.ready = "1";
  canvas.parentElement.style.setProperty("--page-ratio", width + " / " + height);
}

async function hash(data) {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
  return Array.from(digest, (n) => n.toString(16).padStart(2, "0")).join("");
}

async function inspect(pageIndex) {
  const ex = $("ex"),
    js = $("js");
  if (!ex.dataset.ready || !js.dataset.ready) return null;
  if (ex.width !== js.width || ex.height !== js.height) {
    $("diff-info").textContent =
      "Size mismatch · EXReader " +
      ex.width +
      "×" +
      ex.height +
      " / pdf.js " +
      js.width +
      "×" +
      js.height;
    return null;
  }
  const a = ex.getContext("2d").getImageData(0, 0, ex.width, ex.height).data;
  const b = js.getContext("2d").getImageData(0, 0, js.width, js.height).data;
  const overlay = new Uint8ClampedArray(b);
  let different = 0, absolute = 0, exreaderInk = 0, pdfjsInk = 0;
  for (let i = 0; i < a.length; i += 4) {
    const d = Math.abs(a[i] - b[i]) + Math.abs(a[i + 1] - b[i + 1]) + Math.abs(a[i + 2] - b[i + 2]);
    absolute += d;
    if (a[i] !== 255 || a[i + 1] !== 255 || a[i + 2] !== 255) exreaderInk++;
    if (b[i] !== 255 || b[i + 1] !== 255 || b[i + 2] !== 255) pdfjsInk++;
    if (d || a[i + 3] !== b[i + 3]) {
      different++;
      overlay[i] = 235;
      overlay[i + 1] = Math.round(b[i + 1] * 0.25);
      overlay[i + 2] = 158;
      overlay[i + 3] = 255;
    }
  }
  paint($("diff"), { width: ex.width, height: ex.height, rgba: overlay });
  $("overlay").disabled = false;
  $("diff").hidden = !$("overlay").checked;
  const pixels = a.length / 4;
  $("diff-info").textContent =
    different.toLocaleString() +
    " / " +
    pixels.toLocaleString() +
    " pixels differ · " +
    ms.format((100 * different) / pixels) +
    "%";
  return {
    page: pageIndex + 1,
    width: ex.width,
    height: ex.height,
    different_pixels: different,
    exreader_nonwhite_pixels: exreaderInk,
    pdfjs_nonwhite_pixels: pdfjsInk,
    pixels,
    mean_absolute_rgb: absolute / (pixels * 3),
    exreader_sha256: await hash(a),
    pdfjs_sha256: await hash(b),
  };
}

function metrics(result) {
  const body = $("metrics");
  body.replaceChildren();
  const { exreader: a, pdfjs: b, comparable, speedup } = result;
  const rows = [
    ["Open", "open_ms"], ["First-page render", "first_ms"], ["Full-deck render", "deck_ms"],
  ];
  if (a?.peak_bytes || b?.peak_bytes) rows.push(["Peak RSS", "peak_bytes"]);
  if (!b?.peak_bytes || a?.heap_bytes) rows.push(["Sampled page JS heap", "heap_bytes"]);
  rows.push(["First-page RGBA", "rgba"]);
  for (const [label, key] of rows) {
    const row = body.insertRow();
    const heading = document.createElement("th");
    heading.scope = "row";
    heading.textContent = label;
    row.append(heading);
    const time = key.endsWith("_ms");
    for (const side of [a, b]) {
      const cell = row.insertCell();
      const value = key === "rgba" && side ? side.dimensions[0][0] * side.dimensions[0][1] * 4 : side?.[key];
      cell.textContent = value == null ? (side ? "N/A" : "—")
        : time ? ms.format(value) + " ms" : ms.format(value / 1e6) + " MB";
      if (!time && key !== "rgba" && value != null) cell.title = side.memory_scope;
    }
    row.insertCell().textContent = time && comparable && a[key] > 0 && b[key] > 0
      ? ms.format(b[key] / a[key]) + "×" : "—";
  }
  $("ratio").textContent = speedup
    ? "Full-deck time ratio (PDF.js / EXReader) " + ms.format(speedup) + "×."
    : comparable == null ? "Measuring this document…"
    : "Ratios require two completed runs with equal page dimensions and measurable times.";
}

function clearImages() {
  for (const id of ["ex", "js", "diff"]) {
    delete $(id).dataset.ready;
    $(id).width = $(id).height = 0;
  }
  for (const label of document.querySelectorAll(".empty")) label.textContent = "Rendering…";
  $("overlay").disabled = true;
  $("diff").hidden = true;
  $("diff-info").textContent = $("ex-time").textContent = $("js-time").textContent = "";
  $("extracted").hidden = $("extract").hidden = true;
  $("extracted").textContent = "";
}

export class Comparison {
  constructor(status) {
    this.status = status;
    $("overlay").onchange = () => { $("diff").hidden = !$("overlay").checked; };
    $("cancel").onclick = () => this.controller?.abort();
  }

  get pages() {
    return Math.max(this.result?.exreader?.pages || 0, this.result?.pdfjs?.pages || 0);
  }

  async close() {
    const oldJS = this.js, oldWasm = this.wasm;
    this.js = this.wasm = null;
    await Promise.all([oldJS?.close(), oldWasm?.destroy()]);
  }

  async reset() {
    this.result = window.showcaseResult = null;
    $("export").disabled = true;
    $("run-details").textContent = "";
    clearImages();
    await this.close();
  }

  async run(file, engine, settings) {
    await this.reset();
    const { bytes, key } = file;
    const bundled = ["atlas", "book", "stream"].includes(key) && !file.edits;
    if (!bundled || !settings.native) engine = "wasm";
    const rss = !!(bundled && settings.rss && token);
    $("local-memory-method").hidden = !rss && engine !== "native";
    $("web-memory-method").hidden = rss;
    $("engine-label").textContent = engineName(engine);
    $("pdfjs-label").textContent = "Browser Worker";
    const order = params.get("order") === "pdfjs-first" ? ["pdfjs", "exreader"] : ["exreader", "pdfjs"];
    this.controller = new AbortController();
    const { signal } = this.controller;
    $("cancel").hidden = false;
    const result = this.result = {
      document: file.name, bytes: bytes.length, engine, width: 640, order, errors: [],
    };
    metrics(result);
    try {
      result.sha256 = await hash(bytes);
      for (const side of order) {
        signal.throwIfAborted();
        const label = side === "pdfjs" ? "PDF.js" : "EXReader " + engineName(engine);
        this.status("Rendering " + label + "…");
        try {
          if (side === "pdfjs") {
            const progress = (i, n) => this.status("Rendering PDF.js · page " + i + " / " + n);
            result.pdfjs = await measuredBrowser(() => raceJS(bytes, signal, progress), rss);
            $("pdfjs-label").textContent = result.pdfjs.version;
          } else if (engine === "wasm") {
            result.exreader = await measuredBrowser(() => raceWasm(bytes, signal), rss);
          } else {
            result.exreader = await post("native/race?sample=" + key, signal);
          }
        } catch (e) {
          signal.throwIfAborted();
          result.errors.push(label + " · " + e.message);
        }
        metrics(result);
      }
      signal.throwIfAborted();
      const a = result.exreader, b = result.pdfjs;
      result.comparable = !!(a && b && a.pages === b.pages &&
        JSON.stringify(a.dimensions) === JSON.stringify(b.dimensions));
      result.speedup = result.comparable && a.deck_ms > 0 && b.deck_ms > 0 ? b.deck_ms / a.deck_ms : null;
      $("run-details").textContent = "Order " + order.join(" → ") + " · SHA-256 " + result.sha256;
      metrics(result);
    } finally {
      $("cancel").hidden = true;
      this.controller = null;
    }
  }

  async preview(file, pageIndex) {
    clearImages();
    const result = this.result;
    const errors = [];
    if (result.exreader?.pages > pageIndex) {
      try {
        let image;
        if (result.engine === "wasm") {
          if (!this.wasm) {
            const response = await fetch("./pdfjs/standard_fonts/LiberationSans-Regular.ttf");
            if (!response.ok) throw new Error("Bundled fallback font unavailable");
            this.wasm = await createPDFWorkerEngine({ fallback: await response.arrayBuffer() });
            await this.wasm.open(file.bytes);
          }
          image = await this.wasm.render(pageIndex, 640);
        } else {
          const data = await post("native/page?sample=" + file.key + "&index=" + pageIndex);
          const view = new DataView(data);
          image = {
            width: view.getUint32(0, true), height: view.getUint32(4, true),
            rgba: new Uint8ClampedArray(data, 8),
          };
        }
        paint($("ex"), image);
        $("ex-time").textContent = ms.format(result.exreader.page_ms[pageIndex]) + " ms";
        $("extract").hidden = !this.wasm;
      } catch (e) {
        errors.push("EXReader preview · " + e.message);
      }
    }
    if (result.pdfjs?.pages > pageIndex) {
      try {
        this.js ||= await openJS(file.bytes);
        await drawJS(this.js.doc, pageIndex, $("js"));
        $("js").dataset.ready = "1";
        $("js").parentElement.style.setProperty("--page-ratio", $("js").width + " / " + $("js").height);
        $("js-time").textContent = ms.format(result.pdfjs.page_ms[pageIndex]) + " ms";
      } catch (e) {
        errors.push("PDF.js preview · " + e.message);
      }
    }
    result.preview = await inspect(pageIndex);
    for (const id of ["ex", "js"]) {
      if (!$(id).dataset.ready) $(id).parentElement.querySelector(".empty").textContent = "Page unavailable";
    }
    result.errors.push(...errors);
    this.status(result.errors.join(" · ") || "Complete · " + result.document, !!result.errors.length);
    window.showcaseResult = result;
    $("export").disabled = false;
  }
}
