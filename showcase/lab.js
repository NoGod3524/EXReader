import * as pdfjs from "./pdfjs/build/pdf.min.mjs";
const pdfjsAssets = new URL("./pdfjs/", import.meta.url);
pdfjs.GlobalWorkerOptions.workerSrc = new URL("build/pdf.worker.min.mjs", pdfjsAssets).href;

const $ = (id) => document.getElementById(id);
const params = new URLSearchParams(location.search);
if (params.has("track")) sessionStorage.setItem("exreader-session", params.get("track"));
const mode = () => $("engine").value;
const name = () => (mode() === "wasm" ? "WebAssembly" : "Native DLL");
const samples = { atlas: "atlas.pdf", book: "shs.pdf", stream: "stream.pdf" };
const headers = { "X-Showcase": "1", "X-Session": sessionStorage.getItem("exreader-session") || "" };
let staticHosting = true;
let upload,
  bytes,
  result,
  previewJS,
  previewWasm,
  active = false,
  pageIndex = 0;
const ms = new Intl.NumberFormat("en", { maximumFractionDigits: 2 });
const status = (s) => {
  $("status").textContent = s;
};
const theme = localStorage.getItem("exreader-theme");
if (theme) document.documentElement.dataset.theme = theme;
$("theme").onclick = () => {
  const dark = getComputedStyle(document.documentElement).colorScheme === "dark";
  document.documentElement.dataset.theme = dark ? "light" : "dark";
  localStorage.setItem("exreader-theme", dark ? "light" : "dark");
};

async function post(url, data) {
  const response = await fetch(url, { method: "POST", headers, body: data });
  if (response.headers.get("content-type")?.includes("application/json")) {
    const value = await response.json();
    if (value.error) throw new Error(value.error);
    return value;
  }
  if (!response.ok) throw new Error("HTTP " + response.status);
  return response.arrayBuffer();
}

async function measuredBrowser(run) {
  if (staticHosting) {
    const heap = () => performance.memory?.usedJSHeapSize;
    let peak = heap();
    if (!Number.isFinite(peak)) return run();
    const timer = setInterval(() => {
      peak = Math.max(peak, heap());
    }, 25);
    try {
      const value = await run();
      return Object.assign(value, {
        heap_bytes: Math.max(peak, heap()),
        memory_scope: "Page JavaScript heap, sampled every 25 ms when available",
      });
    } finally {
      clearInterval(timer);
    }
  }
  const sample = await post("./api/memory/start");
  let value, memory;
  try {
    value = await run();
  } finally {
    memory = await post("./api/memory/stop?id=" + encodeURIComponent(sample.id || ""));
  }
  return Object.assign(value, memory);
}

async function openJS() {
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
      doc,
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

async function raceJS() {
  const handle = await openJS(),
    canvas = document.createElement("canvas");
  try {
    const page_ms = [],
      dimensions = [];
    for (let i = 0; i < handle.doc.numPages; i++) {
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
      version: pdfjs.version,
      real_worker: true,
    };
  } finally {
    canvas.width = canvas.height = 0;
    await handle.close();
  }
}

function wasmWorker() {
  const worker = new Worker(new URL("./wasm-worker.mjs", import.meta.url), { type: "module" });
  function call(op, args = {}) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        worker.terminate();
        reject(new Error("WASM worker timed out"));
      }, 120000);
      worker.onerror = (e) => {
        clearTimeout(timer);
        reject(new Error(e.message));
      };
      worker.onmessage = ({ data }) => {
        clearTimeout(timer);
        if (data.error) reject(new Error(data.error));
        else resolve(data);
      };
      worker.postMessage({ op, ...args });
    });
  }
  return { call, close: () => worker.terminate() };
}

async function raceWasm() {
  const worker = wasmWorker();
  try {
    await worker.call("init");
    return await worker.call("race", { bytes });
  } finally {
    worker.close();
  }
}

async function clearPreview() {
  previewWasm?.close();
  previewWasm = undefined;
  const old = previewJS;
  previewJS = undefined;
  if (old) await old.close();
}

