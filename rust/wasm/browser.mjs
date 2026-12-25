// SPDX-License-Identifier: MIT
// Headless integration test. Uses only in-tree fixtures, a temporary profile
// and a loopback origin. No automation driver or remote debugging port.
import {createServer} from "node:http";
import {spawn} from "node:child_process";
import {once} from "node:events";
import {readFile, mkdtemp, mkdir} from "node:fs/promises";
import {fileURLToPath, pathToFileURL} from "node:url";
import {join} from "node:path";
import {invoiceXfa} from "../../tests/pdf_feature_fixtures.mjs";

const source = process.argv[2] ? pathToFileURL(process.argv[2]) : new URL("./pdf.mjs",import.meta.url);
const target = fileURLToPath(new URL("../target/",import.meta.url));
await mkdir(target,{recursive:true});
const profile = await mkdtemp(join(target,"wasm-browser-"));
const chrome = process.env.CHROME ?? (process.platform === "win32"
  ? join(process.env.ProgramFiles, "Google/Chrome/Application/chrome.exe")
  : "google-chrome");
const files = new Map();
for (const file of ["pdf.mjs","pdf-worker.mjs","worker-client.mjs","worker-pool.mjs",
  "layers.mjs","range.mjs","pkg/exreader.js","pkg/exreader_bg.wasm"]) {
  files.set("/"+file, await readFile(new URL(file,source)));
}
for (const name of ["text", "links"]) {
  files.set("/"+name+".pdf", await readFile(new URL("../../tests/fixtures/pdf-reader-"+name+".pdf", import.meta.url)));
}
files.set("/atlas.pdf", await readFile(new URL("../../showcase/samples/atlas.pdf", import.meta.url)));
files.set("/invoice.pdf", invoiceXfa());
const html = '<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">'
  + '<body><img hidden src="/hold"><script type=module>try { await (' + check.toString()
  + ')(); document.body.textContent="SDK_PASS"; } catch(e) { document.body.textContent=String(e.stack||e); }'
  + ' finally { await fetch("/done",{method:"POST"}); }</script>';
