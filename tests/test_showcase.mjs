// SPDX-License-Identifier: MIT
// Run standalone or alongside the PDF reader checks in one headless browser.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { readFile, readdir } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { createPDFEngine } from "../wasm/pdf.mjs";
import { capturePageErrors, runBrowserTests } from "./pdf_browser.mjs";

const python = process.platform === "win32" ? "python" : "python3";
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const fixture = "showcase/samples/interactive/field-notes.pdf";
const ready = (page, number = 1) => page.waitForFunction(n =>
  document.body?.dataset.ready && document.querySelector("#race:enabled") &&
  document.querySelector('#sheet[data-state="ready"]')?.dataset.page === String(n), number);

async function checkLinks(page) {
  const broken = await page.evaluate(async () => {
    const failures = [], urls = new Set();
    for (const link of document.querySelectorAll("a[href]")) {
      const url = new URL(link.href);
      if (url.origin !== location.origin) continue;
      if (url.pathname === location.pathname && url.search === location.search) {
        if (url.hash && !document.getElementById(url.hash.slice(1))) failures.push(url.href);
      } else {
        url.hash = "";
        urls.add(url.href);
      }
    }
    await Promise.all([...urls].map(async url => {
      const response = await fetch(url);
      if (!response.ok) failures.push(response.status + " " + url);
    }));
    return failures;
  });
  assert.deepEqual(broken, [], "Broken links from " + page.url());
}

async function compare(page, expectedName, pageNumber = 1) {
  await page.click("#race");
  await page.waitForFunction(([file, n]) =>
    window.showcaseResult?.document === file && !document.querySelector("#race").disabled &&
    (!n || window.showcaseResult.preview?.page === n), [expectedName, pageNumber], { timeout: 120000 });
  return page.evaluate(() => window.showcaseResult);
}

async function drop(page, data, name) {
  await page.evaluate(({ name, base64 }) => {
    const bytes = Uint8Array.from(atob(base64), c => c.charCodeAt(0));
    const transfer = new DataTransfer();
    transfer.items.add(new File([bytes], name, { type: "application/pdf" }));
    for (const type of ["dragenter", "dragover", "drop"]) {
      const event = new DragEvent(type, { dataTransfer: transfer, bubbles: true, cancelable: true });
      document.getElementById("drop").dispatchEvent(event);
      if (!event.defaultPrevented) throw Error("Default file navigation was not prevented");
    }
  }, { name, base64: data.toString("base64") });
  await ready(page);
  assert.equal(await page.inputValue("#sample"), "upload");
  assert.equal(await page.inputValue("#engine"), "wasm");
  assert(await page.isDisabled("#engine"));
  assert(await page.isHidden("#drop-hint"));
}

