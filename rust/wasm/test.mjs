// SPDX-License-Identifier: MIT
// Bind the repository's unmodified tests to this SDK. For diagnostics, the
// named case suites invoke the same test functions independently so that
// one display-profile failure cannot hide unrelated semantic regressions.
import { readFile, writeFile } from "node:fs/promises";
import { spawnSync } from "node:child_process";
import { join } from "node:path";
import { scratch } from "./scratch.mjs";

const original = new URL("../../tests/", import.meta.url);
const sdk = new URL("./pdf.mjs", import.meta.url);
const wasm = new URL("./pkg/exreader_bg.wasm", import.meta.url);
const requested = process.argv.slice(2);
await scratch("wasm-tests-", runRequested);

async function runRequested(target) {
  for (const name of requested.length ? requested : ["streaming", "reader"]) {
    if (!["reader","streaming","cases","semantics"].includes(name))
      throw new Error("Expected reader, streaming, cases or semantics");
    const test = new URL(name === "streaming" ? "test_wasm_streaming.mjs" : "test_wasm_reader.mjs", original);
    const output = join(target, "test_wasm_" + name + ".mjs");
    let source = await readFile(test, "utf8");
    if (name === "cases" || name === "semantics") {
      const begin = source.indexOf("const sizes =");
      const fixtures = source.indexOf("const fixture =");
      const main = source.indexOf("for (const create of [createPDFEngine,createPDFWorkerEngine]) {");
      if (!(0 < begin && begin < fixtures && fixtures < main))
        throw new Error("Upstream reader test layout changed");
      source = source.slice(0,begin) + source.slice(fixtures, main)
        + "const display = " + (name === "cases") + ";\n" + runCases.toString() + "\nawait runCases();";
    }
    source = source.replaceAll("../wasm/pdf.mjs", sdk.href)
      .replaceAll("../wasm/exreader.wasm", wasm.href)
      .replaceAll("./pdf_feature_fixtures.mjs", new URL("./pdf_feature_fixtures.mjs", original).href)
      .replaceAll("import.meta.url", JSON.stringify(test.href));
    await writeFile(output, source);
    const result = spawnSync(process.execPath, [output, "--require-reader-pro"], {stdio:"inherit"});
    if (result.error) throw result.error;
    if (result.status !== 0) process.exitCode = 1;
  }
}

// Executed in the original test module's lexical environment.
async function runCases() {
  const {test} = await import("node:test");
  const digits = readFileSync(new URL("./fixtures/fonts/combine.ttf",import.meta.url));
  for (const create of [createPDFEngine,createPDFWorkerEngine]) {
    await test(create.name + " reader snapshots", async () => {
      assert.equal(await snapshots(create), "enriched");
    });
    for (const check of [
      checkAuthenticated, checkSignatures, checkCMaps, checkFragmentText,
      async function limitedFonts(pdf) { await checkDynamicForms(pdf,true); },
      checkDynamicForms,
      ...(display ? [
        async function annotations(pdf) { await checkFallback(create,pdf); },
        checkDisplayProfile, checkScannedPage, checkLargeFlate, checkLayers,
        async function radio(pdf) { await checkLayers(pdf,false); },
      ] : []),
    ]) {
      await test(create.name + " " + check.name, async () => {
        const pdf = await create({fallback:check === checkDynamicForms ? digits : font});
        try { await check(pdf); } finally { await pdf.destroy(); }
      });
    }
  }
  for (const check of [checkSignatures, checkDynamicForms, ...(display ? [checkLayers] : [])]) {
    await test("pool " + check.name, async () => {
      const pool = await createPDFWorkerPool({workers:2,fallback:[font,font]});
      try { await check(pool); } finally { await pool.destroy(); }
    });
  }
}
