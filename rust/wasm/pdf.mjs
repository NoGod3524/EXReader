// SPDX-License-Identifier: MIT
// Public PDF SDK. A session owns a Rust document, independent of the other
// sessions sharing this JavaScript realm. Workers load their own Rust module.
import initialize, { FontChain, linearized } from "./pkg/exreader.js";
import { openHTTP, abortError, checkAbort } from "./range.mjs";
export { createPDFWorkerEngine } from "./worker-client.mjs";
export { createPDFWorkerPool } from "./worker-pool.mjs";
export { renderTextLayer, renderStructureLayer, renderAnnotationLayer, renderFormLayer, renderXfaLayer } from "./layers.mjs";

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", {fatal: true, ignoreBOM: true});
const MiB = 1024 * 1024;
const empty = new Uint8Array();
const yieldHost = () => new Promise(resolve => setTimeout(resolve, 0));

function bytes(value) {
  if (value instanceof ArrayBuffer) return new Uint8Array(value);
  if (value instanceof Uint8Array) return value;
  throw new TypeError("Expected a Uint8Array or ArrayBuffer");
}

function integer(value, min, max, label) {
  if (!Number.isSafeInteger(value) || value < min || value > max)
    throw new RangeError("Invalid " + label);
  return value;
}

function password(value) {
  if (value === undefined) return "";
  const raw = typeof value === "string" ? encoder.encode(value) : bytes(value);
  if (raw.byteLength > 1024) throw new RangeError("PDF password exceeds 1024 bytes");
  return decoder.decode(raw);
}

let loading;
async function moduleReady(binary) {
  if (binary !== undefined && !WebAssembly.validate(bytes(binary)))
    throw new TypeError("Invalid PDF WebAssembly binary");
  if (!loading) {
    loading = (async () => {
      if (binary !== undefined) return initialize({module_or_path: bytes(binary)});
      const url = new URL("./pkg/exreader_bg.wasm", import.meta.url);
      if (url.protocol === "file:" && globalThis.process?.versions?.node) {
        const {readFile} = await import("node:fs/promises");
        return initialize({module_or_path: await readFile(url)});
      }
      return initialize({module_or_path: url});
    })().catch(error => { loading = undefined; throw error; });
  }
  return loading;
}

function fontChain(fallback) {
  const chain = new FontChain();
  if (fallback === undefined) return chain;
  try {
    const list = Array.isArray(fallback) ? fallback : [fallback];
    integer(list.length, 1, 32, "fallback font count");
    let size = 0;
    for (const item of list) {
      const data = bytes(item?.data ?? item);
      size += data.byteLength;
      integer(size, 1, 128 * MiB, "fallback font size");
      const face = integer(item?.faceIndex ?? 0, 0, 65535, "font collection face index");
      chain.add(data, face);
    }
    return chain;
  } catch (error) {
    chain.free();
    throw error;
  }
}

// Preserve platform-native line endings in the underlying text projection.
// This additional reading copy is built from the geometric word permutation.
function readingCopy(layer) {
  if (!layer.readingOrder.length) return layer.text;
  const parts = [];
  let previous, last;
  for (const entry of layer.readingOrder) {
    const word = layer.words[entry.word].text;
    if (previous) {
      if (entry.line !== previous.line) {
        parts.push(entry.column === previous.column ? "\n" : "\n\n");
      } else if (!/^[,.;:!?،؛؟。、，；：！？）\])}]/u.test(word) && !/[（[({]$/u.test(last)
          && !(/[\u3040-\u30ff\u3400-\u9fff]$/u.test(last) && /^[\u3040-\u30ff\u3400-\u9fff]/u.test(word))) {
        parts.push(" ");
      }
    }
    parts.push(word);
    previous = entry;
    last = word;
  }
  return parts.join("");
}

function batch(input, single) {
  if (!input || typeof input !== "object" || (!single && Array.isArray(input)))
    throw new TypeError("Expected a map of field names to strings");
  const pairs = single ? [input] : Object.entries(input);
  integer(pairs.length, 1, 4096, "field count");
  let size = 0;
  function string(value) {
    if (typeof value !== "string" || value.includes("\0")) throw new TypeError("Invalid form string");
    const n = encoder.encode(value).length;
    size += n + 1;
    if (n > 65536 || size > 8 * MiB) throw new RangeError("Form input too large");
    return value;
  }
  return JSON.stringify(pairs.map(([name, value]) => {
    const values = single && Array.isArray(value) ? value : [value];
    integer(values.length, 0, 4096, "number of field values");
    return [string(name), values.map(string)];
  }));
}

function bundle(items) {
  if (!Array.isArray(items) || items.length > 32) throw new TypeError("Invalid DER bundle");
  const list = items.map(bytes);
  let length = 0;
  for (const item of list) {
    length += item.length;
    if (item.length === 0 || length > 4 * MiB) throw new RangeError("Invalid DER length");
  }
  const result = new Uint8Array(length);
  let position = 0;
  for (const item of list) { result.set(item, position); position += item.length; }
  return result;
}

