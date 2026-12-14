// SPDX-License-Identifier: MIT
// Supply identical bytes to the Node tests and the two headless browsers.
import {readFileSync} from "node:fs";
import {deflateSync} from "node:zlib";

// Treat strings as single-byte data, including compressed streams.
export function pdfBytes(objects) {
  let bytes="%PDF-1.7\n",xref="xref\n0 "+(objects.length+1)+"\n0000000000 65535 f \n";
  for (const [i,value] of objects.entries()) {
    xref+=String(bytes.length).padStart(10,"0")+" 00000 n \n";
    bytes+=(i+1)+" 0 obj\n"+value+"\nendobj\n";
  }
  return Uint8Array.from(Buffer.from(bytes+xref+"trailer\n<< /Root 1 0 R /Size "+(objects.length+1)+
    " >>\nstartxref\n"+bytes.length+"\n%%EOF\n","latin1"));
}

export function layerBytes(expression=true) {
  const content="1 0 0 rg 0 0 32 16 re f /OC /A BDC /Span BMC 0 0 1 rg 0 0 16 16 re f EMC EMC /X Do";
  const form="0 1 0 rg 16 0 16 16 re f";
  return pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] "+
      "/D << /BaseState /OFF /ON [6 0 R] /Locked [6 0 R] >> >> /AcroForm << /Fields [8 0 R] >> >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 16] /Contents 4 0 R "+
      "/Resources << /Properties << /A 5 0 R >> /XObject << /X 7 0 R >> >> >>",
    `<< /Length ${content.length} >>\nstream\n${content}\nendstream`,
    "<< /Type /OCG /Name (Blue) >>",
    "<< /Type /OCG /Name (Locked) >>",
    `<< /Type /XObject /Subtype /Form /BBox [0 0 32 16] /OC ${expression ? 9 : 5} 0 R /Resources << >> /Length ${form.length} >>\nstream\n${form}\nendstream`,
    "<< /FT /Sig /T (Unsigned) >>",
    "<< /Type /OCMD /P /AllOff /OCGs [6 0 R] /VE [/And 6 0 R [/Not [/Not 5 0 R]]] >>"
  ]);
}

export function radioLayers() {
  const paint="0 1 0 rg 0 0 32 16 re f";
  return pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R 7 0 R 8 0 R] "+
      "/D << /BaseState /OFF /ON [5 0 R 8 0 R] /Locked [8 0 R] /RBGroups [[5 0 R 6 0 R 7 0 R] [7 0 R 8 0 R]] >> >> >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 16] /Annots [9 0 R 10 0 R] >>",
    "<< /Type /OCMD /VE [/And [/Not 5 0 R] 6 0 R] /P /AllOn /OCGs 5 0 R >>",
    ...["First","Second","Blocked","Locked"].map(name=>"<< /Type /OCG /Name ("+name+") >>"),
    "<< /Subtype /Link /Rect [0 0 32 16] /Border [0 0 0] /OC 5 0 R /A << /S /URI /URI (https://example.org/) >> >>",
    "<< /Subtype /Square /Rect [0 0 32 16] /OC 4 0 R /AP << /N 11 0 R >> >>",
    "<< /Type /XObject /Subtype /Form /BBox [0 0 32 16] /Resources <<>> /Length "+paint.length+" >>\nstream\n"+paint+"\nendstream",
  ]);
}

export function dynamicForms() {
  const xfa="<xfa:datasets xmlns:xfa='http://www.xfa.org/schema/xfa-data/1.0/'><xfa:data>"+
    "<invoice><row><amount>10</amount></row><row><amount/></row></invoice></xfa:data></xfa:datasets>";
  const data=deflateSync(xfa).toString("latin1");
  const pages="<< /Type /Pages /Count 1 /Kids [3 0 R] >>";
  const page="<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 60] ";
  const bytes=pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] /XFA [(datasets) 4 0 R] >> >>",
    pages,page+">>",
    "<< /Filter /FlateDecode /Length "+data.length+" >>\nstream\n"+data+"\nendstream",
  ]);
  const widget="/FT /Tx /Type /Annot /Subtype /Widget ";
  const calc=pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R 6 0 R] /CO [6 0 R] >> >>",
    pages,page+"/Annots [4 0 R 5 0 R 6 0 R] >>",
    "<< "+widget+"/T (units) /V (3) /Rect [0 0 90 25] /AA << /V << /S /JavaScript "+
        "/JS (AFRange_Validate\\(true, 1, true, 10\\);) >> >> >>",
    "<< "+widget+"/T (rate) /V (2) /Rect [100 0 190 25] >>",
    "<< "+widget+"/T (total) /V (6) /Ff 1 /Rect [200 0 290 25] /AA << /C << /S /JavaScript "+
        "/JS (AFSimple_Calculate\\(\"PRD\",new Array\\(\"units\",\"rate\"\\)\\);) >> >> >>",
  ]);
  return {bytes,calc};
}

