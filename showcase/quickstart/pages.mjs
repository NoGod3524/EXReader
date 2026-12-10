import { readFile } from "node:fs/promises";
import { createPDFEngine } from "../../wasm/pdf.mjs";

const engine = await createPDFEngine();
try {
  const pdf = await readFile(process.argv[2] || new URL("../samples/shs.pdf", import.meta.url));
  engine.open(pdf);
  console.log(engine.pageCount + " pages");
  console.log(engine.text(0).slice(0, 160));
} finally {
  engine.destroy();
}