function verify(doc, index, {certificateSha256: pin, trustAnchors, crls, validationTime} = {}) {
  integer(index, 0, 4095, "signature index");
  if (pin !== undefined && (typeof pin !== "string" || !/^[\da-fA-F]{64}$/.test(pin)))
    throw new TypeError("Expected a SHA-256 certificate fingerprint");
  const policy = [trustAnchors, crls, validationTime].some(item => item !== undefined);
  let anchors = empty, revocation = empty;
  if (policy) {
    if (typeof validationTime !== "string" || !/^\d{14}Z$/.test(validationTime))
      throw new TypeError("Expected validationTime YYYYMMDDHHMMSSZ");
    anchors = bundle(trustAnchors);
    if (!anchors.length) throw new TypeError("Expected at least one DER trust anchor");
    revocation = bundle(crls === undefined ? [] : crls);
  }
  const result = JSON.parse(doc.verify(index, anchors, revocation, validationTime ?? ""));
  result.certificatePinMatches = !pin || !result.certificateSha256 ? null :
    pin.toLowerCase() === result.certificateSha256;
  if (policy) {
    result.trusted = result.integrityValid && result.chainStatus === "valid"
      && result.revocationStatus === "clear" && (!pin || result.certificatePinMatches === true);
  }
  return result;
}

function render(doc, page, width, tile = "") {
  const data = doc.raster(page, width, tile);
  return {width: doc.width(), height: doc.height(),
    rgba: new Uint8ClampedArray(data.buffer, data.byteOffset, data.byteLength)};
}

function tileInput({x, y, w, h, scale}) {
  integer(x, 0, 0xffffffff, "tile x");
  integer(y, 0, 0xffffffff, "tile y");
  integer(w, 1, 4096, "tile width");
  integer(h, 1, 4096, "tile height");
  if (!Number.isFinite(scale) || scale <= 0) throw new RangeError("Invalid tile scale");
  return JSON.stringify([x,y,w,h,scale]);
}

// Never keep a Rust stack or a wasm view live across await. Failed operations
// unwind normally, and only a recorded ByteSource miss permits a retry.
async function resume(session, work, signal) {
  let previous = -1, requests = 0, supplied = 0;
  for (;;) {
    checkAbort(signal);
    let value, failure;
    try { value = work(); }
    catch (error) { failure = error; }
    const start = session.doc.pending();
    if (start < 0) {
      if (failure) throw failure;
      return value;
    }
    if (previous === start) throw new Error("PDF range loading made no progress");
    previous = start;
    const {reader} = session;
    const length = Math.min(reader.chunkSize, reader.stats.contentLength - start);
    // Each synchronous restart needs the ranges already fetched for it.
    // Stop before cycling through a working set larger than the Rust cache.
    supplied += length;
    if (++requests > 262144 || supplied > 128 * MiB)
      throw new RangeError("PDF operation exceeds the range cache budget");
    const part = await reader.read(start, length, signal);
    checkAbort(signal);
    session.doc.supply(start, part);
  }
}

