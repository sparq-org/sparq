#!/usr/bin/env node
// Take what `npm run build:wasm` made of crates/sparq-n3js-wasm into wasm/.
import { cpSync, mkdirSync, rmSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const here = path => fileURLToPath(new URL(`../${path}`, import.meta.url))
rmSync(here('wasm'), { recursive: true, force: true })
mkdirSync(here('wasm'), { recursive: true })
for (const file of ['sparq_n3js_wasm_bg.js', 'sparq_n3js_wasm_bg.wasm']) {
  cpSync(here(`../../crates/sparq-n3js-wasm/pkg-n3-compat/${file}`), here(`wasm/${file}`))
}
