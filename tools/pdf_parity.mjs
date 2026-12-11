// SPDX-License-Identifier: MIT
// Invoke through pdf_parity.py. The reference and fonts are from showcase/pdfjs.zip.
import { readFileSync, writeFileSync } from "node:fs";
import { canvas, pdfjs } from "./pdfjs_node.mjs";
import { resolve } from "node:path";
import { performance } from "node:perf_hooks";
import { createHash } from "node:crypto";
import { gzipSync, brotliCompressSync } from "node:zlib";
import { createPDFEngine } from "../wasm/pdf.mjs";

const base = resolve("build/parity");
const font = readFileSync("build/pdfjs/standard_fonts/LiberationSans-Regular.ttf");
const wasm = readFileSync("wasm/exreader.wasm");
const exr = await createPDFEngine({ fallback: font });
const widths = 320;
const records = JSON.parse(readFileSync(base + "/inputs.json"));
const stats = { pdfjs: pdfjs.version, node: process.version, width: widths,
  wasm: { raw: wasm.length, gzip: gzipSync(wasm, {level:9}).length, brotli: brotliCompressSync(wasm).length,
    sha256: createHash("sha256").update(wasm).digest("hex") }, pages: {} };
const hash = data => createHash("sha256").update(data).digest("hex");
const clean = text => text.normalize("NFC").replace(/\s+/gu, " ").trim();

function capture(name, engine, image, text, ms) {
  const {width, height, rgba} = image;
  writeFileSync(base + "/" + name + "." + engine, rgba);
  return {width, height, text: hash(clean(text)), chars: [...clean(text)].length, ms};
}

for (const [name, path] of Object.entries(records)) {
  const buf = readFileSync(path);
  const item = stats.pages[name] = {sha256: hash(buf)};
  let task;
  try {
    task = pdfjs.getDocument({data: new Uint8Array(buf), useSystemFonts:false, isEvalSupported:false,
      standardFontDataUrl:resolve("build/pdfjs/standard_fonts") + "/",
      cMapUrl:resolve("build/pdfjs/cmaps") + "/", cMapPacked:true,
      wasmUrl:resolve("build/pdfjs/wasm") + "/", verbosity:0 });
    const doc = await task.promise, page = await doc.getPage(1);
    const viewport = page.getViewport({scale:widths / page.getViewport({scale:1}).width});
    const width = Math.ceil(viewport.width), height = Math.ceil(viewport.height);
    const target = canvas.createCanvas(width,height), ctx=target.getContext("2d");
    const start=performance.now();
    await page.render({canvas:target,canvasContext:ctx,viewport,background:"white"}).promise;
    const rgba=ctx.getImageData(0,0,width,height).data, elapsed=performance.now()-start;
    const content=await page.getTextContent();
    const text=content.items.map(x => x.str + (x.hasEOL?"\n":"")).join("");
    item.pdfjs=capture(name,"pdfjs",{width,height,rgba},text,elapsed);
  } catch(e) { item.pdfjs={error:String(e)}; }
  finally { if(task) await task.destroy(); }
  try {
    exr.open(buf);
    const start=performance.now(), image=exr.render(0,widths), elapsed=performance.now()-start;
    item.wasm=capture(name,"wasm",image,exr.text(0),elapsed);
  } catch(e) { item.wasm={error:String(e)}; }
  finally { exr.close(); }
}
exr.destroy();
writeFileSync(base+"/reference.json",JSON.stringify(stats,null,2)+"\n");
console.log(pdfjs.version, stats.wasm, Object.entries(stats.pages).filter(([,p])=>p.pdfjs.error).map(([n,p])=>[n,p.pdfjs.error]).slice(0,3));
