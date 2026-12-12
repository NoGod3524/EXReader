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
   range.selectNodeContents(root);
   const selection=getSelection();
   selection.removeAllRanges(); selection.addRange(range);
   if (range.toString()!=="Hello EXReader") throw Error('Missing selectable text');
   pdf.open(await (await fetch('/build/parity/cases/links.pdf')).arrayBuffer());
   let dest=-1;
   api.renderAnnotationLayer(root,pdf.annotations(0),pdf.pageInfo(0),{scale:2,onNavigate:p=>{dest=p;}});
   if (root.querySelectorAll('a').length!==3 || root.querySelector('a[href^="javascript:"]')) throw Error('Unsafe link');
   root.querySelector('a[href="#page=1"]').click();
   if (dest!==0) throw Error('Internal link');
  }
  pdf.destroy();
  const worker=await api.createPDFWorkerEngine();
  try {await worker.open(new Uint8Array(data)); if ((await worker.render(0,320)).width!==width)throw Error('worker mismatch');}
  finally {await worker.destroy();}
  return {width};
 }));
 await page.goto(origin+'/showcase/landing.html');
 if (!(await page.title())) throw Error('Empty showcase');
 console.log(await page.title());
 await page.close();
 assert.deepEqual(errors, [], "Reader console, page or HTTP errors");
}

await runBrowserTests(testReader, testShowcase);
