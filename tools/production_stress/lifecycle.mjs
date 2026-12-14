// SPDX-License-Identifier: MIT
// Run from the repository root. JSON Lines on stdout survives interruptions.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync} from "node:fs";
import os from "node:os";
import {setTimeout as delay} from "node:timers/promises";
import {pdfBytes} from "../../tests/pdf_feature_fixtures.mjs";
import {createPDFEngine, createPDFWorkerEngine} from "../../wasm/pdf.mjs";

const mode = process.argv[2] ?? "smoke";
assert.ok(["smoke", "cycles", "reading"].includes(mode), "Expected smoke, cycles or reading");
const full = mode === "cycles";
const git = (...args) => execFileSync("git", args, {encoding:"utf8"}).trim();
const sha = data => createHash("sha256").update(data).digest("hex");
const read = path => new Uint8Array(readFileSync(path));
const formPath = "showcase/samples/interactive/field-notes.pdf";
const fontPath = "bindings/assets/NotoSans-Regular.ttf";
const form = read(formPath), fallback = read(fontPath);
const files = [formPath, fontPath, "tools/production_stress/lifecycle.mjs", "tests/pdf_feature_fixtures.mjs",
  "cmake/deps.cmake", "wasm/CMakeLists.txt", ...git("ls-files", "wasm/*.mjs", "wasm/exreader.*").split("\n")];
const hashes = Object.fromEntries(files.map(path => [path, sha(read(path))]));
const paths = ["1 0 0 rg 0 0 96 96 re f", "0 0 1 rg 0 0 96 96 re f"];
const pages = pdfBytes([
  "<< /Type /Catalog /Pages 2 0 R >>",
  "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 96 96] /Resources << >> >>",
  ...[5,6].map(n => "<< /Type /Page /Parent 2 0 R /Contents " + n + " 0 R >>"),
  ...paths.map(s => "<< /Length " + s.length + " >>\nstream\n" + s + "\nendstream"),
]);
const start = performance.now();
const log = data => console.log(JSON.stringify({elapsedMs:Math.round(performance.now()-start), ...data}));
log({mode, utc:new Date().toISOString(), head:git("rev-parse","HEAD"),
  modified:git("status","--porcelain","--",...files).split("\n").filter(Boolean),
  platform:[process.platform,os.release(),process.arch], cpu:os.cpus()[0].model,
  logical:os.cpus().length, ramBytes:os.totalmem(), runtime:process.versions,
  compiler:"checked-in wasm, documented Emscripten 4.0.21, build provenance NOT VERIFIED",
  nodeSha256:sha(readFileSync(process.execPath)), hashes, syntheticSha256:sha(pages)});

