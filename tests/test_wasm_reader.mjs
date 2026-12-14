// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import {pdfBytes,layerBytes,radioLayers,dynamicForms,invoiceXfa,signatureVectors,trustVectors} from "./pdf_feature_fixtures.mjs";
import { readFileSync } from "node:fs";
import { brotliCompressSync, deflateSync, gzipSync } from "node:zlib";
import { createPDFEngine, createPDFWorkerEngine, createPDFWorkerPool } from "../wasm/pdf.mjs";

const wasm = readFileSync(new URL("../wasm/exreader.wasm",import.meta.url));
assert.ok(WebAssembly.validate(wasm), "Invalid WebAssembly module");
const sizes = {raw:wasm.length, gzip:gzipSync(wasm,{level:9}).length, brotli:brotliCompressSync(wasm).length};
console.log("exreader.wasm bytes",sizes);
assert.ok(sizes.raw <= 2.35 * 1024 * 1024, "exreader.wasm exceeds 2.35 MiB");
assert.ok(sizes.brotli < 1024 * 1024, "Brotli-compressed exreader.wasm must stay below 1 MiB");

const fixture = name => new Uint8Array(readFileSync(new URL("./fixtures/pdf-reader-"+name+".pdf",import.meta.url)));
const font = readFileSync(new URL("./fixtures/fonts/fallback.ttf",import.meta.url));
const data = fixture("text");
const original = data.slice();

// Treat fixture strings as single-byte data, including Flate image streams.
function taggedForm() {
  const ops="BT /F 12 Tf 100 260 Td (Title) Tj " +
    "/P << /MCID 0 >> BDC 1 0 0 1 160 175 Tm (R1) Tj EMC " +
    "/Span << /MCID 2 >> BDC 1 0 0 1 10 175 Tm (L\\351) Tj EMC " +
    "/P /Tag BDC 1 0 0 1 160 145 Tm (R2) Tj EMC 1 0 0 1 10 145 Tm (L2) Tj " +
    "1 0 0 1 115 20 Tm (1) Tj ET";
  const objects=[
    "<< /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [0 << /P (Vol-) /S /r /St 4 >>] >> " +
      "/Outlines 7 0 R /StructTreeRoot 9 0 R /AcroForm << /Fields [5 0 R 6 0 R] >> >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 300] /Contents 4 0 R /Annots [5 0 R 6 0 R] " +
      "/Resources << /Properties << /Tag << /MCID 7 >> >> /Font << /F << /Type /Font /Subtype /Type1 " +
      "/BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >> >>",
    "<< /Length "+ops.length+" >>\nstream\n"+ops+"\nendstream",
    "<< /Type /Annot /Subtype /Widget /Rect [10 40 50 100] /FT /Tx /Ff 4096 /T (notes) >>",
    "<< /Type /Annot /Subtype /Widget /Rect [70 40 210 60] /FT /Ch /Ff 393216 /T (city) " +
      "/Opt [[(A) (Alpha)] (B)] /V (A) /I [0] >>",
    "<< /Type /Outlines /First 8 0 R /Last 8 0 R /Count 1 >>",
    "<< /Title (Home) /Dest [3 0 R /Fit] /Parent 7 0 R >>",
    "<< /Type /StructTreeRoot /K [10 0 R] >>",
    "<< /Type /StructElem /S /P /P 9 0 R /Pg 3 0 R /K [0 11 0 R << /Type /MCR /MCID 7 >>] >>",
    "<< /Type /StructElem /S /Span /P 10 0 R /K 2 >>",
  ];
  return pdfBytes(objects);
}
async function checkDisplayProfile(pdf) {
  const render=async name=>{
    await pdf.open(readFileSync(new URL("./fixtures/pdf-color/"+name+".pdf",import.meta.url)));
    const {rgba}=await pdf.render(0,164);
    await pdf.close();
    return rgba;
  };
  const mesh=await render("shading-mesh7-cmyk");
  assert.ok(mesh.some(v=>v!==255));
  assert.deepEqual(await render("shading-mesh7-cmyk"),mesh);
  await render("image-intent-saturation");
  await render("intent-intents");
  assert.deepEqual(await render("shading-mesh7-cmyk"),mesh);

  // Reuse the CMYK fixture's real ICC stream, including its DeviceCMYK
  // alternate. The alternate must not recursively select DefaultCMYK.
  const source=readFileSync(new URL("./fixtures/pdf-color/image-intent-default.pdf",import.meta.url),"latin1");
  const profile=source.match(/6 0 obj\s+([\s\S]*?endstream)\s+endobj/)[1];
  const page=async (spaces,color)=>{
    const ops=color+" .3 .7 .2 .1 "+(color ? "scn" : "k")+" 0 0 40 40 re f";
    await pdf.open(pdfBytes([
      "<< /Type /Catalog /Pages 2 0 R >>",
      "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
      "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 4 0 R "+
        "/Resources << /ColorSpace << "+spaces+" >> >> >>",
      `<< /Length ${ops.length} >>\nstream\n${ops}\nendstream`,
      profile,
    ]));
    return (await pdf.render(0,40)).rgba;
  };
  const direct=await page("/Ink [/ICCBased 5 0 R]","/Ink cs");
  assert.ok(direct.some(x=>x!==255));
  assert.deepEqual(await page("/DefaultCMYK [/ICCBased 5 0 R]",""),direct);
  await pdf.open(singlePage("/Resources << /ColorSpace << /DefaultGray "+
    "[/CalGray << /WhitePoint [.95047 1 1.08883] >>] >> >>",".5 g 0 0 160 80 re f"));
  assert.deepEqual([...(await pdf.render(0,160)).rgba.slice(0,4)],[188,188,188,255]);
}

