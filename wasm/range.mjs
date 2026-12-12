// SPDX-License-Identifier: MIT
export const partRequest = Symbol("PDF range transport");
export const abortError = () => new DOMException("PDF operation aborted", "AbortError");
export function checkAbort(signal) {
  if (signal?.aborted) throw abortError();
}

const maxFile = 0x7fffffff, maxMemory = 128 * 1024 * 1024;

// A host-supplied transport might ignore RequestInit.signal. Release the
// suspended operation even in that case, and ignore any late completion.
function cancellable(promise, signal) {
  if (!signal) return promise;
  return new Promise((resolve, reject) => {
    const abort = () => reject(abortError());
    signal.addEventListener("abort", abort, {once: true});
    if (signal.aborted) abort();
    Promise.resolve(promise).then(resolve, reject).finally(() => signal.removeEventListener("abort", abort));
  });
}

// The initial range doubles as the capability probe. A 200 already contains
// the fallback file, so a server without range support gets just one request.
export async function fetchPart(fetch, {url, start, end, total, validator}, signal) {
  checkAbort(signal);
  const headers = {Range: "bytes=" + start + "-" + end};
  if (validator) headers["If-Range"] = validator;
  const response = await cancellable(fetch(url, {method: "GET", headers, signal}), signal);
  const reject = message => {
    response.body?.cancel().catch(() => {});
    throw new Error(message);
  };
  const partial = response.status === 206;
  if (!partial && (response.status !== 200 || total !== undefined))
    reject("Expected PDF byte range, received HTTP " + response.status);
  const encoding = response.headers.get("Content-Encoding");
  if (partial && encoding && encoding.toLowerCase() !== "identity")
    reject("PDF byte ranges require identity encoding");
  const etag = response.headers.get("ETag");
  const tag = etag && !/^W\//i.test(etag) ? etag : response.headers.get("Last-Modified");
  if (validator && tag && tag !== validator) reject("PDF changed during range loading");
  const length = response.headers.get("Content-Length");
  let expected;
  if (partial) {
    const match = /^bytes\s+(\d+)-(\d+)\/(\d+)$/i.exec(response.headers.get("Content-Range") ?? "");
    if (!match || +match[1] !== start || +match[3] <= start || +match[3] > maxFile ||
        +match[2] !== Math.min(end, +match[3] - 1) || (total !== undefined && total !== +match[3]))
      reject("Invalid PDF Content-Range");
    total = +match[3];
    expected = +match[2] - start + 1;
    if (length !== null && +length !== expected) reject("Invalid PDF Content-Length");
  } else if (!encoding && length !== null) {
    expected = Number(length);
    if (!Number.isSafeInteger(expected) || expected <= 0 || expected > maxMemory)
      reject("Invalid PDF length for full download");
  }
  const limit = expected ?? maxMemory;
  let bytes;
  if (response.body?.getReader) {
    const reader = response.body.getReader();
    const parts = [];
    let size = 0;
    try {
      for (;;) {
        const {value, done} = await cancellable(reader.read(), signal);
        if (done) break;
        checkAbort(signal);
        if (value.length > limit - size) throw new Error("PDF body exceeds advertised range or size limit");
        size += value.length;
        parts.push(value);
      }
    } catch (error) {
      reader.cancel().catch(() => {});
      throw error;
    } finally { reader.releaseLock(); }
    bytes = new Uint8Array(size);
    let at = 0;
    for (const part of parts) { bytes.set(part, at); at += part.length; }
  } else bytes = new Uint8Array(await cancellable(response.arrayBuffer(), signal));
  checkAbort(signal);
  if (!bytes.length || bytes.length > limit || (expected !== undefined && bytes.length !== expected))
    throw new Error("Invalid or truncated PDF response");
  return {partial, bytes, total: total ?? bytes.length, validator: tag};
}

export async function openHTTP(url, options, signal) {
  const {chunkSize = 65536, fetch = globalThis.fetch} = options;
  if (!Number.isSafeInteger(chunkSize) || chunkSize < 1 || chunkSize > 4 * 1024 * 1024)
    throw new RangeError("Invalid PDF chunk size");
  const request = options[partRequest] ?? ((part, signal) => fetchPart(fetch, part, signal));
  url = String(url);
  const first = await request({url, start: 0, end: chunkSize - 1}, signal);
  const {partial, total, validator} = first;
  const stats = {linearized: false, contentLength: total, rangeSupported: partial,
    chunksFetched: 1, bytesFetched: first.bytes.length};
  // The native prefix probe may span several small HTTP chunks. Collect
  // just the bytes it actually requests so stats use the same dictionary.
  const prefix = first.bytes.length >= Math.min(1024, total)
    ? first.bytes : new Uint8Array(Math.min(1024, total));
  if (prefix !== first.bytes) prefix.set(first.bytes);
  let contiguous = first.bytes.length;
  async function read(start, length, signal) {
    checkAbort(signal);
    if (start === 0 && length === first.bytes.length) return first.bytes;
    const {bytes} = await request({url, start, end: start + length - 1, total, validator}, signal);
    if (start === contiguous && start < prefix.length) {
      prefix.set(bytes.subarray(0, prefix.length - start), start);
      contiguous += bytes.length;
    }
    stats.chunksFetched++;
    stats.bytesFetched += bytes.length;
    return bytes;
  }
  // The legacy editing/navigation APIs need contiguous, original PDF bytes.
  // Materialize only on an explicit request for one of those APIs.
  async function all(signal) {
    if (total > maxMemory) throw new RangeError("Whole-document operation exceeds 128 MiB");
    const data = new Uint8Array(total);
    for (let at = 0; at < total; at += chunkSize)
      data.set(await read(at, Math.min(chunkSize, total - at), signal), at);
    return data;
  }
  return {stats, chunkSize, read, all, prefix};
}
