// SPDX-License-Identifier: MIT
// The benchmark host serves this module and both readers from one loopback origin.
import {createPDFEngine, createPDFWorkerEngine} from "/wasm/pdf.mjs";
import * as pdfjs from "/pdfjs/build/pdf.min.mjs";

const clock = () => performance.now();
const us = ms => Math.round(ms * 1000);
const bytes = new TextEncoder();
const hash = async value => {
  const digest = await crypto.subtle.digest("SHA-256", typeof value === "string" ? bytes.encode(value) : value);
  return Array.from(new Uint8Array(digest), n => n.toString(16).padStart(2,"0")).join("");
};
async function read(path) {
  const response = await fetch(path);
  if (!response.ok) throw new Error("Missing benchmark input");
  return new Uint8Array(await response.arrayBuffer());
}
const base = location.origin + "/pdfjs/";
const names = ["direct", "worker", "pdfjs"];
let engines;

function reader(exr) {
  return {
    open: data => exr.open(data),
    render: (i, width, tile) => tile ? exr.renderTile(i, tile) : exr.render(i, width),
    text: i => exr.text(i),
    close: () => exr.close(),
    destroy: () => exr.destroy(),
  };
}

async function reference() {
  pdfjs.GlobalWorkerOptions.workerSrc = base + "build/pdf.worker.min.mjs";
  const worker = new pdfjs.PDFWorker();
  await worker.promise;
  if (!(worker.port instanceof Worker)) throw new Error("PDF.js did not start its real worker");
  let task, doc;
  return {
    async open(data) {
      // PDF.js transfers its argument. Include the copy needed to preserve caller ownership.
      task = pdfjs.getDocument({
        data:data.slice(), worker, useSystemFonts:false, isEvalSupported:false,
        standardFontDataUrl:base+"standard_fonts/", cMapUrl:base+"cmaps/", cMapPacked:true,
        wasmUrl:base+"wasm/", iccUrl:base+"iccs/", useWorkerFetch:true, verbosity:1,
      });
      doc = await task.promise;
      return doc.numPages;
    },
    async render(index, requested, tile) {
      const page = await doc.getPage(index + 1);
      const scale = tile?.scale ?? requested/page.getViewport({scale:1}).width;
      const viewport = page.getViewport({scale});
      const width = tile?.w ?? Math.ceil(viewport.width);
      const height = tile?.h ?? Math.ceil(viewport.height);
      if (width < 1 || height < 1 || width > 4097 || height > 16384) throw new RangeError("Viewport");
      const canvas = document.createElement("canvas");
      canvas.width = width;
      canvas.height = height;
      const canvasContext = canvas.getContext("2d");
      const transform = tile ? [1,0,0,1,-tile.x,-tile.y] : null;
      try {
        await page.render({canvas, canvasContext, viewport, transform, background:"white",
                           annotationMode:pdfjs.AnnotationMode.ENABLE}).promise;
        const rgba = canvasContext.getImageData(0,0,width,height).data;
        return {width, height, rgba};
      } finally {
        canvas.width = canvas.height = 0;
      }
    },
    async text(index) {
      const page = await doc.getPage(index + 1);
      return (await page.getTextContent()).items.map(i => (i.str ?? "") + (i.hasEOL ? "\n" : "")).join("");
    },
    async close() {
      try { await task?.destroy(); } finally { task = doc = null; }
    },
    destroy: () => worker.destroy(),
  };
}

export async function init() {
  if (pdfjs.version !== "6.5.438" || typeof Math.sumPrecise !== "function") {
    throw new Error("Unexpected PDF.js or browser version");
  }
  const [fallback, wasmBinary] = await Promise.all([
    read("/pdfjs/standard_fonts/LiberationSans-Regular.ttf"), read("/wasm/exreader.wasm"),
  ]);
  const options = {fallback, wasmBinary};
  engines = {
    direct:reader(await createPDFEngine(options)),
    worker:reader(await createPDFWorkerEngine(options)),
    pdfjs:await reference(),
  };
  const begin = clock();
  let last = begin, tick = Infinity;
  while (last < begin + 15) {
    const now = clock();
    if (now > last) tick = Math.min(tick, now-last);
    last = now;
  }
  return {pdfjs:pdfjs.version, webWorker:true, isolated:crossOriginIsolated, tickUs:us(tick),
          font:await hash(fallback), wasm:await hash(wasmBinary)};
}