// Treat the published run as evidence. Timings on a different host may vary.
async function checkMeasurements(page) {
  const run = JSON.parse(await readFile("showcase/evidence/web-bench.json", "utf8"));
  const chart = JSON.parse(await page.textContent("#verification"));
  const readme = (await readFile("README.md", "utf8")).split("\n");
  assert.deepEqual([run.node, run.width, run.repeats], ["v24.19.0", 640, 5]);
  const median = values => values.sort((a, b) => a - b)[2];
  const times = ([open, render]) => open.toFixed(2) + " + " + render.toFixed(2) + " ms";
  const expected = { total_ms: [], open_ms: [], first_ms: [], peak_bytes: [] };
  const ratios = [];
  for (const [name, count, height] of [["atlas", 16, 440], ["shs", 36, 829], ["stream", 1, 440]]) {
    for (const engine of ["wasm", "pdfjs"]) {
      const rows = run.pages[name][engine];
      assert.equal(rows.length, 5);
      for (const row of rows) {
        assert.deepEqual([row.count, row.width, row.height], [count, 640, height]);
        assert(row.openMs > 0 && row.renderMs > 0 && row.peakKiB > 0);
      }
      const open = median(rows.map(row => row.openMs));
      const render = median(rows.map(row => row.renderMs));
      const rss = median(rows.map(row => row.peakKiB)) / 1024;
      // Retain the timer's 0.0001 ms resolution when adding component medians.
      assert.deepEqual(chart[name][engine], [+open.toFixed(4), +render.toFixed(4), rss]);
      expected.open_ms.push(+open.toFixed(2));
      expected.first_ms.push(+render.toFixed(2));
      expected.total_ms.push(+(open + render).toFixed(2));
      expected.peak_bytes.push(+rss.toFixed(1));
    }
    const { wasm, pdfjs } = chart[name];
    const ratio = (pdfjs[0] + pdfjs[1]) / (wasm[0] + wasm[1]);
    ratios.push(ratio);
    const row = readme.find(line => line.startsWith("| [") && line.includes("](showcase/samples/" + name + ".pdf)"));
    assert.deepEqual(row.split("|").slice(2, -1).map(s => s.trim()), [
      times(wasm), times(pdfjs), ratio.toFixed(2) + "×", wasm[2].toFixed(1) + " / " + pdfjs[2].toFixed(1) + " MiB",
    ]);
  }
  const range = Math.min(...ratios).toFixed(2) + "×–" + Math.max(...ratios).toFixed(2) + "×";
  assert(readme.some(line => line.includes("**" + range + "**")), "README timing range differs from its rows");
  for (const [metric, values] of Object.entries(expected)) {
    await page.selectOption("#metric", metric);
    const labels = await page.locator("#bars .plotline span").allTextContents();
    assert.deepEqual(labels.map(text => parseFloat(text.replaceAll(",", ""))), values, metric);
  }
  assert.equal(parseFloat(await page.innerText("#rss-native")), expected.peak_bytes[0]);
  assert.equal(parseFloat(await page.innerText("#rss-js")), expected.peak_bytes[1]);
  console.log("README and chart match all 30 recorded Node processes");
}

async function checkLanding(page, base) {
  await page.goto(pathToFileURL(resolve("showcase/landing.html")).href);
  await page.click("#open-lab");
  assert(await page.isVisible("#launch"));
  await page.goto(base + "index.html");
  await page.waitForFunction(() => document.querySelector("#plate").naturalWidth === 640);
  await checkLinks(page);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  for (const lang of ["python", "node", "cmake", "worker", "c"]) {
    await page.click("#tab-" + lang);
    assert(await page.isVisible("#code-" + lang));
  }

  await checkMeasurements(page);
  // The earlier dataset retains the medians in the dated parity report.
  await page.selectOption("#dataset", "parity");
  const report = await readFile("docs/reports/PDFJS_PARITY_REPORT.md", "utf8");
  const data = JSON.parse(await page.textContent("#parity"));
  const lines = report.split("\n");
  for (const key of ["atlas", "shs", "stream"]) {
    const parseRow = engine => {
      const line = lines.find(l => l.startsWith(`| ${key} | ${engine} |`));
      assert(line, `Missing parity row for ${key} (${engine})`);
      return line.split("|").slice(3, 6).map(v => parseFloat(v.trim()));
    };
    assert.deepEqual([data[key].wasm, data[key].pdfjs], [parseRow("EXReader WASM"), parseRow("PDF.js")]);
  }
  assert.equal(await page.locator(".barrow").count(), 3);
  assert.match(await page.innerText("#bars"), /31\.37 ms/);
  await page.selectOption("#metric", "peak_bytes");
  assert.match(await page.innerText("#bars"), /60\.5 MiB/);
  await page.selectOption("#dataset", "audit");
  assert.equal(await page.locator(".barrow").count(), 11);
  await page.selectOption("#dataset", "races");
  await page.selectOption("#metric", "peak_bytes");
  assert.match(await page.innerText("#bars"), /MB/);
  await page.click("#theme");
  assert.equal(await page.getAttribute("html", "data-theme"), "dark");
  await page.click("#plate-next");
  await page.waitForSelector("#live-plate:visible");
  assert.equal(await page.innerText("#plate-page"), "02 / 16");
  await page.click("#open-lab");
  await page.waitForURL(base + "lab.html");
  await ready(page);
  await checkLinks(page);
  assert.equal(await page.getAttribute("html", "data-theme"), "dark");
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
}

