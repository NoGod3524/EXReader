// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import {capturePageErrors, runBrowserTests} from './pdf_browser.mjs';
import {testShowcase} from './test_showcase.mjs';

async function testReader(browser, origin) {
 const page=await browser.newPage();
 const errors=capturePageErrors(page);
 await page.goto(origin);
 console.log(await page.evaluate(async()=>{
  const api=await import('/wasm/pdf.mjs');
  const pdf=await api.createPDFEngine();
  const data=await (await fetch('/build/parity/cases/rectangles.pdf')).arrayBuffer();
  pdf.open(new Uint8Array(data));
  const width=pdf.render(0,320).width;
  if (width!==320) throw Error("Wrong bitmap width");
  if (pdf.extended) {
   const root=document.createElement('div');
   document.body.append(root);
   pdf.open(await (await fetch('/build/parity/cases/text.pdf')).arrayBuffer());
   api.renderTextLayer(root,pdf.textLayer(0),pdf.pageInfo(0),{scale:2});
   const range=document.createRange();
   const selection=getSelection();
   function checkSelection(expected) {
    range.selectNodeContents(root);
    selection.removeAllRanges(); selection.addRange(range);
    if (range.toString()!==expected || selection.toString()!==expected) throw Error('Incorrect selected text');
   }
   checkSelection("Hello EXReader");
   pdf.open(await (await fetch('/showcase/samples/atlas.pdf')).arrayBuffer());
   const layer=pdf.textLayer(0), info=pdf.pageInfo(0);
   api.renderTextLayer(root,layer,info);
   if (!layer.text.includes('\n')) throw Error('Missing positioned text separators');
   checkSelection(pdf.text(0));
   if (root.children.length!==layer.spans.length) throw Error('Unexpected separator boxes');
   const spans=['\u00e9','\u{1f310}','B'].map((text,i)=>({
    ...layer.spans[i],text,start:[0,3,8][i],end:[2,7,9][i]
   }));
   const text='\u00e9 \u{1f310}\nB';
   api.renderTextLayer(root,{text,spans,words:[]},info);
   checkSelection(text);
   pdf.open(await (await fetch('/build/parity/cases/links.pdf')).arrayBuffer());
   let dest=-1;
   api.renderAnnotationLayer(root,pdf.annotations(0),pdf.pageInfo(0),{scale:2,onNavigate:p=>{dest=p;}});
   if (root.querySelectorAll('a').length!==3 || root.querySelector('a[href^="javascript:"]')) throw Error('Unsafe link');
   root.querySelector('a[href="#page=1"]').click();
   if (dest!==0) throw Error('Internal link');
  }
  pdf.destroy();
  const worker=await api.createPDFWorkerEngine();
  try {
    await worker.open(new Uint8Array(data));
    const reference=await worker.render(0,320);
    if (reference.width!==width) throw Error('worker mismatch');
    await worker.openUrl('/build/parity/cases/rectangles.pdf',{chunkSize:97});
    const stats=worker.streamStats();
    if (!stats.rangeSupported || stats.contentLength!==data.byteLength || stats.chunksFetched<2)
      throw Error("Worker did not read HTTP ranges");
    const controller=new AbortController();
    const pending=worker.render(0,320,{signal:controller.signal});
    controller.abort();
    await pending.then(()=>{throw Error("Expected render cancellation");},
      error=>{if (error.name!=="AbortError") throw error;});
    const rendered=await worker.render(0,320);
    if (rendered.rgba.length!==reference.rgba.length || !rendered.rgba.every((v,i)=>v===reference.rgba[i]))
      throw Error("Range-rendered pixels differ");
    const tile=await worker.renderTile(0,{x:0,y:0,w:8,h:10,scale:1});
    if (tile.width!==8 || tile.height!==10) throw Error("Worker tile mismatch");
  } finally {await worker.destroy();}
  const pool=await api.createPDFWorkerPool({workers:2});
  try {
    await pool.open(new Uint8Array(data));
    const [a,b]=await Promise.all([pool.render(0,160),pool.render(0,320)]);
    if (a.width!==160 || b.width!==320) throw Error("worker pool mismatch");
  } finally { await pool.destroy(); }
  return {width};
 }));
 await page.goto(origin+'/showcase/landing.html');
 if (!(await page.title())) throw Error('Empty showcase');
 console.log(await page.title());
 await page.close();
 assert.deepEqual(errors, [], "Reader console, page or HTTP errors");
}

await runBrowserTests(testReader, testShowcase);
