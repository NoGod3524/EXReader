// SPDX-License-Identifier: MIT
// Build the static pages first. Input files stay on loopback.
import { runBrowserTests, capturePageErrors } from "../tests/pdf_browser.mjs";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { cpus, release } from "node:os";
import assert from "node:assert/strict";

const hash = path => createHash("sha256").update(readFileSync(path)).digest("hex");
const chrome = process.env.CHROME || "C:/Program Files/Google/Chrome/Application/chrome.exe";
await runBrowserTests(async (browser, origin) => {
  const record = {
    source: execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim(),
    platform: [process.platform, release(), cpus()[0].model], node: process.version,
    browser: browser.version(), browser_sha256: hash(chrome), node_sha256: hash(process.execPath),
    wasm: hash("build/pages-showcase/wasm/exreader.wasm"),
    times_ms: [],
  };
  for (let i = 0; i < 5; i++) {
    const page = await browser.newPage({ viewport: { width: 1100, height: 800 }, deviceScaleFactor: 2 });
    const errors = capturePageErrors(page);
    const inputs = new Map();
    const reads = [];
    page.on("response", r => {
      if (new URL(r.url()).pathname.endsWith(".pdf")) {
        reads.push(r.body().then(bytes => inputs.set(new URL(r.url()).pathname,
          createHash("sha256").update(bytes).digest("hex"))));
      }
    });
    async function ready(n) {
      await page.waitForFunction(n =>
        document.querySelector('#sheet[data-state="ready"]')?.dataset.page === String(n)
        && document.querySelector("#tiles canvas") && document.querySelector("#next:enabled"), n);
      return page.evaluate(() => new Promise(resolve => requestAnimationFrame(() =>
        requestAnimationFrame(() => resolve(performance.now())))));
    }
    await page.goto(origin + "/build/pages-showcase/lab.html");
    const first = await ready(1);
    const start = await page.evaluate(() => performance.now());
    await page.click("#next");
    const second = await ready(2);
    await Promise.all(reads);
    assert.deepEqual(errors, []);
    assert.ok(inputs.size);
    record.times_ms.push({ first, next: second-start, inputs: Object.fromEntries(inputs) });
    await page.close();
  }
  console.log(JSON.stringify(record, null, 2));
});
