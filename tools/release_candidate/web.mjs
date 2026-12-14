// SPDX-License-Identifier: MIT
// Local npm candidate only. Use the same checked-in engine and notices as the lab.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
const output = resolve(process.argv[2] ?? 'dist/web');
const compiler = process.argv[3] && resolve(process.argv[3]);
const work = mkdtempSync(join(tmpdir(), 'exreader-web-'));
const stage = join(work, 'stage'), consumer = join(work, 'consumer');
const env = { ...process.env, npm_config_cache: join(work, 'cache'), npm_config_update_notifier: 'false' };
delete env.NODE_PATH;
const run = (cwd, exe, args) => execFileSync(exe, args, { cwd, env, encoding: 'utf8', windowsHide: true }).trim();
const npm = (cwd, ...args) => process.platform === 'win32'
  ? run(cwd, 'cmd.exe', ['/d', '/c', 'npm.cmd', ...args])
  : run(cwd, 'npm', args);
const sha256 = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const version = readFileSync(join(root, 'VERSION'), 'utf8').trim();
assert.match(version, /^\d+\.\d+\.\d+$/);
const fixture = 'bindings/python/tests/bookmarks.pdf';
const font = 'bindings/assets/NotoSans-Regular.ttf';
const files = ['exreader.js', 'exreader.wasm', 'pdf.mjs', 'pdf.d.mts', 'pdf.d.ts', 'layers.mjs',
  'pdf-worker.mjs', 'range.mjs', 'worker-client.mjs', 'worker-pool.mjs'];
try {
  for (const dir of [stage, consumer, output]) mkdirSync(dir, { recursive: true });
  const inputs = [...files.map(name => 'wasm/' + name), 'LICENSE', 'THIRD_PARTY_NOTICES.md',
    'showcase/runtime/notices.zip'];
  for (const input of inputs) copyFileSync(join(root, input), join(stage, input.split('/').at(-1)));
  writeFileSync(join(stage, 'package.json'), JSON.stringify({
    name: 'exreader-wasm', private: true, version, license: 'MIT', type: 'module',
    description: 'EXReader PDF for WebAssembly. Local evaluation build.',
    exports: { '.': { types: './pdf.d.mts', import: './pdf.mjs' }, './*': './*' },
    types: './pdf.d.mts',
  }, null, 2));
  writeFileSync(join(stage, 'README.md'), readFileSync(join(root, 'tools/release_candidate/WEB.md')));
  const [packed] = JSON.parse(npm(stage, 'pack', '--offline', '--ignore-scripts', '--json'));
  const file = 'exreader-wasm-' + version + '.tgz';
  assert.equal(packed.filename, file);
  copyFileSync(join(stage, file), join(consumer, file));
  copyFileSync(join(root, fixture), join(consumer, 'sample.pdf'));
  copyFileSync(join(root, font), join(consumer, 'NotoSans-Regular.ttf'));
  writeFileSync(join(consumer, 'package.json'), '{"private":true,"type":"module"}');
  writeFileSync(join(consumer, 'read.mjs'), `
    import { createPDFEngine } from 'exreader-wasm';
    import { readFileSync } from 'node:fs';
    import { createHash } from 'node:crypto';
    import assert from 'node:assert/strict';
    const pdf = await createPDFEngine({ fallback: readFileSync('NotoSans-Regular.ttf') });
    try {
      await pdf.open(readFileSync('sample.pdf'));
      const image = await pdf.render(0, 300);
      assert.equal(pdf.pageCount, 2);
      assert.match(await pdf.text(0), /Hello DX keyword keyword/);
      assert.deepEqual([image.width, image.height, image.rgba.length], [300, 200, 240000]);
      console.log(createHash('sha256').update(image.rgba).digest('hex'));
    } finally { pdf.destroy(); }
  `);
  const start = performance.now();
  npm(consumer, 'install', '--offline', '--ignore-scripts', '--no-fund', '--no-audit', './' + file);
  const installed = performance.now();
  const rgba = run(consumer, process.execPath, ['read.mjs']);
  const finish = performance.now();
  assert.match(rgba, /^[0-9a-f]{64}$/);
  const hashes = { [font]: sha256(join(root, font)) };
  for (const input of [...inputs, fixture]) {
    hashes[input] = sha256(join(root, input));
    if (input !== fixture) assert.equal(hashes[input],
      sha256(join(consumer, 'node_modules/exreader-wasm', input.split('/').at(-1))));
  }
  if (compiler) {
    writeFileSync(join(consumer, 'read.mts'), `
      import { createPDFEngine, type Bitmap } from "exreader-wasm";
      const pdf = await createPDFEngine();
      const page: Bitmap = await pdf.render(0, 300);
      pdf.destroy();
    `);
    run(consumer, process.execPath, [compiler, '--strict', '--noEmit', '--module', 'NodeNext',
      '--target', 'es2022', 'read.mts']);
  }
  copyFileSync(join(stage, file), join(output, file));
  const record = {
    date: new Date().toISOString(), head: run(root, 'git', ['rev-parse', 'HEAD']),
    platform: [process.platform, process.arch, release(), cpus()[0].model], node: process.version,
    npm: npm(consumer, '--version'), typescript: compiler ? run(consumer, process.execPath,
      [compiler, '--version']) : 'NOT VERIFIED', inputs_sha256: hashes,
    artifact: { file, bytes: packed.size, sha256: sha256(join(output, file)) },
    offline_install_ms: installed - start, render_process_ms: finish - installed, rgba_sha256: rgba,
  };
  writeFileSync(join(output, 'web.json'), JSON.stringify(record, null, 2) + '\n');
  console.log(record);
} finally {
  rmSync(work, { recursive: true, force: true });
}
