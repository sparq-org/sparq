// The files of the package: CommonJS, ES modules, the bundles for a page, and the module as text.
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname } from 'node:path'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import { encode } from '../scripts/encode.mjs'
import { ours, theirs } from './random.mjs'

const here = path => new URL(`../${path}`, import.meta.url)
const names = library => Object.keys(library).filter(name => name !== '__esModule').sort()
const text = '@prefix : <http://e/> . :a :knows :b , "c"@en .'

function works (library) {
  assert.deepEqual(names(library), names(theirs))
  const store = new library.Store(new library.Parser().parse(text))
  assert.deepEqual(store.getObjects(null, null, null).map(({ value }) => value), ['http://e/b', 'c'])
}

test('CommonJS modules', () => works(ours))

test('ES modules', async () => works(await import(here('esm/index.js'))))

test('named imports of the CommonJS modules', async () => {
  const { Parser, DataFactory, getRulesFromDataset } = await import(here('lib/index.js'))
  assert.equal(Parser, ours.Parser)
  assert.equal(DataFactory, ours.DataFactory)
  assert.equal(getRulesFromDataset, ours.getRulesFromDataset)
})

test('a file for each module of N3.js', () => {
  const require = createRequire(import.meta.url)
  for (const file of readdirSync(dirname(require.resolve('n3')))) {
    const module = require(`../lib/${file}`)
    for (const name of names(require(`n3/lib/${file}`))) assert.ok(name in module, `${name} of ${file}`)
  }
})

test('the bundle with the global N3', () => {
  const page = { TextDecoder, TextEncoder, WebAssembly, queueMicrotask, setTimeout, AbortController, AbortSignal, console }
  page.self = page
  runInNewContext(readFileSync(here('browser/n3.min.js'), 'utf8'), page)
  const quads = new page.N3.Parser().parse(text)
  assert.deepEqual(names(page.N3), names(theirs))
  assert.equal(new page.N3.Store(quads).size, 2)
})

test('the bundle as an ES module', async () => works(await import(here('browser/n3.esm.min.js'))))

test('the module as text is the module', () => {
  const bytes = readFileSync(here('wasm/sparq_n3js_wasm_bg.wasm'))
  const encoded = encode(bytes)
  const source = readFileSync(here('wasm/binary.js'), 'utf8')
  assert.equal(source, `export const text = ${JSON.stringify(encoded.text)}, frequent = '${encoded.frequent}'\n`)
  // Nothing in the text needs escaping, in a script on a page either
  assert.match(encoded.text, /^[ !#-;=-[\]-~]+$/)
})
