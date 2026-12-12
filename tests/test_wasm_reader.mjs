// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createPDFEngine, createPDFWorkerEngine } from "../wasm/pdf.mjs";

const fixture = name => new Uint8Array(readFileSync(new URL("./fixtures/pdf-reader-"+name+".pdf",import.meta.url)));
const font = readFileSync(new URL("./fixtures/fonts/fallback.ttf",import.meta.url));
const data = fixture("text");
const original = data.slice();
for (const create of [createPDFEngine,createPDFWorkerEngine]) {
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
      assert.ok(!process.argv.includes("--require-extended"),"Rebuild the WASM pair first");
      await assert.rejects(async()=>pdf.pageInfo(0),/rebuilding/);
    }
    await pdf.close();
    assert.equal(pdf.pageCount,0);
    assert.deepEqual(data,original);
    assert.deepEqual(first.rgba,saved);
    console.log(create.name, "passed", {extended:pdf.extended});
  } finally { await pdf.destroy(); }
}
