// SPDX-License-Identifier: MIT
// No document bytes leave the process. The seven dynamic documents also
// go through PDF.js with XFA enabled in a headless, offline browser.
import {createHash} from "node:crypto";
import {readFileSync as read} from "node:fs";
import {createRequire} from "node:module";
import {resolve} from "node:path";
import {pathToFileURL} from "node:url";

const work=resolve(process.argv[2]);
const entry=process.argv[3] ? pathToFileURL(resolve(process.argv[3],"pdf.mjs")) : "../../wasm/pdf.mjs";
const {createPDFEngine}=await import(entry);
const runtime=resolve(process.argv[4] || resolve(work,"node"));
const rows=JSON.parse(read(0));
const sha=b=>createHash("sha256").update(b).digest("hex");
const kinds=["text","numeric","date","check","choice","button","signature","other"];
const decisions=["plain","computed","unsupported","unresolved","invalid"];
const flags=["readOnly","required","hidden","approximate","multiline","fromWidget"];
const engine=await createPDFEngine();
const inputs=new Map(), output=[];
try {
  for(const row of rows) {
    if(!/^[0-9a-f]{64}$/.test(row.sha256)) throw Error("Expected SHA-256");
    const data=read(resolve(work,"corpus",row.sha256+".pdf"));
    if(sha(data)!==row.sha256 || await engine.open(data)!==row.pages) throw Error(row.id);
    const fields=await engine.xfaLayout();
    const canonical=fields.map(f=>[f.name,f.templatePath,f.path,f.value,f.caption,f.onValue,f.offValue,
      f.page,f.maxLength,kinds.indexOf(f.kind),decisions.indexOf(f.calculation),
      flags.reduce((n,k,i)=>n+(+f[k]<<i),0),f.bounds.map(x=>Math.round(1000*x))]);
    const result={id:row.id,sha256:sha(JSON.stringify(canonical))};
    if(row.dynamic) inputs.set("/"+row.sha256+".pdf",{data,result});
    output.push(result);
    await engine.close();
  }
} finally {await engine.destroy();}

const requireModules=createRequire(resolve(process.argv[4] || "build","package.json"));
const {chromium}=requireModules("playwright-core");
const browser=await chromium.launch({headless:true,executablePath:process.env.CHROME || undefined});
try {
  const page=await browser.newPage();
  await page.route("**/*",async route=>{
    const u=new URL(route.request().url());
    if(u.hostname!=="127.0.0.1") return route.abort();
    const key=u.pathname;
    if(key==="/") return route.fulfill({body:"<!doctype html>",contentType:"text/html"});
    if(inputs.has(key)) return route.fulfill({body:inputs.get(key).data,contentType:"application/pdf"});
    if(!/^\/(build|cmaps|wasm|iccs|standard_fonts)\/[\w.-]+$/.test(key)) return route.abort();
    const path=resolve(runtime,"build/pdfjs",key.slice(1));
    const mime=path.endsWith(".mjs")?"text/javascript":path.endsWith(".wasm")?"application/wasm":"application/octet-stream";
    return route.fulfill({body:read(path),contentType:mime});
  });
  await page.goto("http://127.0.0.1/");
  for(const [path,entry] of inputs) {
    entry.result.controls=await page.evaluate(async url=>{
      const pdfjs=await import("/build/pdf.min.mjs");
      if(pdfjs.version!=="6.5.438") throw Error("Unexpected PDF.js version");
      pdfjs.GlobalWorkerOptions.workerSrc="/build/pdf.worker.min.mjs";
      const task=pdfjs.getDocument({data:new Uint8Array(await (await fetch(url)).arrayBuffer()),
        enableXfa:true,standardFontDataUrl:location.origin+"/standard_fonts/",cMapUrl:location.origin+"/cmaps/",
        wasmUrl:location.origin+"/wasm/",iccUrl:location.origin+"/iccs/",isEvalSupported:false,verbosity:0});
      try {
        const doc=await task.promise;
        if(!doc.isPureXfa) throw Error("Expected a dynamic form");
        const counts=[];
        for(let i=1;i<=doc.numPages;i++) {
          const tree=await (await doc.getPage(i)).getXfa();
          if(!tree) throw Error("Missing XFA page");
          let n=0;
          function visit(element) {
            if(["input","textarea","select","button"].includes(element.name)) n++;
            for(const child of element.children || []) visit(child);
          }
          visit(tree);
          counts.push(n);
        }
        return counts;
      } finally {await task.destroy();}
    },path);
  }
  process.stdout.write(JSON.stringify({chrome:browser.version(),pdfjs:"6.5.438",output}));
} finally {await browser.close();}
