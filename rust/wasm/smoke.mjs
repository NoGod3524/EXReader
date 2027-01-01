// SPDX-License-Identifier: MIT
// Node integration checks. Optionally load an unpacked npm artifact.
import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import {pathToFileURL} from "node:url";
import {sdkEntry} from "./scratch.mjs";
import {dynamicForms, invoiceXfa, pdfBytes} from "../../tests/pdf_feature_fixtures.mjs";

const entry = process.argv[2] ? pathToFileURL(process.argv[2]) : sdkEntry;
const {createPDFEngine, createPDFWorkerEngine, createPDFWorkerPool} = await import(entry);
const wasm = await readFile(new URL("./pkg/exreader_bg.wasm", entry));
assert.ok(WebAssembly.validate(wasm));
const fixture = async path => new Uint8Array(await readFile(new URL("../../tests/fixtures/" + path, import.meta.url)));
const text = await fixture("pdf-reader-text.pdf");
const links = await fixture("pdf-reader-links.pdf");
const form = await fixture("pdf-reader-form.pdf");
const encrypted = await fixture("pdf-crypto/r6-inspect.pdf");
const fallback = await fixture("fonts/fallback.ttf");
const redInk = await fixture("pdf-color/cmyk-fill.pdf");
function calculated(script) {
  return pdfBytes([
    "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R] /CO [5 0 R] >> >>",
    "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 40] /Annots [4 0 R 5 0 R] >>",
    "<< /FT /Tx /Subtype /Widget /Rect [0 0 90 24] /T (units) /V (2) >>",
    "<< /FT /Tx /Subtype /Widget /Rect [100 0 190 24] /T (price) /Ff 1 /V (5) " +
      "/AA << /C << /S /JavaScript /JS 6 0 R >> >> >>",
    "<< /Length " + script.length + " >>\nstream\n" + script + "\nendstream",
  ]);
}
const originalText = text.slice();
const tile = {x:3, y:5, w:36, h:24, scale:2};
const collection = await fixture("fonts/collection.ttc");
const atlas = await readFile(new URL("../../showcase/samples/atlas.pdf", import.meta.url));
const first = await createPDFEngine({fallback});
try {
  assert.equal(first.open(text), 1);
  assert.equal(first.text(0), "Hello EXReader");
  const full = first.render(0, 320);
  assert.equal(full.width, 320);
  assert.equal(full.height, 200);
  assert.equal(full.rgba.length, 256000);
  assert.ok(full.rgba instanceof Uint8ClampedArray);
  assert.ok(full.rgba.some(v => v < 255));
  const cropped = first.renderTile(0, tile);
  for (let y = 0; y < tile.h; ++y) {
    const pos = 4 * ((y + tile.y) * full.width + tile.x);
    assert.deepEqual(cropped.rgba.slice(y * tile.w * 4, (y+1) * tile.w * 4), full.rgba.slice(pos, pos + tile.w * 4));
  }
  for (const create of [createPDFEngine, createPDFWorkerEngine]) {
    await assert.rejects(create({fallback:[{data:collection,faceIndex:-1}]}), /face index/);
    await assert.rejects(create({fallback:[{data:collection,faceIndex:500}]}));
    const pdf = await create({fallback:[fallback, {data:collection, faceIndex:1}], wasmBinary: wasm});
    try {
      assert.equal(await pdf.open(text), 1);
      assert.deepEqual(await pdf.render(0, 320), full);
      await assert.rejects(async () => pdf.open(new Uint8Array([0])));
      assert.equal(await pdf.text(0), "Hello EXReader");
      assert.deepEqual((await pdf.textLayer(0)).words.map(w => w.text), ["Hello", "EXReader"]);
      assert.equal((await pdf.pageInfo(0)).width, 160);
      assert.equal(typeof await pdf.metadata(), "object");
      await assert.rejects(async () => pdf.render(0, NaN));
      await assert.rejects(async () => pdf.text(-1));
      await assert.rejects(async () => pdf.renderTile(0, {...tile, x:-1}));
      await assert.rejects(async () => pdf.open(text, {password:"x".repeat(1025)}));
      await assert.rejects(async () => pdf.textLayer(0, {signal: AbortSignal.abort()}), {name:"AbortError"});
      await pdf.open(atlas);
      const positioned = await pdf.textLayer(0);
      const buffer = Buffer.from(positioned.text);
      let end = 0, separators = "";
      for (const span of positioned.spans) {
        assert.equal(buffer.subarray(span.start, span.end).toString(), span.text);
        separators += buffer.subarray(end, span.start).toString();
        end = span.end;
      }
      assert.equal(separators, " \n\n ");
      await pdf.open(links);
      assert.deepEqual((await pdf.links(0)).map(item => item.uri ?? item.page), ["https://example.org/", 0, 0]);
      assert.equal((await pdf.outline())[0].title, "Home");
      assert.equal((await pdf.structure())[0].alt, "Red and blue rectangles");
      // Include thin paths and transformed graphics crossing tile boundaries.
      const page = await pdf.render(0, 320);
      const clip = {x:12, y:49, w:43, h:32, scale:2};
      const patch = await pdf.renderTile(0, clip);
      for (let y = 0; y < clip.h; ++y) {
        const pos = 4 * ((y + clip.y) * page.width + clip.x);
        assert.deepEqual(patch.rgba.slice(4 * y * clip.w, 4 * (y + 1) * clip.w),
          page.rgba.slice(pos, pos + clip.w * 4));
      }
      await pdf.open(form);
      const saved = await pdf.setFormField("name", "AVa");
      assert.deepEqual(saved.slice(0, form.length), form);
      await assert.rejects(async () => pdf.setFormField("name", "x".repeat(100)));
      assert.deepEqual(await pdf.save(), saved);
      await pdf.open(saved);
      assert.equal((await pdf.formFields(0))[0].values[0], "AVa");
      const order = calculated("event.value=Math.round(2.5*this.getField('units').value);");
      await pdf.open(order);
      await assert.rejects(async () => pdf.setCalculatedFormFields({units:"5"}), /lacks a glyph/);
      assert.deepEqual(await pdf.save(), order);
      const unsafe = calculated("event.value = 1; app.alert('blocked');");
      await pdf.open(unsafe);
      await assert.rejects(async () => pdf.setCalculatedFormFields({units:"5"}));
      assert.deepEqual(await pdf.save(), unsafe);
      await pdf.open(redInk);
      const [r,g,b,a] = (await pdf.render(0,16)).rgba;
      assert.ok(r > 150 && r < 255 && g < 100 && b < 100 && a === 255,
        "Expected profile-mapped print red, received " + [r,g,b,a].join(","));
      await pdf.open(invoiceXfa({xdp: true}));
      const fields = await pdf.xfaLayout();
      assert.equal(fields[6].value, "16.5");
      assert.equal((await pdf.previewXfaFields({[fields[3].templatePath]:"6"}))[6].value, "30");
      await pdf.setCalculatedXfaFields({[fields[3].path]:"4"});
      assert.equal((await pdf.xfaLayout())[6].value, "21");
      await pdf.open(dynamicForms().bytes);
      const [value] = await pdf.xfaFields();
      await pdf.setXfaFields({[value.path]:"42"});
      assert.equal((await pdf.xfaFields())[0].value, "42");
      await assert.rejects(async () => pdf.open(encrypted, {password:"wrong"}));
      await pdf.open(encrypted, {password:"reader"});
      const [layer] = await pdf.ocgs();
      assert.equal(layer.name, "Diagram");
      assert.equal((await pdf.signatures())[0].fieldName, "Approval");
      assert.equal((await pdf.verifySignature(0)).status, "unsigned");
      await pdf.close();
      assert.equal(pdf.pageCount, 0);
    } finally { await pdf.destroy(); }
    const calculator = await create({fallback:await fixture("fonts/combine.ttf")});
    try {
      await calculator.open(calculated("event.value=Math.round(2.5*this.getField('units').value);"));
      const revision = await calculator.setCalculatedFormFields({units:"5"});
      await calculator.open(revision);
      assert.deepEqual((await calculator.formFields(0)).map(f=>f.values[0]), ["5","13"]);
    } finally { await calculator.destroy(); }
    console.log(create.name, "passed");
  }
  const pool = await createPDFWorkerPool({workers:2, fallback});
  try {
    await pool.open(text);
    const [bitmap, words] = await Promise.all([pool.renderTile(0,tile), pool.textLayer(0)]);
    assert.deepEqual(bitmap, cropped);
    assert.deepEqual(words, first.textLayer(0));
  } finally { await pool.destroy(); }
  assert.deepEqual(text, originalText);
  assert.deepEqual(first.render(0,320), full);
  assert.ok(WebAssembly.validate(wasm));
  console.log("Two-worker pool and buffer ownership passed", wasm.length, "bytes");
} finally { first.destroy(); }