// Reproduce metrics.py's Python JSON formatting so the browser hashes can
// also be checked against the independently collected native / Node rasters.
function normalize(value) {
  return value.normalize("NFC").replace(/[\p{White_Space}\u001c-\u001f]+/gu," ").replace(/^ | $/gu,"");
}
async function trial(adapter, data, {width, pages, tile}, capture) {
  const result = {pages:0, targets:0, textPages:0};
  const surfaces = [], text = [];
  let t = clock(), render = 0, extraction = 0;
  const fail = (stage, slot, err) => {
    // Retain location and error type without including any document content.
    (result.errors ??= []).push([stage, slot, String(err?.name || "Error").slice(0,50)]);
  };
  try {
    try {
      result.pages = await adapter.open(data);
      result.open = us(clock()-t);
    } catch (e) { fail("open", -1, e); return result; }
    if (result.pages !== pages) { fail("pages", -1); return result; }
    for (let slot=0; slot<pages+Number(!!tile); slot++) {
      let image;
      try {
        t = clock();
        image = await adapter.render(slot === pages ? 0 : slot, width, slot === pages ? tile : null);
        render += clock()-t;
      } catch (e) { fail("render",slot,e); continue; }
      const {width:w, height:h, rgba} = image;
      if (!w || !h || rgba.byteLength !== w*h*4 || (slot===pages && (tile.w!==w || tile.h!==h))) {
        throw new Error("Invalid browser raster");
      }
      if (capture) {
        let blank = true, opaque = true;
        for (let j=0; j<rgba.length; j+=4) {
          if (rgba[j+3] !== 255) opaque = false;
          if ((rgba[j] & rgba[j+1] & rgba[j+2]) !== 255) blank = false;
        }
        if (!opaque) { fail("alpha",slot); continue; }
        if (blank) (result.white ??= []).push(slot+1);
      }
      const digest = await hash(rgba);
      surfaces.push('{"hash": "'+digest+'", "height": '+h+', "slot": '+slot+', "width": '+w+'}');
      result.targets++;
    }
    for (let i=0; i<pages; i++) {
      let content;
      try {
        t = clock();
        content = await adapter.text(i);
        extraction += clock()-t;
      } catch (e) { fail("text",i,e); continue; }
      text.push(JSON.stringify(normalize(content)));
      result.textPages++;
    }
    // Per-page values stay in this browser tab. Persist only the document
    // digest and the indices of any pages that changed on a timed pass.
    result.surfaces = surfaces;
    result.strings = text;
    if (result.targets) result.rgba = await hash("["+surfaces.join(", ")+"]");
    if (result.textPages === pages) result.text = await hash("["+text.join(", ")+"]");
    if (!result.errors) result.times = [result.open,us(render),us(extraction)];
    return result;
  } finally {
    await adapter.close();
    delete result.open;
  }
}

export async function measure({id, sha256, pages, tile, width, rounds, offset}) {
  const data = await read("/case/"+sha256);
  if (await hash(data) !== sha256) throw new Error("PDF bytes changed in transit");
  const row = {id, sha256, pages, tile, width, offset}, baseline = {};
  function changes(ref, key, r, current, first) {
    const slots = [];
    for (let i=0; i<current.length; i++) if (current[i] !== first[i]) slots.push(i+1);
    if (!slots.length) throw new Error("Inconsistent aggregate digest");
    (ref[key] ??= []).push({round:r, slots});
  }
  // One warm-up, then rotate the starting engine on every measured pass.
  for (let r=0; r<=rounds; r++) {
    for (let j=0; j<names.length; j++) {
      const name = names[(offset+r+j)%names.length];
      if (row[name]?.errors) continue;
      const item = await trial(engines[name], data, row, !r);
      const {times, surfaces, strings, ...rest} = item;
      if (!r) {
        if (!item.errors) baseline[name] = {surfaces,strings};
        row[name] = {...rest, timings:[]};
      } else if (item.errors) {
        row[name].errors = item.errors;
        row[name].failedRound = r;
      } else {
        const ref = row[name];
        if (ref.rgba !== item.rgba) changes(ref,"rasterChanges",r,surfaces,baseline[name].surfaces);
        if (ref.text !== item.text) changes(ref,"textChanges",r,strings,baseline[name].strings);
        ref.timings.push(times);
      }
    }
  }
  return row;
}

export async function shutdown() {
  if (engines) await Promise.all(Object.values(engines).map(e => e.destroy()));
}
