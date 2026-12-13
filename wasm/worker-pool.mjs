// SPDX-License-Identifier: MIT
import { createPDFWorkerEngine } from "./worker-client.mjs";
import { abortError, checkAbort } from "./range.mjs";

/** Each Worker owns an independent WASM instance. Open and close are barriers:
 * priority can only reorder pending work on the same document. */
export async function createPDFWorkerPool({
  workers=Math.min(4,globalThis.navigator?.hardwareConcurrency || 1),fallback,wasmBinary,
}={}) {
  if (!Number.isSafeInteger(workers) || workers<1) throw new RangeError("Invalid PDF worker count");
  const results=await Promise.allSettled(Array.from({length:workers},
    ()=>createPDFWorkerEngine({fallback,wasmBinary})));
  const engines=results.filter(r=>r.status==="fulfilled").map(r=>r.value);
  const failed=results.find(r=>r.status==="rejected");
  if (failed) {
    await Promise.all(engines.map(engine=>engine.destroy()));
    throw failed.reason;
  }
  const idle=engines.slice(), queue=[];
  let count=0, barrier=false, termination=null;
  const destroyed=()=>new Error("PDF worker pool destroyed");

  async function broadcast(job) {
    const states=await Promise.allSettled(engines.map(engine=>engine[job.name](...job.args)));
    if (termination) throw destroyed();
    const failure=states.find(s=>s.status==="rejected");
    const layer=job.name==="setLayerVisibility";
    if (layer && failure && states.every(s=>s.status==="rejected")) throw failure.reason;
    if (failure || states.some(s=>s.value!==states[0].value)) {
      count=0;
      await Promise.allSettled(engines.map(engine=>engine.close()));
      throw failure ? failure.reason : new Error("Inconsistent PDF worker page counts");
    }
    if (!layer) count=states[0].value ?? 0;
    return states[0].value;
  }
  function dispatch() {
    while (!termination && !barrier && idle.length && queue.length) {
      let index=0;
      for (let i=0;i<queue.length && !queue[i].barrier;i++)
        if (queue[i].priority>queue[index].priority) index=i;
      const job=queue[index];
      if (job.barrier && idle.length!==workers) return;
      queue.splice(index,1);
      job.signal?.removeEventListener("abort",job.abort);
      barrier=job.barrier;
      const engine=barrier ? null : idle.pop();
      const work=barrier ? broadcast(job) : engine[job.name](...job.args);
      work.then(job.resolve,job.reject).finally(()=>{
        if (engine) idle.push(engine);
        else barrier=false;
        dispatch();
      });
    }
  }
  function submit(name,args,options,isBarrier=false) {
    return new Promise((resolve,reject)=>{
      if (termination) throw destroyed();
      const {signal,priority=0}=options ?? {};
      checkAbort(signal);
      if (!Number.isFinite(priority)) throw new RangeError("Invalid PDF job priority");
      const job={name,args,resolve,reject,priority,signal,barrier:isBarrier};
      job.abort=()=>{
        const at=queue.indexOf(job);
        if (at>=0) queue.splice(at,1);
        reject(abortError());
        dispatch();
      };
      signal?.addEventListener("abort",job.abort,{once:true});
      queue.push(job);
      if (queue.length===1) queueMicrotask(dispatch);
    });
  }
  return {
    get pageCount() { return count; },
    get workers() { return workers; },
    open:(bytes,options)=>submit("open",[bytes,options],undefined,true),
    openUrl:(url,options)=>submit("openUrl",[url,options],options,true),
    close:()=>submit("close",[],undefined,true),
    ocgs:()=>submit("ocgs",[]),
    signatures:()=>submit("signatures",[]),
    xfaFields:()=>submit("xfaFields",[]),
    xfaLayout:()=>submit("xfaLayout",[]),
    previewXfaFields:changes=>submit("previewXfaFields",[changes]),
    verifySignature:(index,options)=>submit("verifySignature",[index,options]),
    setLayerVisibility:(objectNumber,visible)=>submit("setLayerVisibility",[objectNumber,visible],undefined,true),
    render:(page,width,options)=>submit("render",[page,width,options],options),
    renderTile:(page,tile,options)=>submit("renderTile",[page,tile,options],options),
    textLayer:(page,options)=>submit("textLayer",[page,options],options),
    streamStats() {
      const snapshots=engines.map(engine=>engine.streamStats());
      if (!count || snapshots.some(s=>!s)) return null;
      return {...snapshots[0],chunksFetched:snapshots.reduce((sum,s)=>sum+s.chunksFetched,0),
        bytesFetched:snapshots.reduce((sum,s)=>sum+s.bytesFetched,0)};
    },
    destroy() {
      if (!termination) {
        count=0;
        for (const job of queue.splice(0)) {
          job.signal?.removeEventListener("abort",job.abort);
          job.reject(destroyed());
        }
        termination=Promise.all(engines.map(engine=>engine.destroy())).then(()=>{});
      }
      return termination;
    },
  };
}