let hold, done=false;
const server=createServer((req,res)=>{
  const path=req.url;
  if (path==="/") return res.writeHead(200,{"Content-Type":"text/html;charset=utf-8"}).end(html);
  // A load-blocking resource keeps --dump-dom waiting for the module and
  // its Workers. Release it as soon as the test has posted its result.
  if (path==="/hold") {
    if (done) return res.writeHead(204).end();
    hold=res;
    return;
  }
  if (path==="/done" && req.method==="POST") {
    done=true;
    hold?.writeHead(204).end();
    return res.writeHead(204).end();
  }
  const bytes=files.get(path);
  if (!bytes) return res.writeHead(404).end();
  res.setHeader("Content-Type",path.endsWith(".wasm") ? "application/wasm" :
    path.endsWith(".pdf") ? "application/pdf" : "text/javascript");
  const range=/^bytes=(\d+)-(\d+)$/.exec(req.headers.range ?? "");
  if (!range) return res.end(bytes);
  const start=Number(range[1]), end=Math.min(bytes.length-1,Number(range[2]));
  if (start>end) return res.writeHead(416).end();
  res.writeHead(206,{"Content-Range":"bytes "+start+"-"+end+"/"+bytes.length});
  res.end(bytes.subarray(start,end+1));
});
try {
  server.listen(0,"127.0.0.1");
  await once(server,"listening");
  const url="http://127.0.0.1:"+server.address().port+"/";
  const child=spawn(chrome,["--headless","--no-first-run","--disable-sync","--no-default-browser-check",
    "--disable-background-networking","--disable-component-update","--disable-extensions",
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1","--user-data-dir="+profile,"--dump-dom",url],
    {windowsHide:true,stdio:["ignore","pipe","pipe"],timeout:90000,env:{...process.env,TMP:profile,TEMP:profile}});
  let dom="", messages="";
  child.stdout.on("data",b=>{dom+=b;});
  child.stderr.on("data",b=>{messages=(messages+b).slice(-1000);});
  const [code]=await once(child,"close");
  if (code!==0 || !done || !dom.includes("<body>SDK_PASS</body>"))
    throw new Error(dom.slice(-1300) || messages || "Headless browser timed out");
  console.log("Chromium PDF, text selection, navigation, XFA edits, HTTP ranges, Worker and pool passed");
} finally {
  server.closeAllConnections();
  server.close();
}

async function check() {
  const api=await import("/pdf.mjs");
  function assert(ok,reason) { if (!ok) throw new Error(reason); }
  const load=async file=>new Uint8Array(await (await fetch(file)).arrayBuffer());
  const pdf=await api.createPDFEngine();
  const root=document.createElement("div");
  document.body.append(root);
  const input=await load("/text.pdf");
  pdf.open(input);
  const reference=pdf.render(0,320);
  function selection(layer,info) {
    api.renderTextLayer(root,layer,info,{scale:2});
    const range=document.createRange();
    range.selectNodeContents(root);
    getSelection().removeAllRanges();
    getSelection().addRange(range);
    assert(range.toString()===layer.text,"Range content differs from PDF text");
    assert(getSelection().toString()===layer.text,"Selection differs: "+JSON.stringify(getSelection().toString()));
    assert(root.children.length===layer.spans.length,"Unexpected separator boxes");
  }
  selection(pdf.textLayer(0),pdf.pageInfo(0));
  pdf.open(await load("/atlas.pdf"));
  const layer=pdf.textLayer(0);
  assert(layer.text.includes("\n"),"Missing line separators");
  selection(layer,pdf.pageInfo(0));
  const spans=["\u00e9","\u{1f310}","B"].map((text,i)=>({...layer.spans[i],text,start:[0,3,8][i],end:[2,7,9][i]}));
  selection({text:"\u00e9 \u{1f310}\nB",spans,words:[]},pdf.pageInfo(0));
  pdf.open(await load("/links.pdf"));
  let dest=-1;
  api.renderAnnotationLayer(root,pdf.annotations(0),pdf.pageInfo(0),{onNavigate:page=>{dest=page;}});
  assert(root.querySelectorAll("a").length===3 && !root.querySelector('a[href^="javascript:"]'),"Unsafe links");
  root.querySelector('a[href="#page=1"]').click();
  assert(dest===0,"Internal destination");
  pdf.open(await load("/invoice.pdf"));
  const changes={};
  api.renderXfaLayer(root,pdf.xfaLayout(),pdf.pageInfo(0),{scale:2,onChange:(path,value)=>{changes[path]=value;}});
  assert(root.childElementCount===9 && root.children[4].style.left==="72px" && root.children[6].readOnly,"XFA overlay");
  root.children[3].value="4";
  root.children[3].dispatchEvent(new Event("change"));
  root.children[8].click();
  assert(pdf.previewXfaFields(changes)[6].value==="21" && pdf.xfaLayout()[6].value==="16.5","XFA preview");
  const revision=pdf.setCalculatedXfaFields(changes);
  pdf.open(revision);
  assert(pdf.xfaFields()[8].value==="Y","XFA checkbox round trip");
  pdf.destroy();
  for (const create of [api.createPDFWorkerEngine,api.createPDFWorkerPool]) {
    const worker=await create({workers:2});
    try {
      assert(await worker.openUrl("/text.pdf",{chunkSize:97})===1,"Worker page count");
      const stats=worker.streamStats();
      assert(stats.rangeSupported && stats.chunksFetched>=2,"Missing HTTP ranges");
      const [bitmap,snapshot]=await Promise.all([worker.render(0,320),worker.textLayer(0)]);
      assert(snapshot.text==="Hello EXReader","Worker text");
      assert(bitmap.rgba.length===reference.rgba.length && bitmap.rgba.every((v,i)=>v===reference.rgba[i]),"Worker pixels");
    } finally { await worker.destroy(); }
  }
}