async function checkReader(page) {
  await page.setViewportSize({ width: 320, height: 844 });
  await ready(page);
  assert(await page.evaluate(() => {
    const toolbar = document.querySelector(".toolbar").getBoundingClientRect();
    return [...document.querySelectorAll(".toolbar button")].every(button => {
      const box = button.getBoundingClientRect();
      return !box.width || (box.left >= toolbar.left && box.right <= toolbar.right);
    });
  }), "Narrow reader toolbar buttons exceed the panel");
  await page.setViewportSize({ width: 1280, height: 840 });
  await page.click("#zoom-label");
  await ready(page);
  assert.match(await page.innerText("#tile-info"), /2× pixel density/);
  const paint = await page.evaluate(() => {
    const canvases = Array.from(document.querySelectorAll("#tiles canvas"));
    const range = document.createRange();
    range.selectNodeContents(document.querySelector("#text-layer"));
    const selection = getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    return {
      count: canvases.length,
      bounded: canvases.every(c => c.width <= 768 && c.height <= 768),
      pixels: canvases.reduce((sum, c) => sum + c.width * c.height, 0),
      selected: selection.toString(),
    };
  });
  assert.match(paint.selected, /Tidal harmonics/);
  assert(paint.bounded && paint.count > 1);
  assert.equal(paint.pixels, 1280 * 880);
  await page.evaluate(() => {
    for (let i = 0; i < 7; i++) document.querySelector("#zoom-in").click();
  });
  await ready(page);
  const first = await page.locator("#tiles canvas").first().evaluate(c => c.style.left);
  await page.evaluate(() => document.querySelector("#viewport").scrollTo(1e6, 1e6));
  await page.waitForFunction(left =>
    [...document.querySelectorAll("#tiles canvas")].every(c => c.style.left !== left) &&
    document.querySelector("#tiles canvas"), first);
  await ready(page);
  assert(await page.evaluate(() => {
    const sheet = document.querySelector("#sheet");
    const total = [...sheet.querySelectorAll("canvas")].reduce((sum, c) => sum + c.width * c.height, 0);
    return total < sheet.offsetWidth * sheet.offsetHeight * devicePixelRatio ** 2;
  }));
  await page.click("#fit");
  await page.click("#outline");
  await page.click('#page-list [aria-label="Page 2"]');
  await ready(page, 2);
  await page.click("#inspect");
  assert.match(await page.innerText("#geometry"), /640 × 440 pt/);
  await page.fill("#page", "1");
  await page.press("#page", "Enter");
  await ready(page);
  await page.click("#theme");
  assert.equal(await page.getAttribute("html", "data-theme"), "light");
}

