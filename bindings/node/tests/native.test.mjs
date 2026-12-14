import assert from 'node:assert/strict';
import { copyFile, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { inflateSync } from 'node:zlib';
import { extractText, openDocument, renderPagePng, search } from '../src/index.mjs';

const fixture = (name) => fileURLToPath(new URL(`../../../tests/fixtures/${name}`, import.meta.url));
const pdf = fileURLToPath(new URL('../../python/tests/bookmarks.pdf', import.meta.url));

test('abort is scoped to one operation and the path can be reused', async () => {
  const options = { signal: AbortSignal.abort() };
  const aborted = { name: 'AbortError' };
  await assert.rejects(openDocument(pdf, options), aborted);
  const doc = await openDocument(pdf);
  await assert.rejects(renderPagePng(doc, 0, options), aborted);
  await assert.rejects(extractText(doc, 0, options), aborted);
  await assert.rejects(search(doc, 'keyword', options), aborted);
  const request = new AbortController();
  const pending = doc.search('keyword', { signal: request.signal });
  request.abort();
  await assert.rejects(pending, aborted);
  assert.equal((await doc.search('keyword')).length, 2);
  await assert.rejects(openDocument(pdf + '.missing.pdf'), { code: 'EXREADER_BRIDGE', operation: 'info' });
});

function pngPixels(data) {
  assert.equal(data.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  const width = data.readUInt32BE(16), height = data.readUInt32BE(20);
  assert.deepEqual([...data.subarray(24, 29)], [8, 6, 0, 0, 0]);
  const parts = [];
  for (let at = 8; at < data.length;) {
    const size = data.readUInt32BE(at), kind = data.toString('ascii', at + 4, at + 8);
    if (kind === 'IDAT') parts.push(data.subarray(at + 8, at + 8 + size));
    at += 12 + size;
  }
  const pixels = inflateSync(Buffer.concat(parts));
  assert.equal(pixels.length, (width * 4 + 1) * height);
  assert(pixels.some((byte, index) => index % (width * 4 + 1) !== 0 && byte < 255));
  return [width, height];
}

test('PDF opens, extracts text, searches and renders at two DPI settings', async () => {
  const doc = await openDocument(pdf);
  assert.equal(doc.format, 'pdf');
  assert.equal(doc.pageCount, 2);
  const text = await extractText(doc);
  assert.match(text, /Hello DX keyword keyword/);
  const hits = await search(doc, 'keyword');
  assert.equal(hits.length, 2);
  assert.deepEqual(await doc.search('keyword', { limit: 1 }), hits.slice(0, 1));
  assert.deepEqual(await doc.search('KEYWORD'), []);
  for (const { page, start, end } of hits) {
    assert.equal(page, 0);
    assert.equal(Buffer.from(text).subarray(start, end).toString(), 'keyword');
  }
  const images = await Promise.all([doc.renderPagePng(), renderPagePng(doc, 0, { dpi: 144 })]);
  assert.deepEqual(images.map(pngPixels), [[300, 200], [600, 400]]);
});

test('EPUB paginates the spine, renders and searches CJK with UTF-8 byte offsets', async () => {
  const doc = await openDocument(fixture('layout.epub'));
  assert.equal(doc.format, 'epub');
  assert(doc.pageCount >= 2);
  assert.match(await doc.extractText(0), /Native C layout/);
  assert.match(await doc.extractText(doc.pageCount - 1), /Chapter without book styles/);
  assert.deepEqual(pngPixels(await doc.renderPagePng()), [720, 1040]);
  const [hit] = await doc.search('中文排版');
  const text = Buffer.from(await doc.extractText(hit.page));
  assert.equal(text.subarray(hit.start, hit.end).toString(), '中文排版');
});

test('PDF with semantic CJK text opens from a Unicode path', async () => {
  const work = await mkdtemp(join(tmpdir(), 'exreader-node-test-'));
  try {
    const path = join(work, '中文 日本語.PDF');
    await copyFile(fixture('pdf-public-text.pdf'), path);
    const doc = await openDocument(path);
    assert.match(await doc.extractText(), /Afi一/);
    assert.equal((await doc.search('一', { limit: 1 })).length, 1);
  } finally {
    await rm(work, { recursive: true, force: true });
  }
});

test('invalid inputs return rejected promises and leave files accessible', async () => {
  const work = await mkdtemp(join(tmpdir(), 'exreader-node-test-'));
  try {
    const badPdf = join(work, 'broken.pdf'), badEpub = join(work, 'broken.epub');
    await assert.rejects(openDocument(badPdf), /EXReader info:/);
    await writeFile(badPdf, '%PDF-1.7\ntruncated');
    await writeFile(badEpub, 'PK\x03\x04truncated');
    await assert.rejects(openDocument(badPdf), /EXReader info:/);
    await assert.rejects(openDocument(badEpub), /EXReader info:/);
    await assert.rejects(openDocument('file.txt'), TypeError);
    const doc = await openDocument(pdf);
    await assert.rejects(doc.extractText(-1), RangeError);
    await assert.rejects(doc.renderPagePng(2), RangeError);
    await assert.rejects(doc.renderPagePng(0, { dpi: Infinity }), RangeError);
    await assert.rejects(doc.search(''), RangeError);
    await assert.rejects(doc.search('keyword', { limit: -1 }), RangeError);
  } finally {
    await rm(work, { recursive: true, force: true });
  }
});
