#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Headless, local-only playback of the standard or frozen public PDF manifests.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {once} from "node:events";
import {appendFile, mkdir, readFile, writeFile} from "node:fs/promises";
import {createServer} from "node:http";
import {createRequire} from "node:module";
import {cpus, platform, arch, release} from "node:os";
import {dirname, extname, resolve, sep} from "node:path";
import {parseArgs} from "node:util";

const {values:args} = parseArgs({options:{
  browser:{type:"string"}, suite:{type:"string",default:"standard"},
  work:{type:"string",default:"build/wild"}, out:{type:"string"},
  rounds:{type:"string",default:"3"}, only:{type:"string",multiple:true,default:[]},
  resume:{type:"boolean",default:false},
}});
assert(["chrome","firefox"].includes(args.browser), "Pass --browser chrome or --browser firefox");
assert(["standard","public"].includes(args.suite), "Use --suite standard or public");
assert(args.out, "Pass --out with a JSON output path");
const rounds = Number(args.rounds);
assert(Number.isInteger(rounds) && rounds>=1 && rounds<=15);
const hash = value => createHash("sha256").update(value).digest("hex");
const digest = async path => hash(await readFile(path));
const require = createRequire(resolve("build/package.json"));
const {chromium, firefox} = require("playwright-core");
const work = resolve(args.work);
const pdfjs = resolve(work, "node/build/pdfjs");
const corpus = resolve(work,"corpus");
const out = resolve(args.out);
const checkpoint = out+".jsonl";
const here = "tools/hell_corpus";
const publicStudy = args.suite === "public";
const manifests = publicStudy ? [here+"/wild/manifest.json",here+"/wild/holdout/manifest.json"]
                              : [resolve(corpus,"manifest.json")];
const inputs = await Promise.all(manifests.map(file=>readFile(file)));
const docs = inputs.flatMap((buf, index)=>{
  const m = JSON.parse(buf);
  return m.documents.map(r=>{
    assert(/^[a-f0-9]{64}$/.test(r.sha256));
    const file = resolve(corpus,publicStudy ? r.sha256+".pdf" : r.path);
    assert(file.startsWith(corpus+sep));
    return {file, meta:{id:r.id, category:r.category, cohort:publicStudy ? index+1 : 0,
      sha256:r.sha256, pages:r.pages, tile:r.tile ?? null, width:r.width ?? m.width}};
  });
});
assert.equal(docs.length, publicStudy ? 1000 : 472);
for (const key of args.only) assert(docs.some(({meta:m})=>m.id===key || m.category===key), "Unknown case "+key);
const chosen = docs.filter(({meta:m})=>!args.only.length || args.only.includes(m.id) || args.only.includes(m.category));
const scripts = [here+"/run_browsers.mjs",here+"/browser_page.mjs","wasm/exreader.js","wasm/pdf.mjs",
  "wasm/worker-client.mjs","wasm/worker-pool.mjs","wasm/range.mjs","wasm/layers.mjs","wasm/pdf-worker.mjs"];
const [version, zip, wasm, font, driver, modules] = await Promise.all([
  readFile(resolve(pdfjs,"package.json"),"utf8"), digest("showcase/pdfjs.zip"), digest("wasm/exreader.wasm"),
  digest(resolve(pdfjs,"standard_fonts/LiberationSans-Regular.ttf")),
  Promise.all(scripts.map(digest)), Promise.all(["pdf.min.mjs","pdf.worker.min.mjs"].map(f=>digest(resolve(pdfjs,"build",f)))),
]);
assert.equal(JSON.parse(version).version,"6.5.438");
assert.equal(zip,"459e1217df43ab22096ec9dcf85c4bd580fc958b40b4ed4e1a4ff5d561e8fec8");
const types = {".js":"text/javascript",".mjs":"text/javascript",".wasm":"application/wasm",
  ".ttf":"font/ttf",".otf":"font/otf",".pdf":"application/pdf"};
const headers = {
  "Cross-Origin-Opener-Policy":"same-origin", "Cross-Origin-Embedder-Policy":"require-corp",
  "Cross-Origin-Resource-Policy":"same-origin",
  "Content-Security-Policy":"default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self' blob:; "+
    "img-src 'self' blob: data:; font-src 'self' blob: data:; object-src 'none'; connect-src 'self' blob: data:",
};
let active, origin;
const server = createServer(async (req,res)=>{
  try {
    if (req.method!=="GET" || "http://"+req.headers.host!==origin) throw Error();
    const path = new URL(req.url,origin).pathname;
    if (path==="/") {
      res.writeHead(200,{...headers,"Content-Type":"text/html"});
      res.end('<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><body>');
      return;
    }
    if (active && path==="/case/"+active.id) {
      res.writeHead(200,{...headers,"Content-Type":"application/pdf","Cache-Control":"no-store"});
      res.end(active.bytes);
      return;
    }
    if (path.includes("..")) throw Error();
    let file;
    if (path==="/bench.mjs") file = here+"/browser_page.mjs";
    else if (/^\/wasm\/[a-z0-9-]+\.(?:js|mjs|wasm)$/.test(path)) file = path.slice(1);
    else if (/^\/pdfjs\/(?:build|cmaps|iccs|standard_fonts|wasm)\/[a-zA-Z0-9._-]+$/.test(path))
      file = resolve(pdfjs, path.slice(7));
    else throw Error();
    const data = await readFile(file);
    res.writeHead(200,{...headers,"Content-Type":types[extname(file)] ?? "application/octet-stream"});
    res.end(data);
  } catch { res.writeHead(404).end(); }
});

