// SPDX-License-Identifier: MIT
import { abortError, checkAbort, fetchPart } from "./range.mjs";

const methods = ["open","openUrl","render","renderTile","text","pageInfo","textLayer","annotations","links","metadata",
  "outline","structure","formFields","setFormField","setCalculatedFormFields","xfaFields","setXfaFields",
  "xfaLayout","previewXfaFields","setCalculatedXfaFields",
  "ocgs","signatures","verifySignature","setLayerVisibility","save","close"];
const optionsAt = {openUrl:1,render:2,renderTile:2,textLayer:1};

/** Exactly one operation per instance, with cancellation before dispatch.
 * Original input buffers are never detached. */
export async function createPDFWorkerEngine({fallback,wasmBinary} = {}) {
  const url = new URL("./pdf-worker.mjs",import.meta.url);
  const node = typeof Worker === "undefined" && typeof process !== "undefined" && process.versions?.node;
  const worker = node ? new (await import("node:worker_threads")).Worker(url) : new Worker(url,{type:"module"});
  let id=0, count=0, stats=null, active=null, fetcher=null, termination=null;
  const queue=[];
  function settle(task,error,value) {
    if (task.done) return;
    task.done=true;
    task.signal?.removeEventListener("abort",task.abort);
    if (error) task.reject(error);
    else task.resolve(value);
  }
  function stop(reason) {
    if (termination) return termination;
    count=0; stats=fetcher=null;
    if (active) {
      active.network?.abort();
      settle(active,reason);
      active=null;
    }
    for (const task of queue.splice(0)) settle(task,reason);
    termination=Promise.resolve(worker.terminate()).then(()=>{});
    return termination;
  }
  function dispatch() {
    while (!termination && !active && queue.length) {
      active=queue.shift();
      try { worker.postMessage(active.message); }
      catch (error) { settle(active,error); active=null; }
    }
  }
  // Only custom transports run here. Functions and AbortSignals never
  // cross postMessage. Subsequent reads use the successful open's fetcher.
  async function read(task,part) {
    task.network??=new AbortController();
    const {id}=task.message;
    try {
      const value=await fetchPart(task.fetch ?? fetcher,part,task.network.signal);
      if (!task.done) worker.postMessage({id,type:"read",part:value},[value.bytes.buffer]);
    } catch (error) {
      if (!task.done) worker.postMessage({id,type:"read",error:String(error.message ?? error)});
    }
  }
  function receive(msg) {
    const task=active;
    if (!task || msg.id!==task.message.id) return;
    if (msg.type==="read") {
      if (!task.done) void read(task,msg.part);
      return;
    }
    active=null;
    count=msg.pages; stats=msg.stats;
    if (msg.error!==undefined) {
      const error=msg.name==="AbortError" ? abortError() : new Error(msg.error);
      settle(task,error);
    } else {
      const method=task.message.method;
      if (method==="openUrl") fetcher=task.fetch;
      if (!stats) fetcher=null;
      settle(task,null,msg.value);
    }
    dispatch();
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
    return new Promise((resolve,reject)=>{
      if (termination) throw new Error("PDF worker destroyed");
      const message={id:++id,method,args};
      const task={message,resolve,reject};
      const index=optionsAt[method];
      if (index!==undefined) {
        const {signal,priority,fetch,...options}=args[index] ?? {};
        checkAbort(signal);
        args[index]=options;
        if (method==="openUrl") {
          args[0]=typeof document==="undefined" ? String(args[0]) : new URL(args[0],document.baseURI).href;
          if (fetch!==undefined && typeof fetch!=="function") throw new TypeError("Expected a fetch function");
          task.fetch=fetch;
          message.custom=!!fetch;
        }
        if (signal) {
          message.signalAt=index;
          task.signal=signal;
          task.abort=()=>{
            if (task===active) {
              task.network?.abort();
              worker.postMessage({id:message.id,type:"abort"});
            } else {
              const at=queue.indexOf(task);
              if (at>=0) queue.splice(at,1);
            }
            settle(task,abortError());
          };
          signal.addEventListener("abort",task.abort,{once:true});
        }
      }
      queue.push(task);
      dispatch();
    });
  }
  let extended;
  try { extended=await call("init",[{fallback,wasmBinary}]); }
  catch (error) { await stop(error); throw error; }
  const proxy={extended,get pageCount() { return count; },
    streamStats:()=>stats ? {...stats} : null,
    destroy:()=>stop(new Error("PDF worker destroyed"))};
  for (const method of methods) proxy[method]=(...args)=>call(method,args);
  return proxy;
}
