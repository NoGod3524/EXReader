// SPDX-License-Identifier: MIT
// Share one headless browser and loopback origin across the web checks.
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { extname, resolve } from "node:path";

const { chromium, firefox } = createRequire(resolve("build/package.json"))("playwright-core");
const types = {
  ".css": "text/css", ".html": "text/html; charset=utf-8", ".js": "text/javascript",
  ".json": "application/json", ".mjs": "text/javascript", ".pdf": "application/pdf",
  ".png": "image/png", ".wasm": "application/wasm",
};

async function serve(req, res) {
  try {
    const path = new URL(req.url, "http://localhost").pathname;
    if (path === "/") {
      res.setHeader("Content-Type", "text/html");
      res.end('<!doctype html><link rel="icon" href="data:,"><body></body>');
      return;
    }
    if (!/^\/(wasm|showcase|build\/parity\/cases|build\/pages-showcase)\/[a-zA-Z0-9._/-]+$/.test(path) ||
        path.includes("..")) throw new Error("Unknown path");
    const data = await readFile(resolve("." + path));
    res.setHeader("Content-Type", types[extname(path)] || "application/octet-stream");
    const range = /^bytes=(\d+)-(\d+)$/.exec(req.headers.range ?? "");
    if (range && path.endsWith(".pdf")) {
      const start = Number(range[1]), end = Math.min(Number(range[2]), data.length - 1);
      if (start > end) { res.writeHead(416).end(); return; }
      res.writeHead(206, {"Accept-Ranges":"bytes", "Content-Range":"bytes "+start+"-"+end+"/"+data.length});
      res.end(data.subarray(start,end+1));
    } else res.end(data);
  } catch {
    res.writeHead(404);
    res.end();
  }
}

export function capturePageErrors(page) {
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  page.on("console", m => { if (m.type() === "error") errors.push(m.text()); });
  page.on("response", r => { if (r.status() >= 400) errors.push(r.status() + " " + r.url()); });
  return errors;
}

export function runBrowserTests(...tests) {
  return runInBrowser("chrome",...tests);
}

export async function runInBrowser(name,...tests) {
  if (!["chrome","firefox"].includes(name)) throw new Error("Unknown browser");
  const server = createServer(serve);
  let browser;
  try {
    await new Promise((ok, fail) => server.once("error", fail).listen(0, "127.0.0.1", ok));
    const origin = "http://127.0.0.1:" + server.address().port;
    browser = name==="firefox" ? await firefox.launch({headless:true, timeout:45000}) : await chromium.launch({
      executablePath: process.env.CHROME || (process.platform === "win32"
        ? "C:/Program Files/Google/Chrome/Application/chrome.exe" : "google-chrome"),
      headless: true, chromiumSandbox: true, timeout: 45000,
      args: ["--disable-background-networking"],
    });
    for (const test of tests) await test(browser, origin);
  } finally {
    server.close();
    await browser?.close();
  }
}
