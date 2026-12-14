#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Only hashes and counts leave this process. The original files remain read-only.
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {join} from "node:path";
import {createPDFEngine} from "../../wasm/pdf.mjs";

const work=process.argv[2];
const catalog=process.argv[3]==="--catalog";
const plan=JSON.parse(readFileSync(0));
const engine=await createPDFEngine();
const results=[];
try {
  for(const {sha256,pages,id} of plan) {
    if(!/^[a-f0-9]{64}$/.test(sha256)) throw new Error("Bad input digest");
    const bytes=readFileSync(join(work,"corpus",sha256+".pdf"));
    if(createHash("sha256").update(bytes).digest("hex")!==sha256) throw new Error(id);
    if(await engine.open(bytes)!==pages) throw new Error(id+" page count changed");
    try {
      if(catalog) {
        const counts=[];
        let layers;
        for(const method of ["ocgs","signatures","xfaFields"]) {
          const items=await engine[method]();
          counts.push(items.length);
          if(method==="ocgs") {
            const pairs=items.map(x=>[x.objectNumber,x.name ?? ""]).sort((a,b)=>a[0]-b[0]);
            layers=createHash("sha256").update(JSON.stringify(pairs)).digest("hex");
          }
          if(method==="signatures") for(let i=0;i<items.length;i++) {
            assert.equal(items[i].hasValue,false);
            assert.equal((await engine.verifySignature(i)).status,"unsigned");
          }
        }
        results.push([id,...counts,layers]);
        continue;
      }
      const values=await engine.xfaFields();
      const digest=createHash("sha256"),size=Buffer.alloc(4);
      for(const item of values) {
        for(const text of [item.path,item.value]) {
          const data=Buffer.from(text,"utf-8");
          size.writeUInt32LE(data.length);
          digest.update(size).update(data);
        }
      }
      results.push({id,count:values.length,sha256:digest.digest("hex")});
    } finally { await engine.close(); }
  }
} finally { await engine.destroy(); }
process.stdout.write(JSON.stringify(results));
