// SPDX-License-Identifier: MIT
import { createPDFEngine } from "./pdf.mjs";
const port = typeof self === "undefined" ? (await import("node:worker_threads")).parentPort : self;
let engine;
async function receive({id,method,args}) {
  try {
    let value;
    if (method==="init") {
      if (engine) throw new Error("Worker already initialized");
      engine=await createPDFEngine(args[0]);
      value=engine.extended;
    } else {
      if (!Object.hasOwn(engine,method) || typeof engine[method]!=="function") throw new Error("Unknown PDF method");
      value=engine[method](...args);
    }
    const bytes=value?.rgba ?? value;
    const transfers=ArrayBuffer.isView(bytes) ? [bytes.buffer] : [];
    port.postMessage({id,value,pages:engine.pageCount},transfers);
  } catch(e) {
    port.postMessage({id,error:String(e.message ?? e),pages:engine?.pageCount ?? 0});
  }
}
if (port.on) port.on("message",receive);
else port.onmessage=e=>receive(e.data);
