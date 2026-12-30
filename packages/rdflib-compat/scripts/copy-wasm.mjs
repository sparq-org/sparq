#!/usr/bin/env node
// Take what `npm run build:wasm` made of crates/sparq-syntax-wasm into wasm/.
import { cpSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const here = path => fileURLToPath(new URL(`../${path}`, import.meta.url))
rmSync(here('wasm'), { recursive: true, force: true })
mkdirSync(here('wasm'), { recursive: true })
for (const file of ['sparq_syntax_wasm.js', 'sparq_syntax_wasm.d.ts', 'sparq_syntax_wasm_bg.wasm']) {
  cpSync(here(`../../crates/sparq-syntax-wasm/pkg-rdflib-compat/${file}`), here(`wasm/${file}`))
}
writeFileSync(here('wasm/package.json'), '{ "type": "module" }\n')
