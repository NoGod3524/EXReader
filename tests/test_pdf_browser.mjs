// SPDX-License-Identifier: MIT
import {createRequire} from "node:module";
const {chromium}=createRequire(resolve("build/package.json"))("playwright-core");
import {createServer} from 'node:http';
import {readFile} from 'node:fs/promises';
import {resolve,extname} from 'node:path';
const server=createServer(async(req,res)=>{
 try{
  const path = new URL(req.url,'http://localhost').pathname;
  if (path==='/') {res.setHeader('Content-Type','text/html');res.end('<html><body></body></html>');return;}
  if (!/^\/(wasm|showcase|build\/parity\/cases)\/[a-zA-Z0-9._/-]+$/.test(path)||path.includes('..'))throw Error();
  const data=await readFile(resolve('.'+path));
  res.setHeader('Content-Type',({'.mjs':'text/javascript','.js':'text/javascript','.wasm':'application/wasm','.html':'text/html','.pdf':'application/pdf'})[extname(path)]||'application/octet-stream');
  res.end(data);
 }catch{res.writeHead(404);res.end();}
});
let browser;
try{
 await new Promise((r,j)=>server.once("error",j).listen(0,'127.0.0.1',r));
 const origin='http://127.0.0.1:'+server.address().port;
 browser=await chromium.launch({executablePath:process.env.CHROME || (process.platform==='win32' ? 'C:/Program Files/Google/Chrome/Application/chrome.exe' : 'google-chrome'),headless:true,chromiumSandbox:true,timeout:45000,args:['--disable-background-networking']});
 const page=await browser.newPage();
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
  try {await worker.open(new Uint8Array(data)); if ((await worker.render(0,320)).width!==width)throw Error('worker mismatch');}
  finally {await worker.destroy();}
  return {width};
 }));
 await page.goto(origin+'/showcase/landing.html');
 if (!(await page.title())) throw Error('Empty showcase');
 console.log(await page.title());
}finally{await browser?.close();server.close();}
