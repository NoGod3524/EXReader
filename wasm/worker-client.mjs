// SPDX-License-Identifier: MIT
const methods = ["open","render","renderTile","text","pageInfo","textLayer","annotations","links","metadata",
  "outline","structure","formFields","setFormField","save","close"];

/** All calls run in order. Original input buffers are never detached. */
export async function createPDFWorkerEngine(options = {}) {
  const url = new URL("./pdf-worker.mjs",import.meta.url);
  const node = typeof Worker === "undefined" && typeof process !== "undefined" && process.versions?.node;
  const worker = node ? new (await import("node:worker_threads")).Worker(url) : new Worker(url,{type:"module"});
  let id=0, count=0, closed=false;
  const pending=new Map();
  function stop(reason) {
    if (closed) return;
    closed=true; count=0;
    for (const {reject} of pending.values()) reject(reason);
    pending.clear();
    worker.terminate();
  }
  function receive(msg) {
    const task=pending.get(msg.id);
    if (!task) return;
    pending.delete(msg.id);
    count=msg.pages;
    if (msg.error) task.reject(new Error(msg.error));
    else task.resolve(msg.value);
  }
  if (node) {
    worker.on("message",receive);
    worker.on("error",stop);
    worker.on("exit",code=>stop(new Error("PDF worker exited "+code)));
  } else {
    worker.onmessage=e=>receive(e.data);
    worker.onerror=e=>stop(new Error(e.message || "PDF worker startup failed"));
    worker.onmessageerror=()=>stop(new Error("Invalid PDF worker response"));
  }
  function call(method,args) {
    if (closed) return Promise.reject(new Error("PDF worker destroyed"));
    return new Promise((resolve,reject)=>{
      const key=++id;
      pending.set(key,{resolve,reject});
      try { worker.postMessage({id:key,method,args}); }
      catch(e) { pending.delete(key); reject(e); }
    });
  }
  let extended;
  try { extended=await call("init",[options]); }
  catch(e) { stop(e); throw e; }
  const proxy={extended,get pageCount() { return count; },async destroy() {
    if (closed) return;
    try { await call("destroy",[]); }
    finally { stop(new Error("PDF worker destroyed")); }
  }};
  for (const method of methods) proxy[method]=(...args)=>call(method,args);
  return proxy;
}
