// SPDX-License-Identifier: MIT
import createEXReader from "./exreader.js";
import { abortError, checkAbort, openHTTP } from "./range.mjs";
export { renderTextLayer, renderAnnotationLayer, renderXfaLayer } from "./layers.mjs";
export { createPDFWorkerEngine } from "./worker-client.mjs";
export { createPDFWorkerPool } from "./worker-pool.mjs";

const encoder = new TextEncoder(), decoder = new TextDecoder();
// Keep byte offsets in the original text. The reading copy is a
// convenience view, built only from the word permutation.
function readingCopy({text,words,readingOrder}) {
  if (!readingOrder.length) return text;
  const parts=[];
  let previous=null,last="";
  for (const item of readingOrder) {
    const next=words[item.word].text;
    if (previous) {
      if (previous.line!==item.line) parts.push(previous.column===item.column ? "\n" : "\n\n");
      else if (!/^[,.;:!?،؛؟。、，；：！？）\])}]/u.test(next) && !/[（[(\{]$/u.test(last) &&
               !(/[\u3040-\u30ff\u3400-\u9fff]$/u.test(last) && /^[\u3040-\u30ff\u3400-\u9fff]/u.test(next)))
        parts.push(" ");
    }
    parts.push(next);last=next;previous=item;
  }
  return parts.join("");
}
const bytesOf = data => {
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (!(data instanceof Uint8Array)) throw new TypeError("Expected Uint8Array or ArrayBuffer");
  return data;
};
function trustInput({trustAnchors,crls=[],validationTime}) {
  if (!Array.isArray(trustAnchors) || !trustAnchors.length ||
      typeof validationTime!=="string" || !/^\d{14}Z$/.test(validationTime))
    throw new TypeError("Expected DER trust anchors and validationTime YYYYMMDDHHMMSSZ");
  const buffers=[];
  function bundle(items) {
    if (!Array.isArray(items) || items.length>32) throw new TypeError("Expected up to 32 DER items");
    let size=0;
    for (const item of items) {
      const bytes=bytesOf(item);
      size+=bytes.length;
      if (!bytes.length || size>4*1024*1024) throw new RangeError("Invalid DER bundle size");
      buffers.push(bytes);
    }
    return size;
  }
  const roots=bundle(trustAnchors), result=new Uint8Array(19+roots+bundle(crls));
  new DataView(result.buffer).setUint32(0,roots,true);
  result.set(encoder.encode(validationTime),4);
  let pos=19;
  for (const bytes of buffers) {
    result.set(bytes,pos);
    pos+=bytes.length;
  }
  return result;
}
const cString = value => {
  if (typeof value !== "string" || value.includes("\0")) throw new TypeError("Expected a string without NUL");
  return value + "\0";
};
const safe = uri => typeof uri === "string" && /^(?:https?:\/\/|mailto:)[^\s\\]+$/i.test(uri);

// Keep the original synchronous byte-backed API. A suspended range read
// keeps all temporary pointers and snapshots alive until C returns.
const map = (value, fn) => value instanceof Promise ? value.then(fn) : fn(value);
function scoped(fn, release) {
  let result;
  try { result=fn(); }
  finally { if (!(result instanceof Promise)) release(); }
  return result instanceof Promise ? result.finally(release) : result;
}
function passwordBytes(password) {
  const pass=typeof password==="string" ? encoder.encode(password) : bytesOf(password ?? new Uint8Array());
  if (pass.length>1024) throw new RangeError("Password exceeds 1024 bytes");
  return pass;
}

