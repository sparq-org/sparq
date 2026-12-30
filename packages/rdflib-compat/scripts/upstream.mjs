#!/usr/bin/env node
// Run the test suite of rdflib.js against this package.
//
// The tests import single modules, also internal ones, from `src/` and `lib/`. Both folders are
// replaced with modules that hand on what the same module of this package exports. So the tests
// run unchanged and never see code of rdflib.js that isn't in this package.
//
//     npm run build && npm run test:upstream
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { checkout, run } from '../../../scripts/js_upstream.mjs'

const here = path => fileURLToPath(new URL(`../${path}`, import.meta.url))
const suite = here('upstream')
const lib = here('lib')
if (!existsSync(join(lib, 'index.js'))) throw new Error('build the package first: npm run build')

checkout({
  repository: 'https://github.com/linkeddata/rdflib.js',
  commit: '31055f3a650be5a5d3867cb4f8c3b04fd154920f', // v2.4.2, the version the package is built from
  into: suite
})

const modules = readdirSync(join(suite, 'src'), { recursive: true })
  .map(file => file.replaceAll('\\', '/'))
  .filter(file => /\.(ts|js)$/.test(file))
  .map(file => file.replace(/\.(ts|js)$/, ''))
for (const folder of ['src', 'lib']) {
  rmSync(join(suite, folder), { recursive: true, force: true })
  for (const name of modules) {
    const to = join(suite, folder, name)
    mkdirSync(dirname(to), { recursive: true })
    const target = JSON.stringify(join(lib, name))
    writeFileSync(`${to}.js`, `module.exports = require(${target})\n`)
    writeFileSync(`${to}.d.ts`, `export * from ${target}\n`)
  }
}

const { scripts } = JSON.parse(readFileSync(join(suite, 'package.json'), 'utf8'))
const mocha = files => `npx mocha --require ./tests/babel-register.js '${files}'`
const documents = Object.keys(scripts).filter(name => /^test:serialize:\d+$/.test(name))
if (documents.length !== 17) throw new Error(`found ${documents.length} documents to compare, not 17`)
await run([
  { name: 'unit tests', command: mocha('tests/unit/**-test.*'), passing: 324 },
  // tests/unit/factories/ isn't here: rdflib.js doesn't run it either, and part of it can't pass.
  { name: 'types', command: `npx ${scripts['test:types']}` },
  ...documents.map(name => ({ name: `written document ${name.split(':')[2]}`, command: scripts[name] }))
], suite)
