// SPDX-License-Identifier: MIT
import { createPDFEngine } from "./pdf.mjs";
import { abortError, partRequest } from "./range.mjs";

const port = typeof self === "undefined" ? (await import("node:worker_threads")).parentPort : self;
let engine, current;
function request(part) {
  return new Promise((resolve,reject)=>{
    current.read={resolve,reject};
    port.postMessage({id:current.id,type:"read",part});
  });
}
async function receive({id,type,method,args,signalAt,custom,part,error}) {
  if (type==="abort") {
    if (id===current?.id) {
      current.controller.abort();
      current.read?.reject(abortError());
      current.read=null;
    }
    return;
  }
  if (type==="read") {
    if (id===current?.id && current.read) {
      if (error) current.read.reject(new Error(error));
      else current.read.resolve(part);
      current.read=null;
    }
    return;
  }
  current={id,controller:new AbortController()};
  try {
    let value;
    if (method==="init") {
      if (engine) throw new Error("Worker already initialized");
      engine=await createPDFEngine(args[0]);
      value=engine.extended;
    } else {
      if (!Object.hasOwn(engine,method) || typeof engine[method]!=="function") throw new Error("Unknown PDF method");
      if (signalAt!==undefined) args[signalAt].signal=current.controller.signal;
      if (custom) args[1][partRequest]=request;
      value=await engine[method](...args);
    }
    const bytes=value?.rgba ?? value;
    const transfers=ArrayBuffer.isView(bytes) ? [bytes.buffer] : [];
    port.postMessage({id,value,pages:engine.pageCount,stats:engine.streamStats()},transfers);
  } catch (e) {
    port.postMessage({id,error:String(e.message ?? e),name:e.name,pages:engine?.pageCount ?? 0,
      stats:engine?.streamStats() ?? null});
  } finally { current=null; }
}
if (port.on) port.on("message",receive);
else port.onmessage=e=>receive(e.data);
