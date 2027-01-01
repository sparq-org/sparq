#!/usr/bin/env node
// Make the package from the sources of the pinned N3.js and the modules in src/.
//
// The package has a file for every module of N3.js. The modules in src/ take the place of those
// with the same name, and the others stay as they are.
//
//   lib/      CommonJS modules, for Node.js and `require`
//   esm/      ES modules, for bundlers
//   browser/  one file for a page: n3.min.js with the global `N3`, and the ES module n3.esm.min.js
//
// In browsers, src/streams.js takes the place of the package readable-stream.
//
//     npm run build:js     after npm run build:wasm
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { build, transformSync } from 'esbuild'
import { encode } from './encode.mjs'

const here = path => fileURLToPath(new URL(`../${path}`, import.meta.url))
const n3 = dirname(createRequire(import.meta.url).resolve('n3/package.json'))
const target = 'es2020'

const { text, frequent } = encode(readFileSync(here('wasm/sparq_n3js_wasm_bg.wasm')))
writeFileSync(here('wasm/binary.js'), `export const text = ${JSON.stringify(text)}, frequent = '${frequent}'\n`)

// The module with its glue code is one file
const engine = (await build({
  entryPoints: [here('src/wasm.js')], bundle: true, write: false, format: 'esm', target, charset: 'ascii'
})).outputFiles[0].text

const read = folder => Object.fromEntries(readdirSync(folder).filter(file => file.endsWith('.js'))
  .map(file => [file, readFileSync(join(folder, file), 'utf8')]))
const modules = { ...read(join(n3, 'src')), ...read(here('src')), 'wasm.js': engine }

for (const [folder, format, type] of [['lib', 'cjs', 'commonjs'], ['esm', 'esm', 'module']]) {
  rmSync(here(folder), { recursive: true, force: true })
  mkdirSync(here(folder))
  writeFileSync(here(`${folder}/package.json`), `${JSON.stringify({ type, sideEffects: false })}\n`)
  for (const [file, source] of Object.entries(modules)) {
    // Node.js and pages need the names of the files, which N3.js leaves out
    const named = source.replace(/^((?:import|export)\b[^'"]*?from |\} from |import )'(\.\/\w+)';/gm, "$1'$2.js';")
    writeFileSync(here(`${folder}/${file}`), transformSync(named, { format, target, platform: 'node' }).code)
  }
}

const banner = { js: '/*! N3.js, MIT licence, (c) Ruben Verborgh; with parts of sparq, MIT licence. */' }
const bundle = { entryPoints: [here('esm/index.js')], bundle: true, minify: true, platform: 'browser', target, banner, legalComments: 'none',
  alias: { 'readable-stream': here('esm/streams.js') } }
await build({ ...bundle, format: 'iife', globalName: 'N3', outfile: here('browser/n3.min.js') })
await build({ ...bundle, format: 'esm', outfile: here('browser/n3.esm.min.js') })
