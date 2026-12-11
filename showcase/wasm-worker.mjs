import { createPDFEngine } from "./wasm/pdf.mjs";

let engine;
self.onmessage = async ({ data }) => {
  try {
    if (data.op === "init") {
      const resp = await fetch("./pdfjs/standard_fonts/LiberationSans-Regular.ttf");
      if (!resp.ok) throw new Error("Could not load the PDF fallback font");
      engine = await createPDFEngine({ fallback: new Uint8Array(await resp.arrayBuffer()) });
      self.postMessage({ ready: true });
    } else if (data.op === "race") {
      const start = performance.now();
      const pages = engine.open(data.bytes);
      const open_ms = performance.now() - start;
      if (!pages || pages > 10000) throw new Error("The in-memory reader accepts 1 to 10,000 pages");
      const page_ms = [],
        dimensions = [];
      for (let i = 0; i < pages; i++) {
        const t = performance.now();
        const image = engine.render(i, 640);
        page_ms.push(performance.now() - t);
        dimensions.push([image.width, image.height]);
      }
      self.postMessage({
        pages,
        open_ms,
        first_ms: page_ms[0],
        deck_ms: page_ms.reduce((a, b) => a + b, 0),
        page_ms,
        dimensions,
      });
    } else if (data.op === "preview") {
      engine.open(data.bytes);
      const image = engine.render(data.index, 640);
      self.postMessage(image, [image.rgba.buffer]);
    } else if (data.op === "text") {
      self.postMessage({ text: engine.text(data.index) });
    }
  } catch (error) {
    self.postMessage({ error: error.message });
  }
};