export async function createPDFEngine({wasmBinary, fallback} = {}) {
  await moduleReady(wasmBinary);
  const fonts = fontChain(fallback);
  let current = null, closed = false, queue = Promise.resolve(), active, waiting = 0, epoch = 0;

  function alive() { if (closed) throw new Error("PDF engine destroyed"); }
  function document() {
    alive();
    if (!current) throw new Error("No open PDF document");
    return current;
  }
  function replace(next) {
    current?.doc.free();
    current = next;
    return next.count;
  }
  function memory(data, pass) {
    const raw = bytes(data);
    integer(raw.length, 1, 128 * MiB, "PDF byte length");
    const doc = fonts.session();
    try {
      const source = new Uint8Array(raw);
      const count = doc.open(source, pass);
      return {doc, count, source};
    } catch (error) { doc.free(); throw error; }
  }
  function close() {
    epoch++;
    active?.abort();
    current?.doc.free();
    current = null;
  }
  function enqueue(work, signal) {
    const token = epoch;
    const controller = new AbortController();
    const abort = () => controller.abort();
    signal?.addEventListener("abort", abort, {once: true});
    if (signal?.aborted) abort();
    waiting++;
    const pending = queue.then(async () => {
      alive();
      if (epoch !== token) throw abortError();
      active = controller;
      checkAbort(controller.signal);
      return work(controller.signal);
    }).finally(() => {
      if (active === controller) active = null;
      waiting--;
      signal?.removeEventListener("abort", abort);
    });
    queue = pending.catch(() => {});
    if (!signal) return pending;
    // Cancel queued jobs immediately even when an earlier transport is stalled.
    return new Promise((resolve, reject) => {
      const stop = () => reject(abortError());
      if (signal.aborted) stop();
      signal.addEventListener("abort", stop, {once:true});
      pending.then(resolve, reject).finally(() => signal.removeEventListener("abort", stop));
    });
  }
  function openUrl(url, options = {}) {
    return enqueue(async signal => {
      const pass = password(options.password);
      const reader = await openHTTP(url, options, signal);
      checkAbort(signal);
      const {contentLength, rangeSupported} = reader.stats;
      let next;
      if (!rangeSupported) {
        next = memory(reader.prefix, pass);
        next.reader = reader;
      } else {
        const doc = fonts.session();
        next = {doc, reader};
        try {
          doc.source_init(contentLength, reader.chunkSize);
          next.count = await resume(next, () => doc.source_open(pass), signal);
          checkAbort(signal);
        } catch (error) { doc.free(); throw error; }
      }
      reader.stats.linearized = linearized(reader.prefix.subarray(0, 65536), contentLength);
      return replace(next);
    }, options.signal);
  }

  function execute(name, args) {
    const state = document();
    const {doc, count} = state;
    const page = () => integer(args[0], 0, count - 1, "PDF page index");
    const inspect = (op, index = 0, flags = 0, payload = "") =>
      JSON.parse(doc.inspect(op, index, flags, payload));
    switch (name) {
      case "text": return doc.text(page());
      case "pageInfo": return inspect(name, page());
      case "formFields": return inspect(name, page());
      case "render":
        return render(doc, page(), integer(args[1] === undefined ? 640 : args[1], 1, 4096, "width"));
      case "renderTile": return render(doc, page(), 0, tileInput(args[1]));
      case "textLayer": {
        const opt = args[1] ?? {};
        const flags = (opt.rtl ? 1 : 0) | (opt.vertical ? 2 : 0) | (opt.yDown ? 4 : 0) | (opt.bidi ? 8 : 0);
        const layer = inspect(name, page(), flags);
        layer.readingText = readingCopy(layer);
        return layer;
      }
      case "annotations": case "links": {
        const annotations = inspect("annotations", page());
        for (const item of annotations) {
          if (typeof item.uri !== "string" || !/^(https?:\/\/|mailto:)[^\s\\]+$/i.test(item.uri)) item.uri = null;
          if (!Number.isInteger(item.page) || item.page < 0 || item.page >= count) item.page = null;
        }
        return name === "annotations" ? annotations :
          annotations.filter(item => item.kind === "Link" && (item.page !== null || item.uri));
      }
      case "verifySignature": return verify(doc, args[0], args[1]);
      case "setLayerVisibility": {
        const [id, visible] = args;
        integer(id, 1, 0xffffffff, "layer object number");
        if (visible !== null && typeof visible !== "boolean") throw new TypeError("Invalid layer visibility");
        return doc.visibility(id, visible === null ? -1 : Number(visible));
      }
      case "previewXfaFields": return inspect(name, 0, 0, batch(args[0], false));
      case "save": return state.source.slice();
      case "setFormField": case "setCalculatedFormFields": case "setCalculatedXfaFields": case "setXfaFields": {
        const edits = name === "setFormField" ? batch([args[0], args[1]], true) : batch(args[0], false);
        const revision = doc.edit(name, state.source, edits);
        replace(memory(revision, ""));
        return revision;
      }
      default: return inspect(name);
    }
  }
  const api = {
    extended: true,
    get pageCount() { return current?.count ?? 0; },
    streamStats() { return current?.reader ? {...current.reader.stats} : null; },
    open(data, options = {}) {
      alive();
      if (waiting) throw new Error("Await pending PDF operations before opening bytes");
      return replace(memory(data, password(options.password)));
    },
    openUrl, close,
    destroy() {
      if (!closed) { closed = true; close(); fonts.free(); }
    },
  };
  const methods = ["pageInfo","render","renderTile","text","textLayer","annotations","links","metadata",
    "ocgs","signatures","verifySignature","setLayerVisibility","outline","structure","formFields",
    "xfaFields","xfaLayout","previewXfaFields","setCalculatedXfaFields","setCalculatedFormFields",
    "setXfaFields","setFormField","save"];
  const complete = new Set(["save","setFormField","setCalculatedFormFields","setXfaFields","setCalculatedXfaFields"]);
  for (const method of methods) {
    api[method] = (...args) => {
      const signal = method === "textLayer" ? args[1]?.signal :
        method === "render" || method === "renderTile" ? args[2]?.signal : undefined;
      if (!signal && !waiting && !current?.reader) return execute(method, args);
      return enqueue(async gate => {
        const session = document();
        if (complete.has(method) && !session.source) {
          const source = await session.reader.all(gate);
          checkAbort(gate);
          session.source = source;
        }
        if (signal) { await yieldHost(); checkAbort(gate); }
        const work = () => execute(method, args);
        const result = !session.reader || complete.has(method) ? work() : await resume(session, work, gate);
        if (signal) { await yieldHost(); checkAbort(gate); }
        return result;
      }, signal);
    };
  }
  return api;
}