// Observe only this process's direct module. Restore the loader before any Worker starts.
let memory;
async function direct() {
  const original = WebAssembly.instantiate;
  try {
    WebAssembly.instantiate = async (...args) => {
      const result = await original(...args);
      memory = Object.values((result.instance ?? result).exports).find(v => v instanceof WebAssembly.Memory);
      return result;
    };
    return await createPDFEngine({fallback});
  } finally {
    WebAssembly.instantiate = original;
  }
}
const pdf = await direct();
assert.ok(memory && pdf.extended);
function sample(phase, count) {
  const active = process.getActiveResourcesInfo();
  const ports = active.filter(name => name === "MessagePort").length;
  const heap = memory.buffer.byteLength;
  log({phase, count, heap, ports, ...process.memoryUsage(), maxRssKiB:process.resourceUsage().maxRSS});
  assert.equal(ports, 0, "active Worker port after teardown");
  assert.ok(heap <= 536870912, "WASM linear memory exceeds the SDK maximum");
}
async function cycles(phase, count, perform) {
  const interval = Math.max(1,Math.ceil(count/10));
  sample(phase,0);
  let steady;
  for (let i=1; i<=count; i++) {
    await perform(i);
    if (i===interval) steady = memory.buffer.byteLength;
    if (i%interval===0 || i===count) sample(phase,i);
  }
  assert.equal(memory.buffer.byteLength, steady, phase+" grew linear memory after warmup");
}
function checkColor(bitmap, page) {
  assert.equal(bitmap.rgba.length, 96*96*4);
  const color = page ? [0,0,255,255] : [255,0,0,255];
  assert.deepEqual(Array.from(bitmap.rgba.subarray(0,4)), color);
  assert.deepEqual(Array.from(bitmap.rgba.subarray(-4)), color);
}
function station(fields) {
  return fields.find(item => item.name==="Station").values[0];
}
async function isolated(id, barrier) {
  const worker = await createPDFWorkerEngine({fallback});
  try {
    await worker.open(form);
    const value = "Reader "+id;
    await worker.setFormField("Station",value);
    await barrier();
    const controller = new AbortController();
    const active = worker.render(0,96);
    const cancelled = worker.render(1,96,{signal:controller.signal});
    controller.abort();
    await Promise.all([active,assert.rejects(cancelled,{name:"AbortError"})]);
    assert.equal(station(await worker.formFields(0)),value);
    await worker.close();
    assert.equal(worker.pageCount,0);
  } finally {
    await worker.destroy();
  }
}
async function concurrent(n) {
  const ready = Promise.withResolvers();
  let arrived=0;
  function barrier() {
    if (++arrived===n) ready.resolve();
    return ready.promise;
  }
  const tasks = Array.from({length:n}, (_,i) => isolated(i,barrier));
  try {
    await Promise.all(tasks);
  } finally {
    ready.resolve();
    await Promise.allSettled(tasks);
  }
  sample("concurrent",n);
}
async function workload() {
  await cycles("openClose", full?10000:20, () => {
    assert.equal(pdf.open(form),2);
    pdf.close();
    assert.equal(pdf.pageCount,0);
  });
  pdf.open(pages);
  await cycles("navigate", full?100000:100, i => checkColor(pdf.render(i%2,96),i%2));
  pdf.close();
  pdf.open(form);
  const tiles = new Map();
  await cycles("zoomPan", full?10000:32, i => {
    const k=i%16, scale=1+(k%4);
    const result = pdf.renderTile(k%2,{x:32*k,y:16*k,w:64,h:64,scale});
    assert.equal(result.rgba.length,64*64*4);
    const digest = sha(result.rgba);
    if (!tiles.has(k)) tiles.set(k,digest);
    assert.equal(digest,tiles.get(k));
  });
  assert.ok(new Set(tiles.values()).size>1);
  log({tiles:Object.fromEntries(tiles)});
  pdf.close();
  await cycles("editSaveReopen", full?1000:10, i => {
    pdf.open(form);
    assert.equal(station(pdf.formFields(0)),"North inlet");
    const value = "Station "+i;
    pdf.setFormField("Station",value);
    const saved = pdf.save();
    assert.throws(() => pdf.setFormField("Station","X".repeat(29)));
    assert.equal(sha(pdf.save()),sha(saved));
    pdf.close();
    pdf.open(saved);
    assert.equal(station(pdf.formFields(0)),value);
    pdf.close();
  });
  for (const n of [1,2,4,8]) await concurrent(n);
  await cycles("worker",full?1000:5,async i => {
    const worker = await createPDFWorkerEngine();
    try {
      assert.equal(await worker.open(pages),2);
      checkColor(await worker.render(i%2,96),i%2);
      await worker.close();
    } finally {
      await worker.destroy();
    }
  });
}
async function reading() {
  pdf.open(form);
  const began=performance.now();
  let count=0;
  while (performance.now()-began < 86400000) {
    const page=pdf.render(count%2,640);
    assert.equal(page.rgba.length,640*440*4);
    if (++count%60===0) sample("reading",count);
    await delay(1000);
  }
  log({readingMs:performance.now()-began, count});
}
try {
  if (mode==="reading") await reading();
  else await workload();
  assert.equal(sha(form),hashes[formPath]);
  assert.equal(sha(fallback),hashes[fontPath]);
} finally {
  pdf.destroy();
}
sample("finished",1);
