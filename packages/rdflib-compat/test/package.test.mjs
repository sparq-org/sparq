import assert from 'node:assert/strict'
import { readdirSync, readFileSync, existsSync } from 'node:fs'
import { createServer } from 'node:http'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { fileURLToPath, pathToFileURL } from 'node:url'
import vm from 'node:vm'

const require = createRequire(import.meta.url)
const here = fileURLToPath(new URL('..', import.meta.url))
const rdflib = dirname(require.resolve('rdflib/package.json'))
const files = (root, end) => readdirSync(root, { recursive: true }).map(file => file.replaceAll('\\', '/')).filter(file => file.endsWith(end)).sort()

const TURTLE = '@prefix : <http://e.org/>. :a :p "x"@en, (1 2) .'

test('every module of rdflib.js is there, with the same names', () => {
  const modules = files(join(rdflib, 'lib'), '.js')
  assert.ok(modules.length > 40)
  for (const file of modules) {
    const [a, b] = [here, rdflib].map(root => require(join(root, 'lib', file)))
    for (const name of Object.keys(b)) {
      if (b[name] === undefined) continue
      assert.equal(typeof a[name], typeof b[name], `${name} of lib/${file}`)
    }
    assert.ok(existsSync(join(here, 'esm', file)), `esm/${file}`)
  }
  for (const file of files(join(rdflib, 'lib'), '.d.ts')) assert.ok(existsSync(join(here, 'lib', file)), `lib/${file}`)
})

test('an import in Node.js gives the same names', async () => {
  const [a, b] = await Promise.all([here, rdflib].map(root => import(pathToFileURL(join(root, 'lib/index.js')))))
  assert.deepEqual(Object.keys(b).filter(name => !(name in a)), [])
  assert.equal(typeof a.parse, 'function')
  assert.equal(typeof a.ready, 'function')
})

/** A web server for the files in dist/, which counts what is asked for. */
async function serve (t, answer = file => readFileSync(join(here, 'dist', file))) {
  const asked = []
  const server = createServer(({ url }, response) => {
    const file = url.slice(1)
    asked.push(file)
    try {
      const body = answer(file)
      response.writeHead(200, { 'content-type': file.endsWith('.wasm') ? 'application/wasm' : 'text/javascript' })
      response.end(body)
    } catch {
      response.writeHead(404)
      response.end()
    }
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  t.after(() => server.close())
  return { asked, address: `http://127.0.0.1:${server.address().port}/` }
}

/** Run the classic script as a page would. */
function page (address) {
  const context = vm.createContext({
    console, crypto, fetch, Headers, performance, setTimeout, TextDecoder, TextEncoder, URL, WebAssembly, Response, Request,
    document: { currentScript: { src: address + 'rdflib.min.js' } }
  })
  vm.runInContext(readFileSync(join(here, 'dist/rdflib.min.js'), 'utf8'), context)
  return context
}

function read ($rdf) {
  const kb = $rdf.graph()
  $rdf.parse(TURTLE, kb, 'http://e.org/doc', 'text/turtle')
  return kb.statements.map(({ object }) => object.elements ? object.elements.join(' ') : object.value)
}

test('the classic script gives $rdf, and fetches the engine when the first store is made', async t => {
  const { asked, address } = await serve(t)
  const { $rdf } = page(address)
  assert.deepEqual(asked, [])
  const before = read($rdf) // by the parser of rdflib.js
  assert.equal(await $rdf.ready(), true)
  assert.deepEqual(asked, ['sparq_syntax_wasm_bg.wasm'])
  assert.deepEqual(read($rdf), before)
  assert.equal(before.length, 2)
})

test('without the engine, all goes on', async t => {
  const { address } = await serve(t, () => { throw new Error('not here') })
  const { $rdf } = page(address)
  assert.equal(await $rdf.ready(), false)
  assert.equal(read($rdf).length, 2)
})

test('the browser scripts leave the big parts to files of their own', () => {
  for (const file of ['rdflib.mjs', 'rdflib.min.js']) {
    const text = readFileSync(join(here, 'dist', file), 'utf8')
    assert.match(text, /import\("\.\/jsonld\.mjs"\)/, file)
    assert.match(text, /import\("\.\/n3\.mjs"\)/, file)
    assert.doesNotMatch(text, /require\(|from"[^.]/, file)
  }
})