function limit(promise, ms, message) {
  let timer;
  return Promise.race([promise,new Promise((_,reject)=>{
    timer = setTimeout(()=>reject(new Error(message)),ms);
  })]).finally(()=>clearTimeout(timer));
}
const now = ()=>new Date().toISOString();
function cpu() {
  return cpus().reduce(([total,idle], {times})=>[
    total+times.user+times.nice+times.sys+times.idle+times.irq, idle+times.idle,
  ],[0,0]);
}
let browser, page, errors = [];
const chrome = args.browser==="chrome";
async function startPage() {
  const p = await browser.newPage({serviceWorkers:"block"});
  p.on("pageerror",err=>errors.push(err.message));
  p.on("response",res=>{ if (res.status()>=400) errors.push(res.status()+" "+res.url()); });
  p.on("request",req=>{
    if (/^https?:/u.test(req.url()) && new URL(req.url()).origin!==origin) errors.push("External request");
  });
  await p.goto(origin+"/");
  const init = await limit(p.evaluate(async()=>{
    globalThis.benchmark = await import("/bench.mjs");
    return benchmark.init();
  }),60000,"Reader initialization timeout");
  assert.equal(init.font,font);
  assert.equal(init.wasm,wasm);
  assert(init.webWorker && init.isolated && init.tickUs>0);
  return {p,init};
}
async function closePage() {
  if (!page) return;
  await limit(page.evaluate(()=>benchmark.shutdown()),30000,"Teardown timeout");
  await page.close();
  page=null;
  assert.deepEqual(errors,[]);
}
try {
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  origin = "http://127.0.0.1:"+server.address().port;
  browser = await (chrome ? chromium : firefox).launch({headless:true,timeout:60000,
    ...(chrome ? {executablePath:process.env.CHROME || (process.platform==="win32"
      ? "C:/Program Files/Google/Chrome/Application/chrome.exe" : "google-chrome"),
      chromiumSandbox:true,args:["--disable-background-networking"]} : {})});
  const run = {
    schema:1, suite:args.suite, selection:args.only, rounds, documents:chosen.length,
    browser:args.browser, version:browser.version(), playwright:require("playwright-core/package.json").version,
    host:[platform(),release(),arch(),cpus()[0].model], node:process.version, manifest:inputs.map(hash),
    driver:hash(driver.join("")), wasm, pdfjs:"6.5.438", zip, modules, font,
    order:["direct","worker","pdfjs"], units:"microseconds", columns:["open","render","text"],
    refresh:40, headless:true,
  };
  await mkdir(dirname(out),{recursive:true});
  let header = {start:now(),run};
  const rows = [];
  if (args.resume) {
    const [prior, ...lines] = (await readFile(checkpoint,"utf8")).trimEnd().split("\n").map(s=>JSON.parse(s));
    assert.deepEqual(prior.run,run,"Runtime, inputs or measurement settings have changed");
    assert(lines.length<=chosen.length);
    for (const [i,r] of lines.entries()) {
      assert.equal(r.id,chosen[i].meta.id);
      assert.equal(r.sha256,chosen[i].meta.sha256);
    }
    header=prior;
    rows.push(...lines);
  } else {
    await writeFile(checkpoint,JSON.stringify(header)+"\n",{flag:"wx"});
  }
  console.log(run.browser,run.version,run.suite,rows.length+"/"+chosen.length,"complete");
  for (let i=rows.length; i<chosen.length; i++) {
    const {file,meta} = chosen[i];
    let startup;
    if (!page || i%run.refresh===0) {
      await closePage();
      const {p,init} = await startPage();
      page=p;
      startup=init;
    }
    const bytes = await readFile(file);
    assert.equal(hash(bytes),meta.sha256,"Stale input "+meta.id);
    active={id:meta.sha256,bytes};
    const [start,idle] = cpu();
    const result = await limit(page.evaluate(job=>benchmark.measure(job),{...meta,offset:i%3,rounds}),
      180000+meta.pages*8000,"Timeout "+meta.id);
    active=null;
    assert.deepEqual(errors,[]);
    const [finish,idleEnd] = cpu();
    const cpuPct = finish===start ? null : Math.round(10000*(1-(idleEnd-idle)/(finish-start)))/100;
    const row = {...meta,...result,cpuPct,...(startup ? {startup} : {})};
    await appendFile(checkpoint,JSON.stringify(row)+"\n");
    rows.push(row);
    const issues = run.order.filter(name=>row[name].errors || row[name].rasterChanges || row[name].textChanges);
    console.log((i+1)+"/"+chosen.length,meta.id,issues.length ? issues.join(",") : "ok");
  }
  await closePage();
  const prefix = JSON.stringify({...header,end:now()},null,2).slice(0,-2);
  await writeFile(out,prefix+',\n  "documents": [\n    '+rows.map(x=>JSON.stringify(x)).join(",\n    ")+"\n  ]\n}\n");
  console.log("Saved",rows.length,"results",await digest(out));
} finally {
  await browser?.close();
  server.closeAllConnections();
  server.close();
}
