// SPDX-License-Identifier: MIT
// Cumulative cloud exercise. Never substitutes for lifecycle.mjs reading.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {execFileSync} from 'node:child_process';
import os from 'node:os';
import {setTimeout as delay} from 'node:timers/promises';
import {createPDFEngine} from '../../wasm/pdf.mjs';

const mode=process.argv[2];
assert(['smoke','probe','cumulative'].includes(mode));
const targetMs={smoke:3000,probe:1200000,cumulative:86400000}[mode];
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const load=file=>new Uint8Array(readFileSync(file));
const form=load('showcase/samples/interactive/field-notes.pdf');
const fallback=load('bindings/assets/NotoSans-Regular.ttf');
const wasm=sha(load('wasm/exreader.wasm'));
assert.equal(wasm,'245585b4b2ef1d0ce8ef7e2e1761a3635bf2701bbf20ed7e2888d1de28882bc1');
assert.equal(sha(form),'1df9c6059fd2855e76f56c1339ea13dc74718d0495bf16f944e9659dfd1c616c');
assert.equal(sha(fallback),'b85c38ecea8a7cfb39c24e395a4007474fa5a4fc864f6ee33309eb4948d232d5');
const log=record=>console.log(JSON.stringify({utc:new Date().toISOString(),pid:process.pid,...record}));
const head=execFileSync('git',['rev-parse','HEAD'],{encoding:'utf8'}).trim();
log({mode,targetMs,head,wasm,node:process.version,cpu:os.cpus()[0].model,platform:os.platform(),
     arch:os.arch(),release:os.release(),script:sha(readFileSync(import.meta.filename))});
const instantiate=WebAssembly.instantiate;
let memory;
WebAssembly.instantiate=async(...args)=>{
  const r=await instantiate(...args);
  memory=Object.values((r.instance??r).exports).find(v=>v instanceof WebAssembly.Memory);
  return r;
};
let reader;
try{reader=await createPDFEngine({fallback});}finally{WebAssembly.instantiate=instantiate;}
let count=0,activeMs=0,segmentMs=0,longestMs=0,gaps=0;
const images=[];
function sample(phase){
  const {rss,heapUsed}=process.memoryUsage();
  const heap=memory.buffer.byteLength;
  assert(heap<=536870912);
  log({phase,count,activeMs,segmentMs,longestMs,gaps,heap,rss,heapUsed});
}
try{
  assert.equal(reader.open(form),2);
  sample('start');
  while(activeMs<targetMs){
    const wall=Date.now(), start=performance.now(), index=count%2;
    const {width,height,rgba}=reader.render(index,640);
    assert(width===640 && height===440 && rgba.length===640*440*4);
    const hash=sha(rgba);
    images[index]??=hash;
    assert.equal(hash,images[index]);
    if(count===1){assert.notEqual(images[0],images[1]);log({images});}
    await delay(1000);
    const elapsed=performance.now()-start,delta=Date.now()-wall;
    count++;
    // Discard an entire turn on a clock discontinuity or a stalled timer.
    // A short pause invisible to both guest clocks cannot be ruled out.
    if(delta>2000||elapsed>2000||delta<0||Math.abs(delta-elapsed)>100){
      log({phase:'gap',count,delta,elapsed});
      gaps++;
      segmentMs=0;
    }else{
      const credit=Math.floor(Math.min(delta,elapsed));
      activeMs+=credit;
      segmentMs+=credit;
      longestMs=Math.max(segmentMs,longestMs);
    }
    if(count%60===0||count===2)sample('reading');
  }
}finally{reader.destroy();}
sample('finished');
