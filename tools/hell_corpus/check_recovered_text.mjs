// SPDX-License-Identifier: MIT
// Replay only files with changed raw UTF-8 digests. No page text is exported.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {join} from "node:path";
import {fileURLToPath} from "node:url";
import {createPDFEngine} from "../../wasm/pdf.mjs";

const [work, ...paths]=process.argv.slice(2);
if (!work || paths.length!==6)
  throw new Error("Pass the corpus work directory and the six additional reference font paths in audit order");
const root=fileURLToPath(new URL("../../",import.meta.url));
const sha=data=>createHash("sha256").update(data).digest("hex");
const old=execFileSync("git",["show","228de36d8:wasm/exreader.wasm"],{cwd:root,maxBuffer:4*1024*1024});
const current=readFileSync(join(root,"wasm","exreader.wasm"));
const faces=[join(work,"node/build/pdfjs/standard_fonts/LiberationSans-Regular.ttf"),...paths]
  .map((p,i)=>({data:readFileSync(p),faceIndex:i===3 ? 1 : 0}));
function audit(stage) {
  const rows=[];
  for (const cohort of ["first","second"]) {
    const source=new URL(`wild/unicode/${cohort}-${stage}.json`,import.meta.url);
    const data=JSON.parse(readFileSync(source));
    assert.deepEqual(data.supplied_faces,faces.slice(0,data.supplied_faces.length)
      .map(f=>({index:f.faceIndex,sha256:sha(f.data)})));
    rows.push(...data.documents);
  }
  return rows;
}
function sample(engine,bytes,expected) {
  const hash=createHash("sha256"),words=[];
  assert.equal(engine.open(bytes),expected.pages);
  try {
    for (let p=0;p<expected.pages;p++) {
      const value=engine.text(p),length=Buffer.alloc(4);
      length.writeUInt32LE(Buffer.byteLength(value));
      hash.update(length).update(value);
      words.push(value);
    }
    assert.equal(hash.digest("hex"),expected.text_sha256,expected.id);
    return words;
  } finally {engine.close();}
}
for (const [base,stage,n] of [["repaired","compose",1],["variants","compose-five",5],["variants","compose-seven",7]]) {
  const previous=audit(base),next=audit(stage);
  const before=await createPDFEngine({wasmBinary:old,fallback:faces.slice(0,Math.min(n,5))});
  const after=await createPDFEngine({wasmBinary:current,fallback:faces.slice(0,n)});
  let changed=0,pages=0;
  try {
    for (const [i,row] of next.entries()) {
      assert.equal(row.sha256,previous[i].sha256);
      if (row.text_sha256===previous[i].text_sha256) continue;
      const bytes=readFileSync(join(work,"corpus",row.sha256+".pdf"));
      assert.equal(sha(bytes),row.sha256);
      const a=sample(before,bytes,previous[i]),b=sample(after,bytes,row);
      changed++;
      for (let j=0;j<a.length;j++) if (a[j]!==b[j]) {
        const id=row.id+" page "+(j+1);
        assert.match(a[j],/[\ufffd\0]/,id);
        // Separators between a stem and its overlaid marks may disappear.
        // Preserve every run of known non-whitespace text in order.
        const result=b[j].replace(/\s/g,"");
        let pos=0;
        for (const piece of a[j].replace(/\s/g,"").split(/[\ufffd\0]+/)) {
          const found=result.indexOf(piece,pos);
          assert.ok(found>=0,id);
          pos=found+piece.length;
        }
        pages++;
      }
    }
  } finally {before.destroy();after.destroy();}
  console.log(stage, {changed,pages});
}
