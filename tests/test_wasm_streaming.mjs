// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { once } from "node:events";
import { createPDFEngine, createPDFWorkerEngine, createPDFWorkerPool } from "../wasm/pdf.mjs";

const bytes = path => readFile(new URL(path,import.meta.url));
const wasmBinary = await bytes("../wasm/exreader.wasm");
const fallback = await bytes("./fixtures/fonts/fallback.ttf");
const encrypted = await bytes("./fixtures/pdf-crypto/r4-objects.pdf");
const protectedForm = await bytes("./fixtures/pdf-crypto/r6-inspect.pdf");
const links = await bytes("./fixtures/pdf-reader-links.pdf");
const chunkSize = 4096;
const tile = {x:4,y:5,w:12,h:17,scale:2};
const abort = promise => assert.rejects(promise,{name:"AbortError"});
function within(promise) {
  let timeout;
  const deadline=new Promise((_,reject)=>{
    timeout=setTimeout(()=>reject(new Error("Timed out waiting for streaming operation")),30000);
  });
  return Promise.race([promise,deadline]).finally(()=>clearTimeout(timeout));
}
const fixture = (linearized,complex=false) => {
  // All offsets are ASCII byte offsets. Keep the catalog, each page and
  // the final directory in disjoint ranges, with a multi-MiB skipped stream.
  let pdf="%PDF-1.7\n", first=0;
  const offsets=[];
  const fixed = n => String(n).padStart(10,"0");
  const obj = (i,body) => { offsets[i]=pdf.length; pdf+=i+" 0 obj\n"+body+"\nendobj\n"; };
  const stream = (i,ops) => obj(i,"<< /Length "+ops.length+" >>\nstream\n"+ops+"\nendstream");
  const page = (i,width) => obj(i,"<< /Type /Page /Parent 1 0 R /MediaBox [0 0 "+width+
    " 100] /Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> /Contents "+(i+1)+" 0 R >>");
  const xref = (start,count) => "xref\n"+start+" "+count+"\n"+Array.from({length:count},(_,i)=>
    i+start ? fixed(offsets[i+start] ?? 0)+" 00000 n \n" : "0000000000 65535 f \n").join("");
  const align = n => { pdf=pdf.padEnd(n," "); };
  if (linearized) {
    obj(6,"<< /Linearized 1.0 /L LLLLLLLLLL /H [HHHHHHHHHH 54] /O 8 /E EEEEEEEEEE /N 3 /T TTTTTTTTTT >>");
    first=pdf.length;
    pdf+=xref(6,5)+"trailer\n<< /Size 11 /Root 7 0 R /Prev PPPPPPPPPP >>\nstartxref\n0\n%%EOF\n";
  } else obj(6,"<< /Note (not /Linearized 1) >>");
  obj(7,"<< /Type /Catalog /Pages 1 0 R >>");
  stream(10,"hint");
  page(8,160);
  stream(9,complex ? "0 0 1 rg 0 0 160 100 re f\n".repeat(180) : "1 0 0 rg 0 0 50 50 re f");
  const end=pdf.length;
  align(32768);
  page(2,140);
  stream(3,"0 0 1 rg 0 0 50 50 re f\nBT /F 12 Tf 1 70 Td (Second) Tj ET\n"+" ".repeat(2*1024*1024));
  align(3*1024*1024);
  page(4,120);
  stream(5,"0 1 0 rg 0 0 50 50 re f\nBT /F 12 Tf 1 70 Td (Third) Tj ET");
  align(3*1024*1024+131072);
  obj(1,"<< /Type /Pages /Count 3 /Kids [8 0 R 2 0 R 4 0 R] >>");
  const main=pdf.length;
  pdf+=xref(0,linearized ? 6 : 11)+"trailer\n<< /Size "+(linearized ? 6 : 11)+
    " /Root 7 0 R >>\nstartxref\n"+(first || main)+"\n%%EOF\n";
  if (linearized) {
    pdf=pdf.slice(0,first)+xref(6,5)+pdf.slice(first+xref(6,5).length);
    pdf=pdf.replace("LLLLLLLLLL",fixed(pdf.length)).replace("HHHHHHHHHH",fixed(offsets[10]))
      .replace("EEEEEEEEEE",fixed(end)).replace("TTTTTTTTTT",fixed(main+9)).replace("PPPPPPPPPP",fixed(main));
  }
  return Buffer.from(pdf);
};
const ordinary=fixture(false), linear=fixture(true);
// Put every resource in a separate chunk. Reads must resume through the
// content visitor, a shading function, an image mask and a pattern cell.
function resourceFixture() {
  const stream=(dict,ops)=>`<< ${dict} /Length ${ops.length} >>\nstream\n${ops}\nendstream`;
  const objects=[
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 160 80] /Contents 4 0 R "+
      "/Resources << /XObject << /X 5 0 R >> >> /Annots [9 0 R] >>",
    stream("","/X Do"),
    stream("/Type /XObject /Subtype /Form /BBox [0 0 160 80] "+
      "/Resources << /Shading << /S 6 0 R >> /Pattern << /T 12 0 R >> /Font << /F 8 0 R >> /XObject << /I 10 0 R >> >>",
      "/S sh q 12 0 0 12 16 32 cm /I Do Q q /Pattern cs /T scn 0 0 48 12 re f Q BT /F 12 Tf 10 30 Td <D6D0> Tj ET"),
    "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 160 0] /Function 7 0 R >>",
    "<< /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >>",
    "<< /Type /Font /Subtype /Type0 /Encoding /GBK-EUC-H /DescendantFonts [<< /Subtype /CIDFontType2 >>] >>",
    "<< /Type /Annot /Subtype /FreeText /Rect [80 8 152 72] /DA (/Helv 18 Tf 0 g) /Contents (AVA) >>",
    stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 11 0 R","RGB"),
    stream("/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8","x"),
    stream("/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 8 8] "+
      "/XStep 8 /YStep 8 /Resources << /XObject << /Cell 13 0 R >> >>","/Cell Do"),
    stream("/Type /XObject /Subtype /Form /BBox [0 0 8 8] /Resources << >>","0 1 0 rg 0 0 5 5 re f"),
  ];
  let pdf="%PDF-1.7\n",xref=`xref\n0 ${objects.length+1}\n0000000000 65535 f \n`;
  for (const [i,object] of objects.entries()) {
    pdf=pdf.padEnd((i+1)*chunkSize," ");
    xref+=String(pdf.length).padStart(10,"0")+" 00000 n \n";
    pdf+=`${i+1} 0 obj\n${object}\nendobj\n`;
  }
  pdf=pdf.padEnd((objects.length+1)*chunkSize," ");
  return Buffer.from(pdf+xref+`trailer << /Root 1 0 R /Size ${objects.length+1} >>\nstartxref\n${pdf.length}\n%%EOF\n`);
}
const resources=resourceFixture();
// Put an xref stream outside the head and tail fetches. Its entries span
// several chunks, so a range read must suspend while parsing the directory.
function xrefStreamFixture() {
  const size=8192, entries=Buffer.alloc(size*7);
  let head="%PDF-1.7\n";
  entries.writeUInt16BE(65535,5);
  const register=id=>{
    entries[id*7]=1;
    entries.writeUInt32BE(head.length,id*7+1);
  };
  register(1);head+="1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n";
  register(2);head+="2 0 obj << /Type /Pages /Count 1 /Kids [3 0 R] >> endobj\n";
  register(3);head+="3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 80 40] >> endobj\n";
  head+=" ".repeat(512*1024);
  const offset=head.length;
  register(4);
  head+="4 0 obj << /Type /XRef /Root 1 0 R /Size "+size+" /W [1 4 2] /Length "+entries.length+" >>\nstream\n";
  const tail="\nendstream\nendobj\n"+" ".repeat(128*1024)+"startxref\n"+offset+"\n%%EOF\n";
  return Buffer.concat([Buffer.from(head),entries,Buffer.from(tail)]);
}
const streamDirectory=xrefStreamFixture();
// A logical PDF larger than the entire WASM heap. Only two 64 KiB
// edge regions are backed by memory. Any other read is a test failure.
const sparseSize=0x7fffffff;
function sparsePart(start,end) {
  let header="%PDF-1.7\n", table="xref\n0 4\n0000000000 65535 f \n";
  const bodies=["/Type /Catalog /Pages 2 0 R","/Type /Pages /Count 1 /Kids [3 0 R]",
    "/Type /Page /Parent 2 0 R /MediaBox [0 0 8 8]"];
  bodies.forEach((body,i)=>{
    table+=String(header.length).padStart(10,"0")+" 00000 n \n";
    header+=(i+1)+" 0 obj << "+body+" >> endobj\n";
  });
  const tail=sparseSize-256;
  table+="trailer << /Size 4 /Root 1 0 R >>\nstartxref\n"+tail+"\n%%EOF\n";
  assert.ok(start===0 || start===sparseSize-65535);
  const data=Buffer.alloc(end-start+1,32);
  data.write(start ? table : header,start ? tail-start : 0);
  return data;
}
let requests=[], stalled, concurrent=0, peak=0, waiting=[];
const server=createServer((req,res)=>{
  const data=req.url==="/xref-stream" ? streamDirectory : req.url==="/ordinary" ? ordinary : req.url==="/encrypted" ? encrypted :
    req.url==="/links" ? links : req.url==="/resources" ? resources :
    req.url==="/protected-form" ? protectedForm : linear;
  const range=/^bytes=(\d+)-(\d+)$/.exec(req.headers.range ?? "");
  if (req.url==="/missing") { res.writeHead(404).end(); return; }
  if (!range || req.url==="/full" || (req.url==="/late-full" && +range[1]!==0)) {
    requests.push({url:req.url,start:0,length:data.length,status:200});
    res.writeHead(200,{"Content-Length":data.length}).end(data);
    return;
  }
  const size=req.url==="/sparse" ? sparseSize : data.length;
  const start=+range[1],end=Math.min(size-1,+range[2]);
  if (end<start) { res.writeHead(416).end(); return; }
  const body=req.url==="/sparse" ? sparsePart(start,end) : data.subarray(start,end+1);
  requests.push({url:req.url,start,length:body.length,status:206,ifRange:req.headers["if-range"]});
  if (req.url==="/short") {
    res.writeHead(206,{"Content-Range":"bytes "+start+"-"+end+"/"+size});
    res.end(body.subarray(1));
    return;
  }
  const send=()=>{
    res.writeHead(206,{"Accept-Ranges":"bytes","Content-Length":body.length,
      "Content-Range":"bytes "+(req.url==="/bad" ? start+1 : start)+"-"+end+"/"+size,
      ETag:req.url==="/changed" && start>0 ? '"replacement"' : '"fixture"'});
    res.end(body);
  };
  if (stalled && (req.url==="/hold" || (req.url==="/late" && start>0))) {
    const notify=stalled; stalled=null; notify();
    return; // The abort must release the connection.
  }
  if (req.url==="/parallel" && start!==0 && peak<2) {
    peak=Math.max(peak,++concurrent);
    waiting.push(send);
    if (peak===2) { for (const resume of waiting.splice(0)) resume(); concurrent=0; }
    return;
  }
  send();
});
server.listen(0,"127.0.0.1");
await once(server,"listening");
const base="http://127.0.0.1:"+server.address().port;
const options={wasmBinary,fallback};
const reference=await createPDFEngine(options);
reference.open(resources);
const nested=reference.render(0,160);
assert.equal(reference.text(0),"中");
reference.open(ordinary);

