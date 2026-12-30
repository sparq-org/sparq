/** The engine in a browser, a worker or a bundle, fetched as a file of its own. */
import init, { turtleForRdflib } from '../wasm/sparq_syntax_wasm.js'
import type { Engine } from './engine'

export function now (): Engine | null {
  return null
}

export function later (): Promise<Engine | null> {
  return init().then(() => ({ turtleForRdflib }))
}