async function checkForm(page) {
  await page.click("#demo");
  await ready(page);
  assert.equal(await page.locator("#form-fields form").count(), 3);
  assert.match(await page.innerText("#panel-title"), /Form fields/);
  await page.setViewportSize({ width: 790, height: 840 });
  await page.setViewportSize({ width: 1280, height: 840 });
  assert(await page.isVisible("#forms-panel"), "Resizing lost the active field editor");
  await page.click("#outline");
  await page.getByRole("button", { name: /Contour plate/ }).click();
  await ready(page, 2);
  const external = page.locator('#annotation-layer a[href^="https://"]');
  assert.equal(await external.getAttribute("rel"), "noopener noreferrer");
  await page.click('#annotation-layer a[href="#page=1"]');
  await ready(page);
  await page.click("#close-drawer");
  await ready(page);
  const widget = page.locator('#widget-layer button[aria-label="Edit Station"]');
  assert(await widget.evaluate(b => {
    const sheet = document.getElementById("sheet").getBoundingClientRect();
    const box = b.getBoundingClientRect();
    return Math.abs((box.x - sheet.x) / sheet.width - 36 / 640) < .005 &&
      Math.abs((box.y - sheet.y) / sheet.height - (440 - 194) / 440) < .005;
  }), "Widget and PDF coordinates do not match");
  await widget.click();
  const station = page.getByLabel("Station", { exact: true });
  assert(await station.evaluate(el => document.activeElement === el));
  await station.fill("x".repeat(29));
  await page.locator("#form-fields button").first().click();
  await page.waitForFunction(() => !document.querySelector("#race").disabled);
  assert(await page.isDisabled("#download"), "A rejected edit must not enable download");
  assert((await page.innerText("#form-status")).length > 0);
  await station.fill("West bank");
  await page.selectOption('#form-fields select[name="Tide"]', "Slack");
  for (let i = 0; i < 3; i++) {
    if (i === 2) await page.check('#form-fields input[name="Reviewed"]');
    await page.locator("#form-fields button").nth(i).click();
    await ready(page);
    assert.match(await page.innerText("#form-status"), /updated/);
  }

  const download = page.waitForEvent("download");
  await page.click("#download");
  const saved = await download;
  const bytes = await readFile(await saved.path());
  const original = await readFile(fixture);
  assert.equal(saved.suggestedFilename(), "field-notes-edited.pdf");
  assert(bytes.length > original.length && bytes.subarray(0, original.length).equals(original));
  const pdf = await createPDFEngine();
  try {
    assert.equal(pdf.open(bytes), 2);
    assert.deepEqual(pdf.formFields(0).map(f => f.values[0]), ["West bank", "Slack", "Yes"]);
    assert.equal(pdf.outline()[1].page, 1);
  } finally {
    pdf.destroy();
  }
  const run = await compare(page, "field-notes.pdf");
  assert.equal(run.sha256, sha(bytes), "The lab compared an older revision");
  assert.deepEqual(run.errors, []);
  await page.click("#next");
  await page.waitForFunction(() => window.showcaseResult?.preview?.page === 2);
  await page.click("#demo");
  await ready(page);
  assert(await page.isVisible("#forms-panel"), "Show fields must return to the editable page");
  assert.equal(await station.inputValue(), "West bank");
}

async function checkPrivatePDF(page) {
  const links = await readFile("tests/fixtures/pdf-reader-links.pdf");
  await drop(page, links, "local-links.pdf");
  assert.equal(await page.locator("#annotation-layer a").count(), 3);
  assert.equal(await page.locator('#annotation-layer [href^="javascript:"]').count(), 0);
  await page.click("#outline");
  assert.match(await page.innerText("#bookmarks"), /Home/);
  await page.setInputFiles("#upload", { name: "broken.pdf", mimeType: "application/pdf", buffer: Buffer.from("Not PDF") });
  const bad = await compare(page, "broken.pdf", 0);
  assert.equal(bad.errors.length, 2);
  assert.equal(bad.speedup, null);
  await page.setInputFiles("#upload", "tests/fixtures/pdf-reader-text.pdf");
  await ready(page);
  assert.equal(await page.textContent("#text-layer"), "Hello EXReader");
  await drop(page, await readFile(fixture), "local-private.pdf");
  await checkRun(page, "local-private.pdf", "wasm", sha(await readFile(fixture)));
}

async function checkRun(page, name, engine, expectedHash) {
  const run = await compare(page, name);
  assert.equal(run.engine, engine);
  assert.equal(run.sha256, expectedHash);
  assert.deepEqual(run.errors, []);
  assert(run.comparable && run.speedup > 0);
  assert.equal(run.pdfjs.version, "6.5.438");
  assert(run.pdfjs.real_worker);
  for (const side of [run.exreader, run.pdfjs]) {
    assert.equal(side.page_ms.length, side.pages);
    assert.equal(side.deck_ms, side.page_ms.reduce((a, b) => a + b, 0));
    assert(side.heap_bytes > 0 || side.peak_bytes > 0 || !await page.evaluate(() => !!performance.memory));
  }
  assert(run.preview.exreader_nonwhite_pixels && run.preview.pdfjs_nonwhite_pixels);
  await page.check("#overlay");
  assert(await page.isVisible("#diff"));
  await page.uncheck("#overlay");
  if (engine === "wasm") {
    await page.click("#extract");
    await page.waitForSelector("#extracted:visible");
    assert((await page.innerText("#extracted")).length > 0);
  }
  const exported = page.waitForEvent("download");
  await page.click("#export");
  const result = JSON.parse(await readFile(await (await exported).path(), "utf8"));
  assert.deepEqual(result, run);
  await page.click("#next");
  await page.waitForFunction(() => window.showcaseResult?.preview?.page === 2);
  await page.click("#back-reader");
  await ready(page, 2);
}

