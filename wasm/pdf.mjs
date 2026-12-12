// SPDX-License-Identifier: MIT
import createEXReader from "./exreader.js";
export { renderTextLayer, renderAnnotationLayer } from "./layers.mjs";
export { createPDFWorkerEngine } from "./worker-client.mjs";

const encoder = new TextEncoder(), decoder = new TextDecoder();
const bytesOf = data => {
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (!(data instanceof Uint8Array)) throw new TypeError("Expected Uint8Array or ArrayBuffer");
  return data;
};
const cString = value => {
  if (typeof value !== "string" || value.includes("\0")) throw new TypeError("Expected a string without NUL");
  return value + "\0";
};
const safe = uri => typeof uri === "string" && /^(?:https?:\/\/|mailto:)[^\s\\]+$/i.test(uri);

/** One owned document per engine. Page indexes are zero-based. */
export async function createPDFEngine({ fallback, wasmBinary } = {}) {
  const m = await createEXReader(wasmBinary ? { wasmBinary: bytesOf(wasmBinary) } : {});
  const extended = typeof m._web_inspect === "function";
  let source = null, destroyed = false;
  function check(status) {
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
    if (!Number.isInteger(i) || i < 0 || i >= m._web_pages()) throw new RangeError("Invalid page index");
  }
  function input(data, fn, secret = false) {
    const bytes = bytesOf(data), n = bytes.byteLength;
    if (!n) return fn(0, 0);
    if (n > 256 * 1024 * 1024) throw new RangeError("Input exceeds 256 MiB");
    const ptr = m._malloc(n);
    if (!ptr) throw new Error("WASM allocation failed");
    try {
      m.HEAPU8.set(bytes, ptr);
      return fn(ptr, n);
    } finally {
      if (secret) m.HEAPU8.fill(0,ptr,ptr+n);
      m._free(ptr);
    }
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
  function inspect(kind,i=0,flags=0) {
    requireReader(); page(i);
    try {
      if (kind>=4) input(source,(p,n)=>check(m._web_inspect(kind,i,p,n)));
      else if (kind===1 && flags) input(Uint8Array.of(flags),(p,n)=>check(m._web_inspect(kind,i,p,n)));
      else check(m._web_inspect(kind,i,0,0));
      const result=JSON.parse(decoder.decode(copyBytes(m._web_result(),m._web_result_size())));
      if (kind===1) {
        const bytes=textBytes();
        result.text=decoder.decode(bytes);
        // The previous extended bridge only supplied spans and words.
        result.readingOrder??=[];
        result.mcids??=[];
        for (const list of [result.spans,result.words,result.mcids])
          for (const span of list) span.text=decoder.decode(bytes.subarray(span.start,span.end));
      }
      return result;
    } finally {
      if (kind===1) m._web_release_text();
      m._web_release_result();
    }
  }
  function open(bytes,{password}={}) {
    alive();
    const pass=typeof password==="string" ? encoder.encode(password) : bytesOf(password ?? new Uint8Array());
    if (pass.length>1024) throw new RangeError("Password exceeds 1024 bytes");
    if (pass.length) requireReader();
    const data=bytesOf(bytes);
    if (!data.length || data.length>256*1024*1024) throw new RangeError("Invalid PDF length");
    const next=extended ? new Uint8Array(data) : data;
    input(next,(p,n)=> {
      if (pass.length) input(pass,(q,l)=>check(m._web_open_password(p,n,q,l)),true);
      else check(m._web_open(p,n));
    });
    source=extended ? next : null;
    return m._web_pages();
  }
  function annotations(i) {
    return inspect(2,i).map(a=>{
      const properties=Object.fromEntries(a.properties);
      const index=properties["exr:page"];
      return {...a,properties,
        author:properties["http://purl.org/dc/terms/creator"] ?? "",
        contents:properties["http://purl.org/dc/terms/description"] ?? "",
        uri:safe(properties["exr:uri"]) ? properties["exr:uri"] : null,
        page:index!==undefined && /^\d+$/.test(index) && +index<m._web_pages() ? +index : null};
    });
  }
  function close() { m._web_close(); source=null; }
  if (fallback) input(fallback,(p,n)=>check(m._web_font(p,n)));
  return {
    open,close,extended,
    get pageCount() { return destroyed ? 0 : m._web_pages(); },
    pageInfo: i=>inspect(0,i),
    render(i,width=640) {
      page(i);
      if (!Number.isInteger(width) || width<1 || width>4096) throw new RangeError("Invalid width");
      return image(m._web_render(i,width));
    },
    renderTile(i,{x,y,w,h,scale}) {
      page(i);
      if (![x,y,w,h].every(v=>Number.isSafeInteger(v) && v>=0 && v<=0xffffffff) ||
          !w || !h || w>4096 || h>4096 || !Number.isFinite(scale) || scale<=0)
        throw new RangeError("Invalid tile");
      requireReader();
      return image(m._web_tile(i,scale,x,y,w,h));
    },
    text(i) {
      page(i);
      try { check(m._web_text(i)); return decoder.decode(textBytes()); }
      finally { m._web_release_text(); }
    },
    textLayer(i,{rtl=false,vertical=false,yDown=false}={}) {
      return inspect(1,i,(rtl?1:0)|(vertical?2:0)|(yDown?4:0));
    },
    annotations,
    links: i=>annotations(i).filter(a=>a.kind==="Link" && (a.uri || a.page!==null)),
    metadata: ()=>Object.fromEntries(inspect(3)),
    outline: ()=>inspect(5).filter(item=>!item.tagged),
    structure() {
      const items=inspect(5), first=items.findIndex(item=>item.tagged);
      if (first<0) return [];
      return items.slice(first).map(item=>({...item,mcids:item.mcids??[],
        parent:item.parent===null ? null : item.parent-first}));
    },
    formFields: i=>inspect(4,i).map(f=>({...f,readOnly:!!(f.flags&1),required:!!(f.flags&2)})),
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
      open(bytes);
      return bytes;
    },
    save() { requireReader(); page(0); return source.slice(); },
    destroy() {
      if (!destroyed) { close(); m._web_font(0,0); destroyed=true; }
    },
  };
}
