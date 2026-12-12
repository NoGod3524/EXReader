// SPDX-License-Identifier: MIT
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
const require = createRequire(resolve("build/package.json"));
const canvas = require("@napi-rs/canvas");
for (const key of ["DOMMatrix", "ImageData", "Path2D"]) globalThis[key] = canvas[key];
// The browser distribution uses the standard typed-array codecs absent in Node 24.
Uint8Array.prototype.toHex ??= function () { return Buffer.from(this).toString("hex"); };
Uint8Array.prototype.toBase64 ??= function () { return Buffer.from(this).toString("base64"); };
Uint8Array.fromBase64 ??= value => new Uint8Array(Buffer.from(value,"base64"));
for (const proto of [Map.prototype,WeakMap.prototype]) {
  proto.getOrInsertComputed ??= function (key, factory) {
    if (!this.has(key)) this.set(key,factory(key));
    return this.get(key);
  };
  proto.getOrInsert ??= function (key,value) {
    if (!this.has(key)) this.set(key,value);
    return this.get(key);
  };
}
const pdfjs = await import(pathToFileURL(resolve("build/pdfjs/build/pdf.min.mjs")));
pdfjs.GlobalWorkerOptions.workerSrc = pathToFileURL(resolve("build/pdfjs/build/pdf.worker.min.mjs")).href;
export { canvas, pdfjs };