/** One owned document per engine. Page indexes are zero-based. */
export async function createPDFEngine({ fallback, wasmBinary } = {}) {
  const m = await createEXReader(wasmBinary ? { wasmBinary: bytesOf(wasmBinary) } : {});
  const extended = typeof m._web_inspect === "function";
  const snapshots = !!m._web_document_snapshots?.();
  let source=null, stream=null, destroyed=false, count=0;
  const visibility=new Map();
  let tail=Promise.resolve(), queued=0, epoch=0, active=null;
  function check(status) {
    if (active?.error) throw active.error;
    if (status===9) throw abortError(); // EXR_CANCELLED
    if (status) throw new Error(m.UTF8ToString(m._web_error()) || "EXReader status " + status);
  }
  function alive() {
    if (destroyed) throw new Error("PDF engine destroyed");
  }
  function requireReader() {
    alive();
    if (!extended) throw new Error("Reader extensions require rebuilding exreader.wasm and exreader.js");
  }
  function page(i) {
    alive();
    if (!Number.isInteger(i) || i < 0 || i >= count) throw new RangeError("Invalid page index");
  }
  const invoke = (name,...args) => active && m._web_set_control
    ? m.ccall(name,"number",[],args,{async:true}) : m["_"+name](...args);
  // Asyncify allows one suspended stack per module. Queue the entire
  // operation (including decode and cleanup), not just the native call.
  function enqueue(fn,signal) {
    if (signal?.aborted) return Promise.reject(abortError());
    const ticket=epoch;
    let stopWaiting;
    queued++;
    const result=tail.then(async()=>{
      stopWaiting?.();
      if (ticket!==epoch) throw abortError();
      alive(); checkAbort(signal);
      const controller=new AbortController();
      const abort=()=>controller.abort();
      signal?.addEventListener("abort",abort,{once:true});
      active={controller,reader:stream};
      let deadline=performance.now()+8;
      m.exrPoll=()=>{
        if (controller.signal.aborted) return 1;
        const now=performance.now();
        if (now<deadline) return 0;
        deadline=now+8;
        return 2;
      };
      m.exrRead=async(offset,ptr,n)=>{
        try {
          const bytes=await active.reader.read(offset,n,controller.signal);
          checkAbort(controller.signal);
          if (bytes.length!==n) throw new Error("Incomplete PDF chunk");
          m.HEAPU8.set(bytes,ptr);
          return 0;
        } catch (error) {
          // Never throw through a suspended C stack. Let the SDK unwind
          // its resources first, then propagate the original network error.
          active.error=controller.signal.aborted ? abortError() : error;
          return active.error?.name==="AbortError" ? 1 : 2;
        }
      };
      try {
        m._web_set_control?.(1);
        const value=await fn(controller.signal);
        checkAbort(controller.signal);
        return value;
      } catch (error) {
        if (controller.signal.aborted) throw abortError();
        throw error;
      } finally {
        m._web_set_control?.(0);
        m.exrRead=m.exrPoll=active=null;
        signal?.removeEventListener("abort",abort);
        if (ticket!==epoch) dispose();
      }
    }).finally(()=>{ queued--; });
    tail=result.catch(()=>{});
    if (!signal || queued===1) return result;
    // A cancelled job must settle even if the current range is still in
    // flight. The queue checks the signal before entering the WASM module.
    return new Promise((resolve,reject)=>{
      const cancel=()=>reject(abortError());
      stopWaiting=()=>signal.removeEventListener("abort",cancel);
      signal.addEventListener("abort",cancel,{once:true});
      result.then(resolve,reject);
    });
  }
  function input(data, fn, secret = false) {
    const bytes = bytesOf(data), n = bytes.byteLength;
    if (!n) return fn(0, 0);
    if (n > 256 * 1024 * 1024) throw new RangeError("Input exceeds 256 MiB");
    const ptr = m._malloc(n);
    if (!ptr) throw new Error("WASM allocation failed");
    return scoped(()=>{
      m.HEAPU8.set(bytes, ptr);
      return fn(ptr, n);
    },()=>{
      if (secret) m.HEAPU8.fill(0,ptr,ptr+n);
      m._free(ptr);
    });
  }
  function copyBytes(ptr,n) {
    if ((!ptr && n) || n > m.HEAPU8.length - ptr) throw new Error("Invalid SDK byte range");
    return m.HEAPU8.slice(ptr,ptr+n);
  }
  function textBytes() {
    return copyBytes(m._web_text_data(),m._web_text_size());
  }
  function image(status) {
    check(status);
    try {
      const width=m._web_width(), height=m._web_height(), stride=m._web_stride(), ptr=m._web_pixels();
      if (!ptr || width<1 || width>4096 || height<1 || height>16384 ||
          stride<4*width || height*stride>m.HEAPU8.length-ptr) throw new Error("Invalid SDK bitmap");
      const rgba=new Uint8ClampedArray(width*height*4);
      if (stride===width*4) rgba.set(m.HEAPU8.subarray(ptr,ptr+rgba.length));
      else for (let y=0;y<height;y++) {
        const row=ptr+y*stride;
        rgba.set(m.HEAPU8.subarray(row,row+width*4),y*width*4);
      }
      return {width,height,rgba};
    } finally { m._web_release_pixels(); }
  }
  function inspect(kind,i=0,flags=0,payload) {
    requireReader(); page(kind===8 || kind===10 || kind===12 ? 0 : i);
    const bytes=payload ?? (kind>=4 && !snapshots ? source : kind===1 && flags ? Uint8Array.of(flags) : new Uint8Array());
    return scoped(()=>map(input(bytes,(p,n)=>invoke("web_inspect",kind,i,p,n)),status=>{
      check(status);
      const result=JSON.parse(decoder.decode(copyBytes(m._web_result(),m._web_result_size())));
      if (kind===1) {
        const bytes=textBytes();
        result.text=decoder.decode(bytes);
        // The previous extended bridge only supplied spans and words.
        result.readingOrder??=[];
        result.mcids??=[];
        for (const list of [result.spans,result.words,result.mcids])
          for (const span of list) span.text=decoder.decode(bytes.subarray(span.start,span.end));
        result.readingText=readingCopy(result);
      }
      return result;
    }),()=>{
      if (kind===1) m._web_release_text();
      m._web_release_result();
    });
  }
  function open(bytes,{password}={},owned=false) {
    alive();
    const pass=passwordBytes(password);
    if (pass.length) requireReader();
    const data=bytesOf(bytes);
    if (!data.length || data.length>256*1024*1024) throw new RangeError("Invalid PDF length");
    const next=extended && !owned ? new Uint8Array(data) : data;
    return map(input(next,(p,n)=>pass.length
      ? input(pass,(q,l)=>invoke("web_open_password",p,n,q,l),true)
      : invoke("web_open",p,n)),status=>{
      check(status);
      source=extended ? next : null;
      visibility.clear();
      stream=null;
      return count=m._web_pages();
    });
  }
  function openUrl(url,options={}) {
    return enqueue(async signal=>{
      if (!m._web_open_source) throw new Error("Range loading requires rebuilding exreader.wasm and exreader.js");
      const pass=passwordBytes(options.password);
      const next=await openHTTP(url,options,signal);
      checkAbort(signal);
      const {contentLength,rangeSupported}=next.stats;
      if (rangeSupported) {
        active.reader=next;
        check(await input(pass,(p,n)=>invoke("web_open_source",contentLength,next.chunkSize,p,n),true));
        count=m._web_pages();
        source=null;
        visibility.clear();
      } else await open(next.prefix,{password:pass},true);
      next.stats.linearized=!!input(next.prefix.subarray(0,65536),(p,n)=>m._web_linearized(p,n,contentLength));
      stream=rangeSupported ? next : {stats:next.stats};
      return count;
    },options.signal);
  }
  function annotations(i) {
    return map(inspect(2,i),items=>items.map(a=>{
      const properties=Object.fromEntries(a.properties);
      const index=properties["exr:page"];
      return {...a,properties,
        author:properties["http://purl.org/dc/terms/creator"] ?? "",
        contents:properties["http://purl.org/dc/terms/description"] ?? "",
        uri:safe(properties["exr:uri"]) ? properties["exr:uri"] : null,
        page:index!==undefined && /^\d+$/.test(index) && +index<count ? +index : null};
    }));
  }
  function dispose() {
    visibility.clear();
    m._web_close(); source=stream=null; count=0;
    if (destroyed) m._web_font(0,0);
  }
  function close() {
    epoch++; count=0;
    if (active) active.controller.abort();
    else dispose();
  }
  if (Array.isArray(fallback)) {
    if (!fallback.length || fallback.length>32) throw new RangeError("Expected 1 to 32 fallback faces");
    if (!m._web_fonts) throw new Error("This build does not support multiple fonts");
    // wasm32 exr_font_input is a pointer, byte length and face index.
    const entries=new Uint32Array(3*fallback.length);
    function add(i) {
      if (i===fallback.length)
        return input(new Uint8Array(entries.buffer),p=>check(m._web_fonts(p,i)));
      const face=fallback[i];
      const index=face?.faceIndex ?? 0;
      if (!Number.isInteger(index) || index<0 || index>65535)
        throw new RangeError("Invalid font collection face index");
      return input(face?.data ?? face,(p,n)=>{
        entries[3*i]=p;entries[3*i+1]=n;entries[3*i+2]=index;
        return add(i+1);
      });
    }
    add(0);
  } else if (fallback) input(fallback,(p,n)=>check(m._web_font(p,n)));
  function editFields(changes,xfa) {
    requireReader(); page(0);
    if (!changes || typeof changes!=="object" || Array.isArray(changes))
      throw new TypeError("Expected a map of PDF field names to string values");
    const pairs=Object.entries(changes);
    if (!pairs.length || pairs.length>4096) throw new RangeError("Invalid PDF field count");
    let total=0;
    const strings=pairs.map(([name,value])=>{
      if (typeof value!=="string") throw new TypeError("Expected a PDF field string");
      total+=name.length+value.length+2;
      if (total>8*1024*1024 || name.length>65536 || value.length>65536)
        throw new RangeError("Form input too large");
      return cString(name)+cString(value);
    });
    const list=encoder.encode(strings.join(""));
    if (list.length>8*1024*1024) throw new RangeError("Form input too large");
    if (xfa===3) return inspect(12,pairs.length,0,list);
    let bytes;
    try {
      input(source,(p,n)=>input(list,(v,l)=>check(m._web_edit_fields(p,n,xfa,v,l,pairs.length))));
      bytes=copyBytes(m._web_result(),m._web_result_size());
    } finally { m._web_release_result(); }
    return map(open(bytes),()=>bytes);
  }
  const methods={
    pageInfo: i=>inspect(0,i),
    render(i,width=640) {
      page(i);
      if (!Number.isInteger(width) || width<1 || width>4096) throw new RangeError("Invalid width");
      return map(invoke("web_render",i,width),image);
    },
    renderTile(i,{x,y,w,h,scale}) {
      page(i);
      if (![x,y,w,h].every(v=>Number.isSafeInteger(v) && v>=0 && v<=0xffffffff) ||
          !w || !h || w>4096 || h>4096 || !Number.isFinite(scale) || scale<=0)
        throw new RangeError("Invalid tile");
      requireReader();
      return map(invoke("web_tile",i,scale,x,y,w,h),image);
    },
    text(i) {
      page(i);
      return scoped(()=>map(invoke("web_text",i),status=>{
        check(status); return decoder.decode(textBytes());
      }),()=>m._web_release_text());
    },
    textLayer(i,{rtl=false,vertical=false,yDown=false,bidi=false}={}) {
      return inspect(1,i,(rtl?1:0)|(vertical?2:0)|(yDown?4:0)|(bidi?8:0));
    },
    annotations,
    links: i=>map(annotations(i),items=>items.filter(a=>a.kind==="Link" && (a.uri || a.page!==null))),
    metadata: ()=>map(inspect(3),Object.fromEntries),
    ocgs: ()=>map(inspect(6),items=>items.map(item=>item.defaultVisible!==undefined ? item : ({...item,defaultVisible:item.visible,
      visible:visibility.get(item.objectNumber) ?? item.visible}))),
    signatures: ()=>inspect(7),
    verifySignature(index,{certificateSha256,trustAnchors,crls,validationTime}={}) {
      if (!Number.isSafeInteger(index) || index<0 || index>=4096) throw new RangeError("Invalid signature index");
      if (certificateSha256!==undefined && (typeof certificateSha256!=="string" ||
          !/^[0-9a-f]{64}$/i.test(certificateSha256))) throw new TypeError("Expected a SHA-256 certificate fingerprint");
      const policy=trustAnchors!==undefined || crls!==undefined || validationTime!==undefined;
      if (policy && !snapshots) throw new Error("PDF certificate validation requires a newer WASM build");
      const input=policy ? trustInput({trustAnchors,crls,validationTime}) : undefined;
      return map(inspect(policy ? 10 : 8,index,0,input),result=>{
        const integrityValid=result.status==="valid";
        const certificatePinMatches=!certificateSha256 || !result.certificateSha256 ? null :
          certificateSha256.toLowerCase()===result.certificateSha256;
        const check={...result,integrityValid,certificatePinMatches,
          chainChecked:policy && !!result.chainStatus && result.chainStatus!=="unchecked"};
        if (policy) check.trusted=integrityValid && result.chainStatus==="valid" &&
          result.revocationStatus==="clear" && (!certificateSha256 || certificatePinMatches===true);
        return check;
      });
    },
    setLayerVisibility(objectNumber,visible) {
      requireReader();page(0);
      if (!Number.isSafeInteger(objectNumber) || objectNumber<1 || objectNumber>0xffffffff ||
          (visible!==null && typeof visible!=="boolean")) throw new TypeError("Invalid PDF layer or visibility");
      return map(invoke("web_layer",objectNumber,visible===null ? -1 : +visible),status=>{
        check(status);
        if (visible===null) visibility.delete(objectNumber);
        else visibility.set(objectNumber,visible);
      });
    },
    outline: ()=>map(inspect(5),items=>items.filter(item=>!item.tagged)),
    structure() {
      return map(inspect(5),items=>{
        const first=items.findIndex(item=>item.tagged);
        if (first<0) return [];
        return items.slice(first).map(item=>({...item,mcids:item.mcids??[],
          parent:item.parent===null ? null : item.parent-first}));
      });
    },
    formFields: i=>map(inspect(4,i),fields=>fields.map(f=>({...f,readOnly:!!(f.flags&1),required:!!(f.flags&2)}))),
    xfaFields: ()=>map(inspect(9),items=>items.map(([path,value])=>({path,value}))),
    xfaLayout: ()=>inspect(11),
    previewXfaFields: changes=>editFields(changes,3),
    setXfaFields: changes=>editFields(changes,1),
    setCalculatedXfaFields: changes=>editFields(changes,2),
    setCalculatedFormFields: changes=>editFields(changes,0),
    setFormField(name,value) {
      requireReader(); page(0);
      const values=Array.isArray(value) ? value : [value];
      if (values.length>4096) throw new RangeError("Too many field values");
      const key=encoder.encode(cString(name)), list=encoder.encode(values.map(cString).join(""));
      if (list.length>8*1024*1024 || key.length>65537) throw new RangeError("Form input too large");
      let bytes;
      try {
        input(source,(p,n)=>input(key,k=>input(list,(v,l)=>check(m._web_edit(p,n,k,v,l,values.length)))));
        bytes=copyBytes(m._web_result(),m._web_result_size());
      } finally { m._web_release_result(); }
      return map(open(bytes),()=>bytes);
    },
    save() { requireReader(); page(0); return source.slice(); },
  };
  const api={
    open(bytes,options) {
      if (queued) throw new Error("Await pending PDF operations before opening bytes");
      return open(bytes,options);
    },
    openUrl,close,extended,
    streamStats: ()=>count && stream ? {...stream.stats} : null,
    get pageCount() { return count; },
    destroy() {
      if (!destroyed) { destroyed=true; close(); }
    },
  };
  const complete=new Set(["save","setFormField","setCalculatedFormFields","setXfaFields","setCalculatedXfaFields"]);
  if (!snapshots) for (const method of ["xfaFields","formFields","outline","structure","ocgs","signatures","verifySignature"])
    complete.add(method);
  for (const [name,fn] of Object.entries(methods)) api[name]=(...args)=>{
    const signal=(name==="textLayer" ? args[1] : args[2])?.signal;
    if (!queued && !stream?.stats.rangeSupported && !signal) return fn(...args);
    return enqueue(async signal=>{
      if (complete.has(name) && stream && !source) source=await stream.all(signal);
      return fn(...args);
    },signal);
  };
  return api;
}