function controls() {
  const pages = Math.max(result?.exreader?.pages || 0, result?.pdfjs?.pages || 0);
  for (const id of ["sample", "engine", "upload", "race"]) $(id).disabled = active;
  $("prev").disabled = active || pageIndex === 0;
  $("next").disabled = active || pageIndex + 1 >= pages;
  $("page-label").textContent = pages ? "Page " + (pageIndex + 1) + " / " + pages : "Page —";
  $("extract").hidden = !(mode() === "wasm" && previewWasm && $("ex").dataset.ready);
  $("extract").disabled = active;
}

function clearImages() {
  for (const id of ["ex", "js", "diff"]) delete $(id).dataset.ready;
  for (const label of document.querySelectorAll(".empty")) label.textContent = "Run the race to see this page";
  $("overlay").disabled = true;
  $("diff").hidden = true;
  $("diff-info").textContent = "";
  $("extracted").hidden = true;
}

function reset() {
  result = window.showcaseResult = null;
  bytes = undefined;
  pageIndex = 0;
  clearImages();
  clearPreview().catch((e) => status(e.message));
  controls();
  metrics();
  $("engine-label").textContent = name();
  status(staticHosting ? "Ready to render · PDFs stay in this browser." : "Ready to render.");
}

function metrics() {
  const body = $("metrics");
  body.replaceChildren();
  const memoryKey = staticHosting ? "heap_bytes" : "peak_bytes";
  for (const [key, label] of [
    ["open_ms", "Open"],
    ["first_ms", "First-page render"],
    ["deck_ms", "Full-deck render"],
    [memoryKey, staticHosting ? "Sampled JS heap" : "Peak memory"],
  ]) {
    const row = body.insertRow(),
      a = result?.exreader?.[key],
      b = result?.pdfjs?.[key];
    const heading = document.createElement("th");
    heading.scope = "row";
    heading.textContent = label;
    row.append(heading);
    for (const [side, value] of [
      ["exreader", a],
      ["pdfjs", b],
    ]) {
      const cell = row.insertCell();
      if (key === memoryKey) {
        const measurement = result?.[side];
        const unavailable = staticHosting && measurement ? "N/A (static web)" : "—";
        cell.textContent = value == null ? unavailable : ms.format(value / 1000000) + " MB";
        if (measurement?.memory_scope) cell.title = measurement.memory_scope;
      } else {
        cell.textContent = value == null ? "—" : ms.format(value) + " ms";
      }
    }
    row.insertCell().textContent =
      key !== memoryKey && result?.comparable && a > 0 && b > 0 ? ms.format(b / a) + "×" : "—";
  }
  const ratio = result?.speedup;
  $("ratio").textContent = ratio
    ? (ratio >= 1 ? "EXReader" : "pdf.js") +
      " rendered the full deck " +
      ms.format(ratio >= 1 ? ratio : 1 / ratio) +
      "× faster on this run."
    : result
      ? "A ratio needs two completed runs with matching page dimensions."
      : "Start a race to measure both engines.";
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

async function inspect() {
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

async function preview() {
  clearImages();
  const errors = [];
  if (result.exreader?.pages > pageIndex) {
    try {
      let image;
      if (mode() === "wasm") {
        if (!previewWasm) {
          previewWasm = wasmWorker();
          await previewWasm.call("init");
        }
        image = await previewWasm.call("preview", { bytes, index: pageIndex });
      } else {
        const data = await post("./api/native/page?index=" + pageIndex, bytes);
        const view = new DataView(data);
        image = {
          width: view.getUint32(0, true),
          height: view.getUint32(4, true),
          rgba: new Uint8ClampedArray(data, 8),
        };
      }
      paint($("ex"), image);
    } catch (e) {
      errors.push("EXReader preview: " + e.message);
    }
  }
  if (result.pdfjs?.pages > pageIndex) {
    try {
      previewJS ||= await openJS();
      await drawJS(previewJS.doc, pageIndex, $("js"));
      $("js").dataset.ready = "1";
      $("js").parentElement.style.setProperty("--page-ratio", $("js").width + " / " + $("js").height);
    } catch (e) {
      errors.push("pdf.js preview: " + e.message);
    }
  }
  result.preview = await inspect();
  for (const id of ["ex", "js"]) {
    if (!$(id).dataset.ready) $(id).parentElement.querySelector(".empty").textContent = "Page unavailable";
  }
  return errors;
}

async function race() {
  if (active) return;
  active = true;
  pageIndex = 0;
  result = window.showcaseResult = null;
  clearImages();
  controls();
  metrics();
  try {
    await clearPreview();
    const key = $("sample").value;
    if (key === "upload") bytes = new Uint8Array(await upload.arrayBuffer());
    else {
      const response = await fetch("./samples/" + samples[key]);
      if (!response.ok) throw new Error("Sample PDF unavailable");
      bytes = new Uint8Array(await response.arrayBuffer());
    }
    const order = params.get("order") === "pdfjs-first" ? ["pdfjs", "exreader"] : ["exreader", "pdfjs"];
    result = {
      document: key === "upload" ? upload.name : samples[key],
      bytes: bytes.length,
      sha256: await hash(bytes),
      engine: mode(),
      width: 640,
      order,
      errors: [],
    };
    for (const side of order) {
      status("Rendering " + (side === "pdfjs" ? "pdf.js" : "EXReader " + name()) + "…");
      try {
        result[side] =
          side === "pdfjs"
            ? await measuredBrowser(raceJS)
            : mode() === "native"
              ? await post("./api/native/race", bytes)
              : await measuredBrowser(raceWasm);
      } catch (e) {
        result.errors.push((side === "pdfjs" ? "pdf.js" : "EXReader") + ": " + e.message);
      }
      metrics();
      $("ratio").textContent = "Measuring this document…";
    }
    const a = result.exreader,
      b = result.pdfjs;
    result.comparable = !!(
      a &&
      b &&
      a.pages === b.pages &&
      JSON.stringify(a.dimensions) === JSON.stringify(b.dimensions)
    );
    result.speedup = result.comparable && a.deck_ms > 0 ? b.deck_ms / a.deck_ms : null;
    result.errors.push(...(await preview()));
    metrics();
    status(result.errors.join(" · ") || "Complete · " + result.document);
    window.showcaseResult = result;
  } catch (e) {
    status(e.message);
  } finally {
    active = false;
    controls();
  }
}

async function navigate(delta) {
  if (active) return;
  active = true;
  pageIndex += delta;
  controls();
  try {
    const errors = await preview();
    status([...result.errors, ...errors].join(" · ") || "Complete · " + result.document);
  } catch (e) {
    status(e.message);
  } finally {
    active = false;
    controls();
  }
}

function selectFile(file) {
  if (!file || active) return;
  if (!file.size || file.size > 128 * 1024 * 1024) {
    status("Select a nonempty PDF up to the SDK’s 128 MiB memory-input limit.");
    return;
  }
  upload = file;
  let option = $("sample").querySelector('[value="upload"]');
  if (!option) {
    option = new Option("", "upload");
    $("sample").add(option);
  }
  option.textContent = file.name;
  $("sample").value = "upload";
  reset();
}

try {
  const response = await fetch("./api/status.json", { cache: "no-store" });
  if (response.ok) staticHosting = (await response.json()).native !== true;
} catch {
  // The browser-only lab also works if the status endpoint is absent.
}
if (staticHosting) {
  const native = $("engine").querySelector('[value="native"]');
  native.disabled = true;
  native.textContent = "Native DLL (local server only)";
  $("engine").value = "wasm";
}
$("local-memory-method").hidden = staticHosting;
$("web-memory-method").hidden = !staticHosting;

$("sample").onchange = $("engine").onchange = reset;
$("upload").onchange = (e) => selectFile(e.target.files[0]);
const drop = $("drop");
for (const event of ["dragenter", "dragover", "dragleave", "drop"])
  drop.addEventListener(event, (e) => {
    e.preventDefault();
    drop.classList.toggle("over", event === "dragover" || event === "dragenter");
    if (event === "drop") selectFile(e.dataTransfer.files[0]);
  });
$("prev").onclick = () => navigate(-1);
$("next").onclick = () => navigate(1);
$("race").onclick = race;
$("overlay").onchange = () => {
  $("diff").hidden = !$("overlay").checked;
};
$("extract").onclick = async () => {
  if (active || !previewWasm) return;
  active = true;
  controls();
  try {
    const data = await previewWasm.call("text", { index: pageIndex });
    $("extracted").textContent = data.text || "This page has no text layer.";
    $("extracted").hidden = false;
  } catch (e) {
    status(e.message);
  } finally {
    active = false;
    controls();
  }
};
reset();
document.body.dataset.ready = "true";