async function checkScannedPage(pdf) {
  const stream=(dict,body)=>`<< ${dict} /Length ${body.length} >>\nstream\n${body}\nendstream`;
  function scan(padding,separator,widths) {
    const bits=Buffer.concat([Buffer.from([85,170,85,170,85,170,85,170]),padding]);
    return pdfBytes([
      "<< /Type /Catalog /Pages 2 0 R >>",
      "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
      "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 80 80] /Contents [4 0 R 5 0 R] "+
        "/Resources << /XObject << /I 6 0 R >> /Font << /F << /Type /Font /Subtype /TrueType "+
        "/BaseFont /TimesNewRoman /Encoding /WinAnsiEncoding "+widths+" >> >> >> >>",
      stream("","q 80 0 0 80 0 0 cm /I Do Q 0 0 0 RG"+separator),
      stream("","BT 3 Tr /F 12 Tf 10 20 Td (AA) Tj ET"),
      stream("/Type /XObject /Subtype /Image /BitsPerComponent 1 /Width 8 /Height 8 "+
             "/ColorSpace /DeviceGray /Filter /FlateDecode",deflateSync(bits).toString("latin1")),
    ]);
  }
  await pdf.open(scan(Buffer.alloc(0)," ","/FirstChar 65 /LastChar 65 /Widths [722]"));
  const reference=await pdf.render(0,80),layer=await pdf.textLayer(0);
  assert.ok(reference.rgba.some(v=>v===0));
  assert.equal(layer.text,"AA");
  await pdf.open(scan(Buffer.alloc(16),"",""));
  assert.deepEqual((await pdf.render(0,80)).rgba,reference.rgba);
  assert.deepEqual((await pdf.textLayer(0)).spans,layer.spans);
  assert.equal(await pdf.text(0),"AA");
  await pdf.open(scan(Buffer.from([1]),"",""));
  await assert.rejects(async()=>pdf.render(0,80));

  // One black column out of every four. Quarter-pixel point samples miss
  // all the fine rules at 1:4, while the integrated preview preserves ink.
  await pdf.open(pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 16] /Contents 4 0 R "+
      "/Resources << /XObject << /Scan 5 0 R >> >> >>",
    stream("","q 32 0 0 16 0 0 cm /Scan Do Q q 8 0 0 4 32 12 cm /Scan Do Q"),
    stream("/Type /XObject /Subtype /Image /Width 32 /Height 16 /BitsPerComponent 1 "+
      "/ColorSpace /DeviceGray /Filter /FlateDecode",deflateSync(Buffer.alloc(64,0x77)).toString("latin1")),
  ]));
  const overview=await pdf.render(0,40);
  assert.deepEqual([...overview.rgba.slice(0,8)],[0,0,0,255,255,255,255,255]);
  assert.deepEqual([...overview.rgba.slice(32*4,33*4)],[191,191,191,255]);
  const crop=await pdf.renderTile(0,{x:33,y:1,w:6,h:3,scale:1});
  assert.ok(crop.rgba.every((v,i)=>v===(i%4===3?255:191)));
  const full=await pdf.renderTile(0,{x:128,y:0,w:32,h:16,scale:4});
  assert.deepEqual([...full.rgba.slice(0,8)],[0,0,0,255,255,255,255,255]);
  assert.deepEqual((await pdf.render(0,40)).rgba,overview.rgba);
}
function singlePage(page,ops="") {
  return pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 160 80] /Contents 4 0 R ${page} >>`,
    `<< /Length ${ops.length} >>\nstream\n${ops}\nendstream`,
  ]);
}
async function checkFallback(create,withFont) {
  // No /AP. The red outline must survive even when no glyphs can be drawn.
  const note=singlePage("/Annots [<< /Type /Annot /Subtype /FreeText /Rect [8 8 152 72] "+
    "/Border [0 0 2] /C [1 0 0] /DA (/Helv 18 Tf 0 g) /Contents (AVA) >>]");
  const withoutFont=await create();
  try {
    for (const pdf of [withoutFont,withFont]) {
      await pdf.open(note);
      const {rgba}=await pdf.render(0,160);
      let border=0,ink=0;
      for (let i=0;i<rgba.length;i+=4) {
        if (rgba[i]>200 && rgba[i+1]<50 && rgba[i+2]<50) border++;
        if (rgba[i]<50 && rgba[i+1]<50 && rgba[i+2]<50) ink++;
      }
      assert.ok(border>100,"Missing synthesized annotation border");
      if (pdf===withFont) assert.ok(ink>20,"Missing host-font annotation text");
      else assert.equal(ink,0,"Unexpected embedded annotation text");
    }
  } finally { await withoutFont.destroy(); }
}
async function checkAuthenticated(pdf) {
  const bytes=readFileSync(new URL("./fixtures/pdf-crypto/r6-inspect.pdf",import.meta.url));
  await assert.rejects(async()=>pdf.open(bytes));
  const password=new TextEncoder().encode("reader");
  await pdf.open(bytes,{password});
  password.fill(0);
  const layer=(await pdf.ocgs())[0];
  assert.equal(layer.name,"Diagram");
  assert.equal(layer.visible,false);
  assert.deepEqual([...(await pdf.render(0,40)).rgba.slice(0,4)],[255,0,0,255]);
  await pdf.setLayerVisibility(layer.objectNumber,true);
  assert.equal((await pdf.outline())[0].title,"Contents");
  assert.deepEqual((await pdf.formFields(0)).map(f=>[f.name,f.values]),[["note[0]",["Blue"]]]);
  assert.deepEqual(await pdf.xfaFields(),[{path:"note[0]",value:"Blue"}]);
  assert.equal((await pdf.signatures())[0].fieldName,"Approval");
  await assert.rejects(async()=>pdf.verifySignature(1));
  assert.equal((await pdf.verifySignature(0)).status,"unsigned");
  assert.equal((await pdf.ocgs())[0].visible,true);
  assert.deepEqual([...(await pdf.render(0,40)).rgba.slice(0,4)],[0,0,255,255]);
  await assert.rejects(async()=>pdf.setXfaFields({"note[0]":"Red"}),/Encrypted PDF/);
  assert.deepEqual(await pdf.save(),new Uint8Array(bytes));
}
async function checkLayers(pdf,expression=true) {
  const bytes=layerBytes(expression);
  await pdf.open(bytes);
  assert.deepEqual((await pdf.ocgs()).map(x=>[x.name,x.visible,x.locked]),[["Blue",false,false],["Locked",true,true]]);
  assert.deepEqual((await pdf.signatures()).map(x=>[x.fieldName,x.hasValue]),[["Unsigned",false]]);
  const red=await pdf.render(0,32);
  assert.deepEqual([...red.rgba.slice(0,4)],[255,0,0,255]);
  assert.deepEqual([...red.rgba.slice(-4)],[255,0,0,255]);
  await assert.rejects(async()=>pdf.setLayerVisibility(6,false),/locked/);
  await assert.rejects(async()=>pdf.setLayerVisibility(99,true),/Unknown/);
  await pdf.setLayerVisibility(5,true);
  assert.equal((await pdf.ocgs())[0].visible,true);
  const shown=await pdf.render(0,32);
  assert.deepEqual([...shown.rgba.slice(0,4)],[0,0,255,255]);
  assert.deepEqual([...shown.rgba.slice(-4)],[0,255,0,255]);
  const tile=await pdf.renderTile(0,{x:16,y:0,w:16,h:16,scale:1});
  assert.deepEqual([...tile.rgba.slice(0,4)],[0,255,0,255]);
  if (pdf.save) assert.deepEqual([...await pdf.save()],[...bytes]);
  await pdf.setLayerVisibility(5,null);
  assert.deepEqual((await pdf.render(0,32)).rgba,red.rgba);
  await pdf.setLayerVisibility(5,true);
  await pdf.open(bytes);
  assert.equal((await pdf.ocgs())[0].visible,false);
  await pdf.openUrl("https://example.invalid/layers.pdf",{chunkSize:103,fetch:(_,init)=>{
    const [,a,b]=/^bytes=(\d+)-(\d+)$/.exec(init.headers.Range);
    const end=Math.min(Number(b),bytes.length-1);
    return new Response(bytes.slice(Number(a),end+1),{status:206,
      headers:{"Content-Range":`bytes ${a}-${end}/${bytes.length}`}});
  }});
  await pdf.setLayerVisibility(5,true);
  assert.equal((await pdf.ocgs())[0].visible,true);
  for (const image of await Promise.all([pdf.render(0,32),pdf.render(0,32)]))
    assert.deepEqual(image.rgba,shown.rgba);
  const radio=radioLayers();
  await pdf.openUrl("https://example.invalid/overlays.pdf",{chunkSize:137,fetch:(_,init)=>{
    const [,a,b]=/^bytes=(\d+)-(\d+)$/.exec(init.headers.Range);
    const end=Math.min(+b,radio.length-1);
    return new Response(radio.slice(+a,end+1),{status:206,
      headers:{"Content-Range":"bytes "+a+"-"+end+"/"+radio.length}});
  }});
  const pixel=async()=>[...(await pdf.render(0,32)).rgba.slice(0,4)];
  if (pdf.links) assert.equal((await pdf.links(0))[0].uri,"https://example.org/");
  assert.deepEqual(await pixel(),[255,255,255,255]);
  await pdf.setLayerVisibility(6,true);
  await assert.rejects(async()=>pdf.setLayerVisibility(7,true));
  assert.deepEqual((await pdf.ocgs()).map(g=>[g.visible,g.defaultVisible]),
    [[false,true],[true,false],[false,false],[true,true]]);
  if (pdf.links) {
    assert.deepEqual(await pdf.links(0),[]);
    assert.deepEqual((await pdf.annotations(0)).map(a=>a.kind),["Square"]);
  }
  assert.deepEqual(await pixel(),[0,255,0,255]);
  await pdf.setLayerVisibility(5,null);
  assert.deepEqual((await pdf.ocgs()).map(g=>g.visible),[true,false,false,true]);
  assert.deepEqual(await pixel(),[255,255,255,255]);
}
async function checkDynamicForms(pdf, limitedFont=false) {
  for (const xdp of [false,true]) {
    const sample=invoiceXfa({xdp});
    await pdf.open(sample);
    const fields=await pdf.xfaLayout();
    assert.equal(fields.length,10);
    assert.equal(fields[0].caption,"Quantity");
    assert.equal(fields[0].required,true);
    assert.deepEqual(fields[4].bounds,[36,24,72,24]);
    assert.equal(fields[6].calculation,"computed");
    assert.equal(fields[6].readOnly,true);
    assert.equal(fields[6].value,"16.5");
    assert.equal(fields[9].hidden,true);
    const preview=await pdf.previewXfaFields({[fields[3].templatePath]:"6"});
    assert.equal(preview[6].value,"30");
    assert.equal((await pdf.xfaLayout())[6].value,"16.5");
    if (!pdf.setCalculatedXfaFields) continue;
    const qty="invoice[0].row[1].qty[0]";
    const saved=await pdf.setCalculatedXfaFields({[qty]:"4","invoice[0].paid[0]":"Y","invoice[0].note[0]":"中文"});
    assert.deepEqual(saved.slice(0,sample.length),sample);
    assert.deepEqual((await pdf.xfaFields()).map(v=>v.value),["2","1.5","3","4","4.5","18","21","中文","Y"]);
    for (const edits of [{[qty]:"bad"},{[qty]:""},{"invoice[0].sum[0]":"0"},{"invoice[0].note[0]":"12345"}])
      await assert.rejects(async()=>pdf.setCalculatedXfaFields(edits));
    assert.deepEqual(await pdf.save(),saved);
    await pdf.open(invoiceXfa({xdp,formula:"sum + 1"}));
    assert.equal((await pdf.xfaLayout())[6].calculation,"unresolved");
    await assert.rejects(async()=>pdf.setCalculatedXfaFields({[qty]:"6"}));
  }
  const unbound="<template xmlns='http://www.xfa.org/schema/xfa-template/3.3/'>"+
    "<subform name='bill'><field name='price' w='30pt' h='15pt'><ui><numericEdit/></ui></field>"+
    "<field name='amount' x='30pt' w='40pt' h='15pt'><calculate><script>price*2</script></calculate></field>"+
    "</subform></template>";
  const noData=pdfBytes(["<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA [(template) 4 0 R] >> >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>","<< /Type /Page /Parent 2 0 R /MediaBox [0 0 70 15] >>",
    "<< /Length "+unbound.length+" >>\nstream\n"+unbound+"\nendstream"]);
  await pdf.openUrl("https://example.invalid/layout.pdf",{chunkSize:87,fetch:(_,init)=>{
    const [,a,b]=/^bytes=(\d+)-(\d+)$/.exec(init.headers.Range),end=Math.min(+b,noData.length-1);
    return new Response(noData.slice(+a,end+1),{status:206,
      headers:{"Content-Range":"bytes "+a+"-"+end+"/"+noData.length}});
  }});
  const price="bill[0].price[0]";
  const estimate=await pdf.previewXfaFields({[price]:"2.5"});
  assert.deepEqual([estimate[0].path,estimate[1].value,estimate[1].calculation],[null,"5","computed"]);
  assert.equal((await pdf.xfaLayout())[0].value,"");
  if (pdf.save) assert.deepEqual(await pdf.save(),noData);
  const {bytes,calc}=dynamicForms();
  const first="invoice[0].row[0].amount[0]",second="invoice[0].row[1].amount[0]";
  await pdf.open(bytes);
  assert.deepEqual(await pdf.xfaFields(),[{path:first,value:"10"},{path:second,value:""}]);
  if (!pdf.save) return;
  const value="18 < & \u4e2d";
  const changed=await pdf.setXfaFields({[first]:"3",[second]:value});
  assert.deepEqual(changed.slice(0,bytes.length),bytes);
  await pdf.open(changed);
  assert.deepEqual(await pdf.xfaFields(),[{path:first,value:"3"},{path:second,value}]);
  await assert.rejects(async()=>pdf.setXfaFields({[first]:"5",absent:"!"}));
  await assert.rejects(async()=>pdf.setXfaFields({[first]:null}));
  await assert.rejects(async()=>pdf.setXfaFields({[first]:"a\0b"}));
  assert.deepEqual(await pdf.save(),changed);
  await pdf.open(calc);
  assert.deepEqual(await pdf.xfaFields(),[]);
  await assert.rejects(async()=>pdf.setFormField("units","4"));
  if (limitedFont) {
    await assert.rejects(async()=>pdf.setCalculatedFormFields({units:"4",rate:"2.75"}),/lacks a glyph/);
    assert.deepEqual(await pdf.save(),calc);
    return;
  }
  const written=await pdf.setCalculatedFormFields({units:"4",rate:"2.75"});
  assert.deepEqual(written.slice(0,calc.length),calc);
  const values=async()=> (await pdf.formFields(0)).map(f=>f.values[0]);
  assert.deepEqual(await values(),["4","2.75","11"]);
  assert.ok((await pdf.render(0,300)).rgba.some(c=>!c));
  await assert.rejects(async()=>pdf.setCalculatedFormFields({units:"11",rate:"100"}));
  await assert.rejects(async()=>pdf.setCalculatedFormFields({total:"15"}));
  await assert.rejects(async()=>pdf.setCalculatedFormFields({}));
  assert.deepEqual(await pdf.save(),written);
  await pdf.setCalculatedFormFields({rate:"5"});
  assert.deepEqual(await values(),["4","5","20"]);
}
async function checkSignatures(pdf) {
  const {prefix,signatures,certificateSha256,assemble}=signatureVectors();
  for (const name of Object.keys(signatures)) {
    const left=name==="cades" ? prefix.replace("adbe.pkcs7.detached","ETSI.CAdES.detached") : prefix;
    await pdf.open(assemble(name,left));
    const check=await pdf.verifySignature(0,{certificateSha256:certificateSha256.toUpperCase()});
    assert.deepEqual(check,{status:"valid",integrityValid:true,certificateSha256,certificatePinMatches:true,
      digestBits:({sha384:384,sha512:512})[name]??256,rsaBits:2048,padding:name==="pss"?"PSS":"PKCS1-v1_5",
      chainChecked:false});
  }
  const data=assemble("sha256");
  await pdf.openUrl("https://example.invalid/signed.pdf",{chunkSize:311,fetch:(_,init)=>{
    const [,a,b]=/^bytes=(\d+)-(\d+)$/.exec(init.headers.Range);
    const end=Math.min(+b,data.length-1);
    return new Response(data.slice(+a,end+1),{status:206,
      headers:{"Content-Range":"bytes "+a+"-"+end+"/"+data.length}});
  }});
  assert.equal((await pdf.verifySignature(0)).certificatePinMatches,null);
  const wrong=await pdf.verifySignature(0,{certificateSha256:"0".repeat(64)});
  assert.ok(wrong.integrityValid && !wrong.certificatePinMatches && !wrong.chainChecked);
  assert.equal((await pdf.verifySignature(1)).status,"unsigned");
  await assert.rejects(async()=>pdf.verifySignature(2));
  await assert.rejects(async()=>pdf.verifySignature(-1));
  await assert.rejects(async()=>pdf.verifySignature(0,{certificateSha256:"invalid"}));
  await pdf.open(assemble("sha256",prefix.replace("0 0 1 rg","1 0 0 rg")));
  assert.equal((await pdf.signatures())[0].coversDocument,true);
  assert.equal((await pdf.verifySignature(0)).status,"digest-mismatch");
  await pdf.open(Uint8Array.from([...data,10]));
  assert.equal((await pdf.verifySignature(0)).status,"incomplete-coverage");
  const v=trustVectors();
  const policy={trustAnchors:[v.root.buffer],validationTime:"20261213000000Z",crls:[v.rootList,v.issuerList]};
  const verify=overrides=>pdf.verifySignature(0,{...policy,...overrides});
  await pdf.open(v.assemble("document"));
  const ok=await verify();
  assert.ok(ok.integrityValid && ok.chainChecked && ok.trusted);
  assert.deepEqual([ok.ecBits,ok.rsaBits,ok.digestBits,ok.chainLength,ok.chainStatus,ok.revocationStatus],
    [384,0,384,3,"valid","clear"]);
  assert.equal((await verify({certificateSha256:"0".repeat(64)})).trusted,false);
  assert.equal((await verify({certificateSha256:ok.certificateSha256})).trusted,true);
  for (const [overrides,path,rev] of [
    [{trustAnchors:[v.other]},"untrusted","unknown"],
    [{validationTime:"20310203000000Z"},"expired","unknown"],
    [{crls:[]},"valid","unknown"],[{crls:[v.rootList]},"valid","unknown"],
    [{crls:[v.rootList,v.unverified]},"valid","unknown"],
    [{crls:[v.rootList,v.revoked]},"valid","revoked"],
  ]) {
    const out=await verify(overrides);
    assert.deepEqual([out.chainStatus,out.revocationStatus,out.trusted],[path,rev,false]);
  }
  for (const overrides of [{trustAnchors:[]},{validationTime:undefined},{validationTime:"20260229000000Z"},
    {crls:[Uint8Array.of(1)]},{trustAnchors:[v.leaf]},{crls:Array(33).fill(v.issuerList)}])
    await assert.rejects(async()=>verify(overrides));
  await pdf.open(v.assemble("wrongUsage"));
  assert.equal((await verify()).chainStatus,"wrong-usage");
  await pdf.open(v.assemble("stamp"));
  const stamp=await verify();
  assert.deepEqual([stamp.trusted,stamp.timestampUtc,stamp.digestBits,stamp.imprintBits,stamp.ecBits],
    [true,"20260501230046.125Z",512,256,384]);
  assert.equal((await pdf.verifySignature(0)).trusted,undefined);
  await pdf.open(v.assemble("stampWeakUsage"));
  const invalid=await verify();
  assert.deepEqual([invalid.status,invalid.chainChecked,invalid.timestampUtc,invalid.trusted],
    ["invalid-signature",false,undefined,false]);
}
async function checkLargeFlate(pdf) {
  // Crossing the decoder's history window must not move RGB channels or
  // discard the last partial box. A range read exercises Asyncify as well.
  const width=8193,height=9;
  const raw=Buffer.alloc(width*height*3);
  for(let i=0;i<width*height;i++) {
    raw[3*i]=i%width===width-1 ? 240 : 16;
    raw[3*i+1]=i>=width*8 ? 200 : 80;
    raw[3*i+2]=32;
  }
  const ops="q 1025 0 0 2 0 0 cm /I Do Q";
  const compressed=deflateSync(raw).toString("latin1");
  const bytes=pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1025 2] /Contents 4 0 R "+
      "/Resources << /XObject << /I 5 0 R >> >> >>",
    `<< /Length ${ops.length} >>\nstream\n${ops}\nendstream`,
    `<< /Type /XObject /Subtype /Image /Width ${width} /Height ${height} /ColorSpace /DeviceRGB `+
      `/BitsPerComponent 8 /Filter /FlateDecode /Length ${compressed.length} >>\nstream\n${compressed}\nendstream`,
  ]);
  await pdf.openUrl("https://example.invalid/large.pdf",{chunkSize:101,fetch:(_,init)=>{
    const [,a,b]=/^bytes=(\d+)-(\d+)$/.exec(init.headers.Range);
    const end=Math.min(Number(b),bytes.length-1);
    return new Response(bytes.slice(Number(a),end+1),{status:206,
      headers:{"Content-Range":`bytes ${a}-${end}/${bytes.length}`}});
  }});
  const out=await pdf.render(0,1025);
  assert.equal(out.height,2);
  assert.deepEqual([...out.rgba.slice(0,4)],[16,80,32,255]);
  assert.deepEqual([...out.rgba.slice(-4)],[240,200,32,255]);

  // A wide image has a different source grid at thumbnail and tile
  // resolution. A successful tile must not make the full page eligible.
  const stripes=Buffer.from([16,16,16,16,240,240,240,240]);
  const plane=deflateSync(Buffer.alloc(10240*4096,stripes),{level:1}).toString("latin1");
  const draw="q 2560 0 0 1024 0 0 cm /I Do Q";
  await pdf.open(pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 2560 1024] /Contents 4 0 R "+
      "/Resources << /XObject << /I 5 0 R >> >> >>",
    `<< /Length ${draw.length} >>\nstream\n${draw}\nendstream`,
    "<< /Type /XObject /Subtype /Image /Width 10240 /Height 4096 /ColorSpace /DeviceGray "+
      `/BitsPerComponent 8 /Filter /FlateDecode /Length ${plane.length} >>\nstream\n${plane}\nendstream`,
  ]));
  const preview=await pdf.render(0,640);
  assert.ok(preview.rgba.every((v,i)=>v===(i%4===3 ? 255 : 128)));
  for(const x of [0,2529]) {
    const tile=await pdf.renderTile(0,{x,y:1019,w:31,h:5,scale:1});
    assert.equal(tile.rgba.length,31*5*4);
    assert.ok(tile.rgba.every((v,i)=>v===(i%4===3 ? 255 : (x+(i>>2)%31)%2 ? 240 : 16)));
  }
  await assert.rejects(async()=>pdf.render(0,2560),/image exceeds display or source limits/i);
  assert.deepEqual((await pdf.render(0,640)).rgba,preview.rgba);
}
async function checkCMaps(pdf) {
  // No /ToUnicode. Exercise the four Adobe collections and inverse Uni* maps.
  for (const [encoding,code,text] of [
    ["GBK-EUC-H","D6D0","中"],["ETen-B5-H","B0EA","國"],
    ["90ms-RKSJ-H","82A0","あ"],["KSCms-UHC-H","C7D1","한"],
    ["UniGB-UTF16-H","7532","甲"],["UniJIS-UTF16-V","65E5","日"],
  ]) {
    const bytes=singlePage(`/Resources << /Font << /F << /Type /Font /Subtype /Type0 /Encoding /${encoding} `+
      "/DescendantFonts [<< /Subtype /CIDFontType2 >>] >> >> >>",`BT /F 12 Tf 10 30 Td <${code}> Tj ET`);
    if (encoding==="GBK-EUC-H") {
      await pdf.openUrl("https://example.invalid/cjk.pdf",{chunkSize:97,fetch:(_,init)=>{
        const [,a,b]=/^bytes=(\d+)-(\d+)$/.exec(init.headers.Range);
        const end=Math.min(+b,bytes.length-1);
        return new Response(bytes.slice(+a,end+1),{status:206,
          headers:{"Content-Range":`bytes ${a}-${end}/${bytes.length}`}});
      }});
      assert.ok(pdf.streamStats().chunksFetched>1);
    } else await pdf.open(bytes);
    assert.equal(await pdf.text(0),text,encoding);
  }
}
async function snapshots(create) {
  const pdf=await create();
  try {
    await pdf.open(taggedForm());
    const layer=await pdf.textLayer(0);
    const items=await pdf.structure();
    if (!layer.readingOrder.length) {
      assert.ok(!process.argv.includes("--require-reader-pro"),"Rebuild the reader snapshots");
      assert.deepEqual(layer.mcids,[]);
      assert.deepEqual(items[0].mcids,[]);
      assert.equal((await pdf.textLayer(0,{rtl:true})).text,layer.text);
      return "legacy";
    }
    assert.ok(!process.argv.includes("--expect-legacy-snapshots"));
    assert.equal((await pdf.pageInfo(0)).label,"Vol-iv");
    assert.deepEqual(items.map(i=>[i.role,i.parent]),[["P",null],["Span",0]]);
    assert.deepEqual(items[0].mcids,[{mcid:0,stream:0,page:0},{mcid:7,stream:0,page:0}]);
    assert.deepEqual(items[1].mcids,[{mcid:2,stream:0,page:0}]);
    assert.deepEqual(layer.mcids.map(r=>[r.mcid,r.stream,r.text,r.start,r.end]),
      [[0,0,"R1",6,8],[2,0,"Lé",8,11],[7,0,"R2",12,14]]);
    assert.deepEqual(layer.words.map(w=>w.text),["Title","R1","Lé","R2","L2","1"]);
    const ordered=s=>s.readingOrder.map(i=>s.words[i.word].text);
    assert.deepEqual(ordered(layer),["Title","Lé","L2","R1","R2","1"]);
    assert.deepEqual(layer.readingOrder.map(i=>i.column),[null,0,0,1,1,null]);
    assert.deepEqual(layer.readingOrder.map(i=>i.line),[0,1,2,3,4,5]);
    assert.equal(layer.readingText,"Title\n\nLé\nL2\n\nR1\nR2\n\n1");
    assert.equal((await pdf.textLayer(0,{bidi:true})).readingText,layer.readingText);
    assert.deepEqual(ordered(await pdf.textLayer(0,{rtl:true})),["Title","R1","R2","Lé","L2","1"]);
    assert.deepEqual(ordered(await pdf.textLayer(0,{yDown:true})),["1","L2","Lé","R2","R1","Title"]);
    assert.equal(await pdf.text(0),layer.text);
    const value="one two three";
    const written=await pdf.setFormField("notes",value);
    const appearance=new TextDecoder().decode(written);
    for (const row of ["6F6E65","74776F","7468726565"]) assert.ok(appearance.includes("<"+row+"> Tj ET"));
    await pdf.setFormField("city","Custom");
    const latest=await pdf.save();
    await pdf.open(latest);
    assert.deepEqual((await pdf.formFields(0)).map(f=>f.values),[[value],["Custom"]]);
    await assert.rejects(async()=>pdf.setFormField("city",["one","two"]));
    assert.deepEqual(await pdf.save(),latest);
    await pdf.setFormField("city","A");
    assert.deepEqual((await pdf.formFields(0))[1].values,["A"]);
    assert.equal((await pdf.pageInfo(0)).label,"Vol-iv");
    assert.deepEqual((await pdf.textLayer(0)).mcids,layer.mcids);
    await checkFragmentText(pdf);
    return "enriched";
  } finally { await pdf.destroy(); }
}
async function checkFragmentText(pdf) {
  const page="/Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+xnsh14 "+
    "/FirstChar 1 /LastChar 75 /Widths ["+"500 ".repeat(75)+"] "+
    "/Encoding << /Differences [9 /char09 13 /char0d 16 /char10 64 /char40 73 /char49 75 /char4b] >> >> "+
    "/G << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>";
  const show=(x,y,code)=>`1 0 0 1 ${x} ${y} Tm <${code}> Tj `;
  const word=show(5,33,"10")+show(5,30,"49")+show(10,33,"09")+show(10,30,"4b")+
    show(15,34,"0d")+show(15,30,"40");
  await pdf.open(singlePage(page,"BT 3 Tr /F 10 Tf /P << /MCID 7 >> BDC /Span << /MCID 8 >> BDC "+
    word+"EMC /G 10 Tf /Span << /MCID 9 >> BDC "+show(50,30,"58")+"EMC EMC ET"));
  const layer=await pdf.textLayer(0);
  assert.deepEqual(layer.spans.map(r=>r.text),["أ","ن","ت","X"]);
  assert.deepEqual(layer.spans.map(r=>r.quad[0]),[15,10,5,50]);
  assert.deepEqual(layer.mcids.map(r=>r.text),[layer.text,"أنت","X"]);
  assert.equal(layer.text,"أنتX");
  assert.deepEqual(layer.mcids.map(r=>[r.start,r.end]),[[0,7],[0,6],[6,7]]);
  assert.ok(layer.spans.every(s=>s.flags===2));
  await pdf.open(singlePage(page,"BT 3 Tr /F 10 Tf /P << /MCID 3 >> BDC "+
    show(5,33,"10")+"EMC /P << /MCID 4 >> BDC "+show(5,30,"49")+"EMC ET"));
  assert.deepEqual((await pdf.textLayer(0)).mcids.map(r=>r.text),["�","�"]);
  const unicode="/Resources << /Font << /F << /Type /Font /Subtype /Type0 /Encoding /UniGB-UTF16-H "+
    "/DescendantFonts [<< /Subtype /CIDFontType2 /DW 1000 >>] >> >> >>";
  const mixed=["0041","0031","0032","05D1","05D0","0042"];
  await pdf.open(singlePage(unicode,"BT /F 10 Tf "+
    mixed.map((c,i)=>show(10+18*i,30,c)).join("")+"ET"));
  const plain=await pdf.textLayer(0);
  const ordered=await pdf.textLayer(0,{bidi:true});
  assert.equal(ordered.text,plain.text);
  assert.deepEqual(ordered.spans,plain.spans);
  assert.equal(plain.readingText,"A 1 2 ב א B");
  assert.equal(ordered.readingText,"A א ב 1 2 B");
  await pdf.open(singlePage(unicode,"BT /F 10 Tf "+show(10,30,"4E2D")+show(28,30,"6587")+show(46,30,"3002")+"ET"));
  assert.equal((await pdf.textLayer(0,{bidi:true})).readingText,"中文。");
}
const collection=readFileSync(new URL("./fixtures/fonts/collection.ttc",import.meta.url));
for (const create of [createPDFEngine,createPDFWorkerEngine]) {
  await assert.rejects(create({fallback:[{data:collection,faceIndex:-1}]}),/face index/);
  await assert.rejects(create({fallback:[{data:collection,faceIndex:500}]}));
  const faces=await create({fallback:[font,{data:collection,faceIndex:1}]});
  try {
    assert.equal(await faces.open(data),1);
    assert.equal(await faces.text(0),"Hello EXReader");
  } finally { await faces.destroy(); }
  const pdf=await create({fallback:font});
  try {
    assert.equal(await pdf.open(data),1);
    assert.equal(pdf.pageCount,1);
    assert.equal(await pdf.text(0),"Hello EXReader");
    const first=await pdf.render(0,320);
    assert.equal(first.width,320);
    assert.equal(first.height,200);
    assert.equal(first.rgba.length,256000);
    const saved=first.rgba.slice();
    await assert.rejects(async()=>pdf.render(0,NaN));
    await assert.rejects(async()=>pdf.text(-1));
    await assert.rejects(async()=>pdf.renderTile(0,{x:-1,y:0,w:1,h:1,scale:8}));
    await assert.rejects(async()=>pdf.open(data,{password:"x".repeat(1025)}));
    if (pdf.extended) {
      await checkFallback(create,pdf);
      await checkDisplayProfile(pdf);
      await checkScannedPage(pdf);
      await checkLargeFlate(pdf);
      await checkAuthenticated(pdf);
      await checkLayers(pdf,false);
      await checkLayers(pdf);
      await checkSignatures(pdf);
      await checkDynamicForms(pdf,true); // fallback.ttf deliberately has no digits
      const digits=readFileSync(new URL("./fixtures/fonts/combine.ttf",import.meta.url));
      const forms=await create({fallback:digits});
      try { await checkDynamicForms(forms); } finally { await forms.destroy(); }
      if (create===createPDFEngine) {
        const pool=await createPDFWorkerPool({workers:2,fallback:[font,font]});
        try { await checkLayers(pool); await checkSignatures(pool); await checkDynamicForms(pool); } finally { await pool.destroy(); }
      }
      await checkCMaps(pdf);
      await pdf.open(data);
      console.log(create.name,"snapshots",await snapshots(create));
      const info=await pdf.pageInfo(0);
      assert.deepEqual([info.width,info.height],[160,100]);
      const layer=await pdf.textLayer(0);
      assert.equal(layer.text,"Hello EXReader");
      assert.deepEqual(layer.words.map(w=>w.text),["Hello","EXReader"]);
      assert.ok(layer.spans.every(s=>s.quad.length===8));
      await pdf.open(readFileSync(new URL("../showcase/samples/atlas.pdf",import.meta.url)));
      const positioned=await pdf.textLayer(0);
      assert.equal(positioned.text,await pdf.text(0));
      const bytes=new TextEncoder().encode(positioned.text),decoder=new TextDecoder();
      let end=0,gaps="";
      for(const span of positioned.spans) {
        assert.equal(decoder.decode(bytes.subarray(span.start,span.end)),span.text);
        if(span.start>end) gaps+=decoder.decode(bytes.subarray(end,span.start));
        end=span.end;
      }
      assert.equal(gaps," \n\n ");
      await pdf.open(fixture("links"));
      const links=await pdf.links(0);
      assert.deepEqual(links.map(x=>x.uri??x.page),["https://example.org/",0,0]);
      assert.equal((await pdf.outline())[0].title,"Home");
      assert.equal((await pdf.structure())[0].alt,"Red and blue rectangles");
      const full=await pdf.render(0,320), tile=await pdf.renderTile(0,{x:12,y:49,w:43,h:32,scale:2});
      for(let y=0;y<32;y++) {
        const pos=((49+y)*320+12)*4;
        assert.deepEqual(tile.rgba.slice(y*172,(y+1)*172),full.rgba.slice(pos,pos+172));
      }
      await pdf.open(fixture("form"));
      await assert.rejects(async()=>pdf.setFormField("name","too many letters in this value"));
      assert.equal((await pdf.formFields(0))[0].values[0],"Oscar");
      const updated=await pdf.setFormField("name","AVa");
      assert.deepEqual(await pdf.save(),updated);
      assert.equal((await pdf.formFields(0))[0].values[0],"AVa");
    } else {
      assert.ok(!process.argv.includes("--require-extended") && !process.argv.includes("--require-reader-pro"),"Rebuild the WASM pair first");
      await assert.rejects(async()=>pdf.pageInfo(0),/rebuilding/);
    }
    await pdf.close();
    assert.equal(pdf.pageCount,0);
    assert.deepEqual(data,original);
    assert.deepEqual(first.rgba,saved);
    console.log(create.name, "passed", {extended:pdf.extended});
  } finally { await pdf.destroy(); }
}
