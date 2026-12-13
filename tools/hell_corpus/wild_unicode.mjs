// SPDX-License-Identifier: MIT
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import {join} from "node:path";
import {createPDFEngine} from "../../wasm/pdf.mjs";

const [manifest, work, supplied = "[]"] = process.argv.slice(2);
const inputs = JSON.parse(supplied);
const fallback = inputs.length
  ? inputs.map(([path, faceIndex]) => ({data: readFileSync(path), faceIndex}))
  : readFileSync(join(work, "node/build/pdfjs/standard_fonts/LiberationSans-Regular.ttf"));
const reader = await createPDFEngine({fallback});
const hashes = [];
try {
  for (const row of JSON.parse(readFileSync(manifest)).documents) {
    const data = readFileSync(join(work, "corpus", row.sha256 + ".pdf"));
    if (createHash("sha256").update(data).digest("hex") !== row.sha256) throw Error(row.id);
    if (reader.open(data) !== row.pages) throw Error("Page count changed in " + row.id);
    try {
      const digest = createHash("sha256");
      const length = Buffer.alloc(4);
      for (let page = 0; page < row.pages; page++) {
        const bytes = Buffer.from(reader.text(page));
        length.writeUInt32LE(bytes.length);
        digest.update(length).update(bytes);
      }
      hashes.push(digest.digest("hex"));
    } finally {
      reader.close();
    }
  }
} finally {
  reader.destroy();
}
console.log(JSON.stringify(hashes));