export function invoiceXfa({formula="Sum(row[*].total)",xdp=false}={}) {
  const template="<template xmlns='http://www.xfa.org/schema/xfa-template/3.3/'>"+
    "<subform name='invoice' layout='tb' w='3in'><pageSet><pageArea name='sheet'>"+
    "<medium short='3in' long='2in'/><contentArea w='3in' h='2in'/></pageArea></pageSet>"+
    "<subform name='row' layout='row' h='24pt'><occur min='1' max='-1'/>"+
    "<field name='qty' w='36pt' h='24pt'><ui><numericEdit/></ui><validate nullTest='error'/>"+
    "<caption><value><text>Quantity</text></value></caption></field>"+
    "<field name='price' w='1in' h='24pt'><ui><numericEdit/></ui></field>"+
    "<field name='total' w='108pt' h='24pt'><ui><numericEdit/></ui>"+
    "<calculate><script contentType='application/x-formcalc'>Round(qty * price,2)</script></calculate></field></subform>"+
    "<field name='sum' w='216pt' h='24pt'><ui><numericEdit/></ui>"+
    "<calculate><script>"+formula+"</script></calculate></field>"+
    "<field name='note' w='216pt' h='24pt'><ui><textEdit multiLine='1'/></ui><value><text maxChars='4'/></value></field>"+
    "<field name='paid' w='24pt' h='24pt'><ui><checkButton/></ui><items><text>Y</text><text>N</text></items></field>"+
    "<field name='internal' presence='hidden'><value><text>not editable</text></value><bind match='none'/></field>"+
    "</subform></template>";
  const data="<xfa:datasets xmlns:xfa='http://www.xfa.org/schema/xfa-data/1.0/'><xfa:data><invoice>"+
    "<row><qty>2</qty><price>1.5</price><total/></row><row><qty>3</qty><price>4.5</price><total/></row>"+
    "<sum>0</sum><note>test</note><paid>N</paid></invoice></xfa:data></xfa:datasets>";
  const stream=xml=>"<< /Length "+xml.length+" >>\nstream\n"+xml+"\nendstream";
  const combined="<xdp:xdp xmlns:xdp='http://ns.adobe.com/xdp/'>"+template+data+"</xdp:xdp>";
  return pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R /NeedsRendering true /AcroForm 4 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 216 144] >>",
    "<< /Fields [] /XFA "+(xdp ? "5 0 R" : "[(template) 5 0 R (datasets) 6 0 R]")+" >>",
    ...(xdp ? [stream(combined)] : [stream(template),stream(data)]),
  ]);
}

export function signatureVectors() {
  const fixture=JSON.parse(readFileSync(new URL("./fixtures/pdf-signature-cases.json",import.meta.url)));
  const {prefix,suffix,capacity,signatures,certificateSha256}=fixture;
  const assemble=(key,left=prefix)=>{
    const cms=Buffer.from(signatures[key],"base64").toString("hex").padEnd(capacity*2,"0");
    return Uint8Array.from(Buffer.from(left+"<"+cms+">"+suffix));
  };
  return {prefix,signatures,certificateSha256,assemble};
}

export function trustVectors() {
  const fixture=JSON.parse(readFileSync(new URL("./fixtures/pdf-trust-cases.json",import.meta.url)));
  const {prefix,timestampPrefix,suffix,capacity,signatures}=fixture;
  const entries=Object.fromEntries(Object.entries(fixture.public).map(([name,v])=>
    [name,Uint8Array.from(Buffer.from(v,"base64"))]));
  const assemble=key=>{
    const left=key.startsWith("stamp") ? timestampPrefix : prefix;
    const cms=Buffer.from(signatures[key],"base64").toString("hex").padEnd(capacity*2,"0");
    return Uint8Array.from(Buffer.from(left+"<"+cms+">"+suffix));
  };
  return {assemble,...entries};
}
