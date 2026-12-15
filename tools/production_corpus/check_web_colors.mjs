// SPDX-License-Identifier: MIT
// Compare local Web SDK directories without loading remote code.
import assert from 'node:assert/strict'
import {createHash} from 'node:crypto'
import {readFileSync, realpathSync} from 'node:fs'
import {join} from 'node:path'
import {pathToFileURL} from 'node:url'

const fixtures = [
  'cmyk-fill', 'groupcmyk-blend', 'groupcmyk', 'matte-cmyk', 'shading-mesh7-cmyk',
  'image-intent-default', 'image-intent-perceptual', 'image-intent-saturation', 'intent-intents'
]
const digest = bytes => createHash('sha256').update(bytes).digest('hex')
const directories = process.argv.slice(2).map(path => realpathSync(path))
assert.ok(new Set(directories).size >= 2, 'Expected a reference and at least one candidate Web SDK')
const reference = new Map()
const fallback = readFileSync('tests/fixtures/fonts/fallback.ttf')
for (const path of directories) {
  const api = await import(pathToFileURL(join(path, 'pdf.mjs')))
  const wasm = digest(readFileSync(join(path, 'exreader.wasm')))
  for (const factory of [api.createPDFEngine, api.createPDFWorkerEngine]) {
    const engine = await factory({fallback: new Uint8Array(fallback)})
    try {
      for (const name of fixtures) {
        await engine.open(readFileSync('tests/fixtures/pdf-color/' + name + '.pdf'))
        for (const width of [164, 640]) {
          const page = await engine.render(0, width)
          assert.ok(page.rgba.length && page.rgba.some(v => v !== 255), name)
          const key = name + '-' + width
          const sha = digest(page.rgba)
          if (!reference.has(key)) reference.set(key, sha)
          assert.equal(sha, reference.get(key), key + ' in ' + path)
        }
        await engine.close()
      }
      console.log(JSON.stringify({wasm, mode: factory.name, comparisons: reference.size,
        pixels: digest(JSON.stringify([...reference]))}))
    } finally {
      await engine.destroy()
    }
  }
}
