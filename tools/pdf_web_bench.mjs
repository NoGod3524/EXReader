// SPDX-License-Identifier: MIT
// Each process times one engine and first page, with identical canvas output ownership.
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { performance } from "node:perf_hooks";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const [engine,name]=process.argv.slice(2);
const samples=["atlas","shs","stream"];
if (!engine) {
  const results={node:process.version, width:640, repeats:5, pages:{}};
  for (const key of samples) {
    const rows=results.pages[key]={wasm:[],pdfjs:[]};
    for (let i=0;i<results.repeats;i++) {
      const order=i%2 ? ["pdfjs","wasm"] : ["wasm","pdfjs"];
      for (const kind of order) {
        const child=spawnSync(process.execPath,[fileURLToPath(import.meta.url),kind,key],{encoding:"utf8",timeout:120000});
        if (child.status!==0) throw new Error(child.error?.message || child.stderr || child.stdout);
        const data=JSON.parse(child.stdout.trim().split("\n").at(-1));
        rows[kind].push(data);
      }
      const left=rows.wasm[i],right=rows.pdfjs[i];
      if (left.width!==right.width || left.height!==right.height) throw new Error("Different viewport for "+key);
    }
    console.log("Measured",key);
  }
  writeFileSync("build/parity/web-bench.json",JSON.stringify(results,null,2)+"\n");
} else {
  if (!samples.includes(name)) throw new Error("Unknown sample");
  const data=new Uint8Array(readFileSync("showcase/samples/"+name+".pdf"));
  let open,render,close;
  if (engine==="wasm") {
    const {createPDFEngine}=await import("../wasm/pdf.mjs");
    const reader=await createPDFEngine({fallback:readFileSync("build/pdfjs/standard_fonts/LiberationSans-Regular.ttf")});
    open=()=>reader.open(data);
    render=()=>reader.render(0,640);
    close=()=>reader.destroy();
  } else {
    const {pdfjs,canvas}=await import("./pdfjs_node.mjs");
    let task,doc;
    open=async()=>{
      task=pdfjs.getDocument({data,useSystemFonts:false,verbosity:0,
        standardFontDataUrl:resolve("build/pdfjs/standard_fonts")+"/",
        cMapUrl:resolve("build/pdfjs/cmaps")+"/",cMapPacked:true,
        wasmUrl:resolve("build/pdfjs/wasm")+"/"});
      doc=await task.promise;
      return doc.numPages;
    };
    render=async()=>{
      const page=await doc.getPage(1);
      const viewport=page.getViewport({scale:640/page.getViewport({scale:1}).width});
      const width=Math.ceil(viewport.width),height=Math.ceil(viewport.height);
      const target=canvas.createCanvas(width,height),ctx=target.getContext("2d");
      await page.render({canvas:target,canvasContext:ctx,viewport,background:"white"}).promise;
      return {width,height,rgba:ctx.getImageData(0,0,width,height).data};
    };
    close=()=>task.destroy();
  }
  const start=performance.now();
  const count=await open(),opened=performance.now();
  const {width,height,rgba}=await render(),rendered=performance.now();
  if (rgba.length!==width*height*4) throw new Error("Invalid image");
  const peakKiB=process.resourceUsage().maxRSS;
  console.log(JSON.stringify({count,width,height,openMs:opened-start,renderMs:rendered-opened,peakKiB,
    residentBytes:process.memoryUsage.rss()}));
  await close();
}