async function checkEngine(create) {
  const pdf=await create(options);
  try {
    requests=[];
    assert.equal(pdf.streamStats(),null);
    const before=AbortSignal.abort();
    await abort(pdf.openUrl(base+"/ordinary",{signal:before}));
    assert.equal(requests.length,0);
    assert.equal(await pdf.openUrl(base+"/ordinary"),3);
    const open=pdf.streamStats();
    assert.equal(open.linearized,false);
    assert.equal(open.rangeSupported,true);
    assert.equal(open.contentLength,ordinary.length);
    assert.equal(requests[0].length,65536);
    assert.equal(requests[0].start,0);
    assert.deepEqual(await pdf.render(0,160),reference.render(0,160));
    assert.ok(pdf.streamStats().bytesFetched<ordinary.length/10);
    assert.equal(await pdf.text(2),"Third");
    assert.ok(pdf.streamStats().chunksFetched>open.chunksFetched);
    assert.ok(requests.every(r=>r.status===206 && (r.start<65536 || r.start>=3*1024*1024)));
    assert.ok(requests.slice(1).every(r=>r.ifRange==='"fixture"'));
    assert.equal(pdf.streamStats().bytesFetched,requests.reduce((n,r)=>n+r.length,0));
    assert.equal(await pdf.openUrl(base+"/xref-stream",{chunkSize}),1);
    assert.equal((await pdf.pageInfo(0)).width,80);
    assert.equal((await pdf.render(0,160)).height,80);
    assert.ok(requests.some(r=>r.url==="/xref-stream" && r.start>=512*1024 && r.start<568*1024));
    assert.ok(pdf.streamStats().bytesFetched<streamDirectory.length/2);
    const custom=[];
    const fetcher=(url,init)=>{ custom.push(init.headers.Range); return fetch(url,init); };
    assert.equal(await pdf.openUrl(base+"/linear",{chunkSize,fetch:fetcher}),3);
    assert.deepEqual(await pdf.render(0,160),reference.render(0,160));
    assert.deepEqual(custom,["bytes=0-4095"]);
    assert.deepEqual(pdf.streamStats(),{linearized:true,contentLength:linear.length,rangeSupported:true,
      chunksFetched:1,bytesFetched:4096});
    assert.deepEqual(await pdf.renderTile(2,tile),reference.renderTile(2,tile));
    assert.equal((await pdf.textLayer(2)).text,"Third");
    assert.equal((await pdf.pageInfo(2)).width,120);
    assert.ok(custom.length>1 && custom.length===pdf.streamStats().chunksFetched);
    assert.ok(pdf.streamStats().bytesFetched<linear.length/10);
    assert.equal(await pdf.openUrl(base+"/linear",{chunkSize:97}),3);
    assert.equal(pdf.streamStats().linearized,true);
    assert.deepEqual(await pdf.render(0,160),reference.render(0,160));
    assert.ok(pdf.streamStats().bytesFetched<4096);
    const previous=pdf.streamStats();
    for (const path of ["/bad","/missing","/short"]) await assert.rejects(pdf.openUrl(base+path));
    await assert.rejects(pdf.openUrl(base+"/linear",{chunkSize:0}));
    assert.deepEqual(pdf.streamStats(),previous);
    assert.equal(pdf.pageCount,3);
    await abort(pdf.render(0,64,{signal:before}));
    await abort(pdf.renderTile(0,tile,{signal:before}));
    await abort(pdf.textLayer(0,{signal:before}));

    for (const path of ["/changed","/late-full"]) {
      await pdf.openUrl(base+path,{chunkSize});
      await assert.rejects(pdf.render(2,120),/changed|HTTP 200/);
      assert.deepEqual(await pdf.render(0,160),reference.render(0,160));
    }
    // Even a custom transport that ignores its signal cannot hold the queue.
    const hanging=new AbortController();
    let notify;
    const called=new Promise(resolve=>{ notify=resolve; });
    const ignored=pdf.openUrl(base+"/linear",{signal:hanging.signal,fetch:()=>{
      notify();
      return new Promise(()=>{});
    }});
    await within(called);
    hanging.abort();
    await within(abort(ignored));
    assert.equal(pdf.pageCount,3);

    for (const customFetch of [undefined,fetcher]) {
      const controller=new AbortController();
      const started=new Promise(resolve=>{ stalled=resolve; });
      const opening=pdf.openUrl(base+"/hold",{fetch:customFetch,signal:controller.signal});
      await within(started); controller.abort();
      await abort(opening);
      assert.equal(pdf.pageCount,3);
    }
    await pdf.openUrl(base+"/late",{chunkSize,fetch:fetcher});
    const controller=new AbortController();
    const started=new Promise(resolve=>{ stalled=resolve; });
    const reading=pdf.renderTile(2,tile,{signal:controller.signal});
    await within(started);
    // Rapid page turns cancel stale jobs while the active read is still
    // waiting. No cancellation needs the earlier network request to finish.
    const stale=Array.from({length:48},(_,i)=>{
      const pending=new AbortController(), options={signal:pending.signal};
      const queued=i%3===0 ? pdf.render(1,120,options) :
        i%3===1 ? pdf.renderTile(1,tile,options) : pdf.textLayer(1,options);
      pending.abort();
      return abort(queued);
    });
    await within(Promise.all(stale));
    controller.abort();
    await within(abort(reading));
    assert.deepEqual(await pdf.render(2,120),reference.render(2,120));

    assert.equal(await pdf.openUrl(base+"/sparse"),1);
    assert.equal((await pdf.render(0,8)).height,8);
    for (const method of ["ocgs","signatures","xfaFields","outline"]) assert.deepEqual(await pdf[method](),[]);
    assert.deepEqual(await pdf.formFields(0),[]);
    assert.deepEqual(pdf.streamStats(),{linearized:false,rangeSupported:true,contentLength:sparseSize,
      chunksFetched:2,bytesFetched:131071});
    await assert.rejects(pdf.save(),/128 MiB/);
    assert.equal(pdf.streamStats().chunksFetched,2);
    await pdf.openUrl(base+"/links",{chunkSize:73});
    assert.deepEqual((await pdf.links(0)).map(l=>l.uri ?? l.page),["https://example.org/",0,0]);
    assert.equal((await pdf.outline())[0].title,"Home");
    assert.deepEqual(await pdf.save(),new Uint8Array(links));
    await assert.rejects(pdf.openUrl(base+"/encrypted",{password:"wrong"}));
    assert.equal(await pdf.openUrl(base+"/encrypted",{chunkSize:127,password:"reader"}),2);
    assert.equal(await pdf.text(0),"Secret text");
    await assert.rejects(pdf.text(1));
    assert.equal(await pdf.text(0),"Secret text");
    assert.equal(await pdf.openUrl(base+"/protected-form",{chunkSize:83,password:"reader"}),1);
    assert.equal((await pdf.outline())[0].title,"Contents");
    assert.equal((await pdf.ocgs())[0].name,"Diagram");
    assert.equal((await pdf.formFields(0))[0].values[0],"Blue");
    assert.equal((await pdf.xfaFields())[0].value,"Blue");
    assert.equal((await pdf.signatures())[0].fieldName,"Approval");
    assert.equal((await pdf.verifySignature(0)).status,"unsigned");
    assert.equal(await pdf.openUrl(base+"/resources",{chunkSize}),1);
    requests=[];
    assert.deepEqual(await pdf.render(0,160),nested);
    assert.ok(requests.some(r=>r.start===7*chunkSize),"Function must load during painting");
    assert.ok(requests.some(r=>r.start===11*chunkSize),"Image mask must load during painting");
    assert.ok(requests.some(r=>r.start===13*chunkSize),"Pattern cell must load during painting");
    assert.equal((await pdf.textLayer(0)).text,"中");
    requests=[];
    assert.equal(await pdf.openUrl(base+"/full"),3);
    assert.deepEqual(pdf.streamStats(),{linearized:true,contentLength:linear.length,rangeSupported:false,
      chunksFetched:1,bytesFetched:linear.length});
    assert.equal(requests.length,1);
    assert.deepEqual(await pdf.render(0,160),reference.render(0,160));
    assert.deepEqual(await pdf.save(),new Uint8Array(linear));
    await pdf.open(fixture(false,true));
    assert.equal(pdf.streamStats(),null);
    const stop=new AbortController();
    const painting=pdf.render(0,960,{signal:stop.signal});
    setTimeout(()=>stop.abort(),1);
    await abort(painting);
    assert.equal((await pdf.render(2,120)).width,120);
    await pdf.close();
    assert.equal(pdf.pageCount,0);
    console.log(create.name,"range, linearization, fallback, credentials and cancellation passed",open);
  } finally { await pdf.destroy(); }
}
async function checkPool() {
  await assert.rejects(createPDFWorkerPool({workers:0}),RangeError);
  const pool=await createPDFWorkerPool({...options,workers:2});
  try {
    assert.equal(pool.workers,2);
    await assert.rejects(pool.openUrl(base+"/bad"),/Content-Range/);
    assert.equal(pool.pageCount,0);
    assert.equal(pool.streamStats(),null);
    assert.equal(await pool.openUrl(base+"/parallel",{chunkSize:65536}),3);
    const signal=AbortSignal.timeout(30000);
    const [one,two]=await Promise.all([
      pool.render(1,140,{signal}),pool.renderTile(2,tile,{signal}),
    ]);
    assert.equal(peak,2,"two independent reads must overlap");
    assert.deepEqual(one,reference.render(1,140));
    assert.deepEqual(two,reference.renderTile(2,tile));
    assert.equal(pool.streamStats().chunksFetched,requests.filter(r=>r.url==="/parallel").length);
    const opening=pool.open(ordinary);
    const results=await Promise.all([opening,pool.render(0,160),pool.render(1,140),
      pool.renderTile(2,tile),pool.textLayer(2,{priority:20})]);
    assert.equal(results[0],3);
    assert.equal(pool.pageCount,3);
    assert.deepEqual(results[1],reference.render(0,160));
    assert.deepEqual(results[2],reference.render(1,140));
    assert.deepEqual(results[3],reference.renderTile(2,tile));
    assert.equal(results[4].text,"Third");
    assert.ok(ordinary.byteLength && wasmBinary.byteLength && fallback.byteLength);
    await pool.close();
    assert.equal(pool.pageCount,0);
    let notify;
    const active=new Promise(resolve=>{ notify=resolve; });
    const transports=[];
    const loading=pool.openUrl(base+"/linear",{fetch:(_url,{signal})=>{
      transports.push(signal);
      if (transports.length===2) notify();
      return new Promise(()=>{});
    }});
    const waiting=pool.textLayer(0);
    await within(active);
    await within(Promise.all([
      assert.rejects(loading,/destroyed/),assert.rejects(waiting,/destroyed/),pool.destroy(),
    ]));
    assert.ok(transports.every(signal=>signal.aborted));
    assert.equal(pool.streamStats(),null);
  } finally { await pool.destroy(); }
  await assert.rejects(pool.render(0,32),/destroyed/);
  const serial=await createPDFWorkerPool({...options,workers:1});
  try {
    await serial.open(ordinary);
    const order=[],controller=new AbortController();
    const low=serial.render(0,32,{priority:-1}).then(()=>order.push("low"));
    const stale=serial.render(1,32,{priority:30,signal:controller.signal});
    const high=serial.renderTile(2,tile,{priority:5}).then(()=>order.push("high"));
    const equal=serial.textLayer(2,{priority:5}).then(()=>order.push("equal"));
    controller.abort();
    await Promise.all([low,abort(stale),high,equal]);
    assert.deepEqual(order,["high","equal","low"]);
    const pending=serial.render(0,32);
    const destroyed=serial.destroy();
    await assert.rejects(pending,/destroyed/);
    await destroyed;
  } finally { await serial.destroy(); }
  console.log("Worker pool parallelism, page parity, stable priority, teardown and cancellation passed");
}
try {
  await checkEngine(createPDFEngine);
  await checkEngine(createPDFWorkerEngine);
  await checkPool();
} finally {
  reference.destroy();
  server.closeAllConnections();
  server.close();
}
