// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {join} from "node:path";
import {createPDFEngine, createPDFWorkerEngine} from "../../wasm/pdf.mjs";

const documents=JSON.parse(readFileSync(0));
for(const create of [createPDFEngine,createPDFWorkerEngine]) {
  const reader=await create();
  try {
    async function verify(data,ranges,expected,item) {
      await reader.open(data);
      const entries=await reader.signatures();
      const indices=entries.flatMap((s,i)=>s.hasValue && String(s.byteRange)===String(ranges) ? [i] : []);
      assert.equal(indices.length,1);
      const result=await reader.verifySignature(indices[0]);
      assert.equal(result.status,expected);
      assert.equal(result.integrityValid,expected==="valid");
      assert.equal(result.chainChecked,false);
      if (item.timestamp_utc && expected==="valid") {
        assert.deepEqual([result.ecBits,result.imprintBits,result.digestBits,result.timestampUtc],
          [item.ec_bits,item.imprint_bits,item.digest_bits,item.timestamp_utc]);
      } else assert.equal(result.timestampUtc,undefined);
    }
    for(const doc of documents) {
      assert.match(doc.name,/^[a-z0-9-]+\.pdf$/);
      const bytes=Uint8Array.from(readFileSync(join(process.argv[2],doc.name)));
      assert.equal(createHash("sha256").update(bytes).digest("hex"),doc.sha256);
      for(const item of doc.signatures) {
        const ranges=item.byte_range;
        await verify(bytes,ranges,item.current,item);
        const revision=bytes.slice(0,ranges[2]+ranges[3]);
        await verify(revision,ranges,item.revision,item);
        revision[7]=revision[7]===53 ? 54 : 53;
        await verify(revision,ranges,item.changed,item);
      }
    }
  } finally { await reader.destroy(); }
}
