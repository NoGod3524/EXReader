// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import {capturePageErrors, runBrowserTests, runInBrowser} from './pdf_browser.mjs';
import {layerBytes,radioLayers,dynamicForms,invoiceXfa,signatureVectors,trustVectors} from './pdf_feature_fixtures.mjs';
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

async function testFeatures(browser,origin) {
 const page=await browser.newPage();
 const errors=capturePageErrors(page);
 try {
  await page.goto(origin);
  const {bytes,calc}=dynamicForms();
  const {prefix,certificateSha256,assemble}=signatureVectors();
  const v=trustVectors();
  const samples={
    invoice:[...invoiceXfa()], radio:[...radioLayers()], stamped:[...v.assemble("stamp")],
    root:[...v.root], rootList:[...v.rootList],
    issuerList:[...v.issuerList], revokedTime:[...v.revokedTime],
    certificateSha256, signed:[...assemble("pss")], changed:[...assemble("pss",prefix.replace("0 0 1 rg","1 0 0 rg"))],
    layers:[...layerBytes()], xfa:[...bytes], calc:[...calc],
    protectedForm:[...await readFile("tests/fixtures/pdf-crypto/r6-inspect.pdf")],
  };
  const runs=await page.evaluate(async sample=>{
    const {createPDFEngine,createPDFWorkerEngine,renderXfaLayer}=await import("/wasm/pdf.mjs");
    const done=[];
    for(const [name,create] of [["direct",createPDFEngine],["Worker",createPDFWorkerEngine]]) {
      const pdf=await create();
      const open=key=>pdf.open(Uint8Array.from(sample[key]));
      try {
        await pdf.open(Uint8Array.from(sample.protectedForm),{password:"reader"});
        const group=(await pdf.ocgs())[0];
        if(group.name!=="Diagram" || group.visible || (await pdf.outline())[0].title!=="Contents" ||
           (await pdf.xfaFields())[0].value!=="Blue" || (await pdf.formFields(0))[0].values[0]!=="Blue" ||
           (await pdf.signatures())[0].fieldName!=="Approval" || (await pdf.verifySignature(0)).status!=="unsigned")
          throw Error("Incorrect authenticated snapshot");
        await pdf.setLayerVisibility(group.objectNumber,true);
        if((await pdf.render(0,40)).rgba[2]!==255) throw Error("Encrypted layer did not open");
        await open("signed");
        const check=await pdf.verifySignature(0,{certificateSha256:sample.certificateSha256});
        if(!check.integrityValid || check.padding!=="PSS" || !check.certificatePinMatches ||
           check.chainChecked!==false) throw Error("Incorrect PSS result");
        await open("changed");
        if((await pdf.verifySignature(0)).status!=="digest-mismatch") throw Error("Missed page change");
        await open("stamped");
        const verify=key=>pdf.verifySignature(0,{trustAnchors:[Uint8Array.from(sample.root)],
          validationTime:"20261213000000Z",crls:[Uint8Array.from(sample.rootList),Uint8Array.from(sample[key])]});
        const stamp=await verify("issuerList"), revoked=await verify("revokedTime");
        if(!stamp.trusted || stamp.timestampUtc!=="20260501230046.125Z" || stamp.ecBits!==384 ||
           revoked.trusted || revoked.revocationStatus!=="revoked") throw Error("Incorrect timestamp decision");
        await open("layers");
        const pixel=async()=>String((await pdf.render(0,32)).rgba.slice(-4));
        if(await pixel()!=="255,0,0,255") throw Error("Expected hidden group");
        await pdf.setLayerVisibility(5,true);
        if(await pixel()!=="0,255,0,255") throw Error("Nested visibility expression");
        await open("radio");
        if((await pdf.links(0)).length!==1 || await pixel()!=="255,255,255,255")
          throw Error("Incorrect initial annotation layer");
        await pdf.setLayerVisibility(6,true);
        let blocked=false;
        try { await pdf.setLayerVisibility(7,true); } catch { blocked=true; }
        if(!blocked || (await pdf.links(0)).length || await pixel()!=="0,255,0,255" ||
           (await pdf.ocgs()).map(x=>Number(x.visible)).join("")!=="0101")
          throw Error("Radio or annotation visibility did not follow the layer view");
        await open("xfa");
        const key="invoice[0].row[1].amount[0]";
        const value="18 < & \u4e2d";
        const packet=await pdf.setXfaFields({[key]:value});
        await pdf.open(packet);
        const result=await pdf.xfaFields();
        if(result.length!==2 || result[0].value!=="10" || result[1].path!==key || result[1].value!==value)
          throw Error("XFA round trip");
        await open("invoice");
        const layer=document.createElement("div"),changes={};
        document.body.append(layer);
        try {
          renderXfaLayer(layer,await pdf.xfaLayout(),await pdf.pageInfo(0),
            {scale:2,onChange:(path,value)=>{changes[path]=value;}});
          if(layer.childElementCount!==9 || layer.children[4].style.left!=="72px" ||
             !layer.children[6].readOnly || layer.children[6].value!=="16.5")
            throw Error("XFA overlay bounds, hidden or derived fields");
          layer.children[3].value="4";
          layer.children[3].dispatchEvent(new Event("change"));
          layer.children[8].click();
          if((await pdf.previewXfaFields(changes))[6].value!=="21" || (await pdf.xfaLayout())[6].value!=="16.5")
            throw Error("A preview changed the document");
          const bytes=await pdf.setCalculatedXfaFields(changes);
          await pdf.open(bytes);
          const updated=await pdf.xfaFields();
          if(updated[5].value!=="18" || updated[6].value!=="21" || updated[8].value!=="Y")
            throw Error("XFA input, checkbox or calculation failed");
        } finally { layer.remove(); }
        await open("calc");
        const revision=await pdf.setCalculatedFormFields({units:"4",rate:"2.75"});
        await pdf.open(revision);
        const total=async()=> (await pdf.formFields(0)).find(f=>f.name==="total").values[0];
        if(await total()!=="11") throw Error("Wrong product");
        let rejected=false;
        try { await pdf.setCalculatedFormFields({units:"11",rate:"5"}); } catch { rejected=true; }
        if(!rejected || await total()!=="11") throw Error("Range failure changed the invoice");
        done.push(name);
      } finally { await pdf.destroy(); }
    }
    return done;
  },samples);
  assert.deepEqual(runs,["direct","Worker"]);
  assert.deepEqual(errors,[]);
  console.log(browser.version(), "Layer expressions, PSS, RFC 3161, CRL, XFA and AcroForm tests passed",runs);
 } finally { await page.close(); }
}

if(process.argv.includes("--features-firefox")) await runInBrowser("firefox",testFeatures);
else await runBrowserTests(testReader,testFeatures,testShowcase);