export async function testShowcase(browser, origin) {
  const runtime = await readFile("showcase/runtime/windows-x64/exreader.dll");
  for (const prefix of ["C:/Users/", "C:\\Users\\", "/home/runner/", "/Users/runner/"]) {
    for (const encoding of ["utf8", "utf16le"])
      assert.ok(!runtime.includes(Buffer.from(prefix, encoding)), "Local build path in the Windows runtime");
  }
  execFileSync(python, ["showcase/build_pages.py"], { stdio: "inherit", windowsHide: true });
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, colorScheme: "light", deviceScaleFactor: 2 });
  const errors = capturePageErrors(page), writes = [], outside = [], fonts = new Set();
  const server = spawn(python, ["-u", "showcase/server.py", "--port", "0"], {
    windowsHide: true, stdio: ["ignore", "pipe", "inherit"],
  });
  try {
    const [line] = await once(server.stdout, "data", { signal: AbortSignal.timeout(45000) });
    const local = new URL(line.toString().match(/http:\/\/127\.0\.0\.1:\d+\/showcase\/index.html/)[0]);
    page.on("request", r => {
      if (!/^https?:/.test(r.url())) return;
      if (r.url().includes("/pdfjs/standard_fonts/")) fonts.add(new URL(r.url()).pathname.split("/").pop());
      if (![origin, local.origin].includes(new URL(r.url()).origin)) outside.push(r.url());
      if (r.method() !== "GET" || r.postDataBuffer() || r.url().includes("local-private")) {
        writes.push([r.method(), r.url(), r.postDataBuffer()?.length || 0]);
      }
    });
    const base = origin + "/build/pages-showcase/";
    for (const name of ["PDFJS_PARITY_REPORT.md", "SHOWCASE_REPORT.md"]) {
      const source = await readFile("docs/reports/" + name);
      for (const site of [base, local.origin + "/"]) {
        for (const path of [name, "docs/reports/" + name]) {
          const response = await page.request.get(site + path);
          assert.equal(response.status(), 200, site + path);
          assert.deepEqual(await response.body(), source, site + path);
        }
      }
    }
    await checkLanding(page, base);
    await checkReader(page);
    const bundled = (await readdir("build/pages-showcase/pdfjs/standard_fonts")).filter(s => /\.(ttf|pfb)$/.test(s));
    assert.equal(bundled.length, 14);
    assert.deepEqual(fonts, new Set(bundled), "Reader must load the local Standard 14 set");
    await checkForm(page);
    await checkRun(page, "field-notes.pdf", "wasm", (await page.evaluate(() => window.showcaseResult)).sha256);
    assert.deepEqual(writes, []);
    console.log("Static export, portable landing, 2× tiles, navigation and incremental editing passed");

    for (const url of [base + "evidence/charts.html", new URL("evidence/charts.html", local),
                       new URL("landing.html", local)]) {
      await page.goto(String(url));
      await page.waitForSelector(".barrow");
      await checkLinks(page);
    }
    await page.goto(local.href);
    await ready(page);
    await checkLinks(page);
    if (await page.isEnabled("#engine")) {
      await page.selectOption("#engine", "native");
      await checkRun(page, "atlas.pdf", "native", sha(await readFile("showcase/samples/atlas.pdf")));
      assert(writes.length > 0 && writes.every(([method, url, length]) =>
        method === "POST" && url.includes("/api/native/") && length === 0));
      writes.length = 0;
    }
    await checkPrivatePDF(page);
    assert.deepEqual(writes, [], "A private document triggered a network write");
    assert.deepEqual(outside, [], "An external dependency was requested");
    assert.deepEqual(errors, [], "Console, page or HTTP errors");
    console.log("Loopback, drop, private comparison, safe links, invalid-file recovery and JSON export passed");
    console.log("Showcase errors", errors.length, "External requests", outside.length, "Private writes", writes.length);
  } finally {
    server.kill();
    await page.close();
  }
}

if (import.meta.main) await runBrowserTests(testShowcase);
