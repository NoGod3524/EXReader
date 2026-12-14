// SPDX-License-Identifier: MIT
// Run against a locally installed native npm tarball. Reuse its bridge for both JS clients.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { cpus, release } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const client = resolve(process.argv[2]);
const sdk = join(client, 'node_modules/exreader');
const native = join(sdk, 'native');
process.env.EXREADER_NODE_NATIVE_DIR = native;
const base = 'c82d84150d04888b2c7b07f9a26be5c3051587a8';
const git = (...args) => execFileSync('git', args, { cwd: root, windowsHide: true, encoding: 'utf8' });
const old = join(client, 'original.mjs');
writeFileSync(old, git('show', base + ':bindings/node/src/index.mjs'));
const current = join(sdk, 'src/index.mjs');
const clients = [await import(pathToFileURL(old)), await import(pathToFileURL(current))];
const fixture = join(root, 'bindings/python/tests/bookmarks.pdf');
const hash = data => createHash('sha256').update(data).digest('hex');
const files = [old, current, fixture, ...['libexreader.dll', 'exreader-node.exe', 'NotoSans-Regular.ttf']
  .map(file => join(native, file))];
const output = {
  baseline_js: base, candidate: git('rev-parse', 'HEAD').trim(), node: process.version,
  runtime: [release(), process.arch, cpus()[0].model], start: new Date().toISOString(),
  files: Object.fromEntries(files.map(file => [file.split(/[\\/]/).at(-1), hash(readFileSync(file))])),
  trials_ms: [],
};
const records = async sdk => {
  const times = {};
  const measure = async (title, task) => {
    const start = performance.now();
    const value = await task();
    times[title] = performance.now() - start;
    return value;
  };
  const doc = await measure('open', () => sdk.openDocument(fixture));
  assert.equal(doc.pageCount, 2);
  const images = await measure('two_serial', async () => [await doc.renderPagePng(0), await doc.renderPagePng(1)]);
  const pair = await measure('two_concurrent', () => Promise.all([doc.renderPagePng(0), doc.renderPagePng(1)]));
  assert.deepEqual(pair.map(hash), images.map(hash));
  const searches = await measure('three_searches', async () =>
    [await doc.search('keyword'), await doc.search('keyword'), await doc.search('keyword')]);
  for (const hits of searches) assert.equal(hits.length, 2);
  const digest = hash(JSON.stringify([pair.map(hash), searches]));
  output.result_sha256 ??= digest;
  assert.equal(digest, output.result_sha256);
  return times;
};
for (let round = 0; round <= 6; round++) {
  for (const client of round % 2 ? [1, 0] : [0, 1]) {
    output.trials_ms.push({ round, client: client ? 'candidate' : 'baseline', ...await records(clients[client]) });
  }
}
console.log(JSON.stringify(output, null, 2));
