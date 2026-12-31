/** The engine in Node.js, read from the package's own folder. */
import { readFileSync } from 'fs'
import { join } from 'path'
import { initSync, turtleForRdflib } from '../wasm/sparq_syntax_wasm.js'
import type { Engine } from './engine'

export function now (): Engine | null {
  try {
    initSync({ module: readFileSync(join(__dirname, '../wasm/sparq_syntax_wasm_bg.wasm')) })
    return { turtleForRdflib }
  } catch {
    return null // A bundle for Node.js that left the file behind.
  }
}

export function later (): Promise<Engine | null> {
  return Promise.resolve(null)
}
