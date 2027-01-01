// SPDX-License-Identifier: MIT
// Offline diagnostic for the actual shipped module. No build or package writes.
import { readFileSync } from "node:fs";
import { basename } from "node:path";
import { fileURLToPath } from "node:url";
import { sdkEntry } from "../scratch.mjs";
import { brotliCompressSync, gzipSync } from "node:zlib";

function sectionSizes(bytes) {
  if (!WebAssembly.validate(bytes)) throw new Error("Invalid WebAssembly module");
  let offset = 8;
  function u32() {
    let value = 0;
    for (let shift = 0; shift <= 28 && offset < bytes.length; shift += 7) {
      const byte = bytes[offset++];
      value += (byte & 127) * (2 ** shift);
      if (!(byte & 128)) return value;
    }
    throw new Error("Invalid unsigned LEB128");
  }

  let code = 0, data = 0, functions = 0, repeatedBodyBytes = 0;
  const seen = new Set();
  while (offset < bytes.length) {
    const id = bytes[offset++];
    const length = u32();
    const end = offset + length;
    if (id === 11) data = length;
    if (id === 10) {
      code = length;
      functions = u32();
      for (let i = 0; i < functions; i++) {
        const size = u32();
        // Byte identity alone does not prove interchangeable signatures,
        // function addresses or references. This is a diagnostic only.
        const body = bytes.toString("base64", offset, offset + size);
        if (seen.has(body)) repeatedBodyBytes += size;
        else seen.add(body);
        offset += size;
      }
      if (offset !== end) throw new Error("Unexpected code section length");
    }
    offset = end;
  }
  return {code, data, other: bytes.length - code - data, functions, repeatedBodyBytes};
}

const files = process.argv.slice(2);
if (!files.length) files.push(fileURLToPath(new URL("./pkg/exreader_bg.wasm", sdkEntry)));
for (const path of files) {
  const bytes = readFileSync(path);
  // Match the full reader suite's compression settings.
  console.log(JSON.stringify({
    module: basename(path), raw: bytes.length, ...sectionSizes(bytes),
    gzip: gzipSync(bytes, {level: 9}).length,
    brotli: brotliCompressSync(bytes).length,
  }));
}
