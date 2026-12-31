/**
 * sparq's parser in WebAssembly, as the rest of the package sees it.
 *
 * Everything works without it, only slower: the parser of rdflib.js is still here, and reads what
 * comes before the engine is there, and what isn't strict Turtle.
 */
import * as host from '#engine'

/** The result of reading a document; see `crates/sparq-syntax-wasm/src/table.rs`. */
export interface Table {
  readonly texts: string
  readonly ends: Uint32Array
  readonly terms: Uint32Array
  readonly lists: Uint32Array
  readonly statements: Uint32Array
  readonly prefixes: Uint32Array
  free (): void
}

export interface Engine {
  /** `undefined` if the document isn't strict Turtle. */
  turtleForRdflib (text: string, document: string): Table | undefined
}

let engine: Engine | null = null
let started: Promise<boolean> | null = null

/** Start to load the engine, if that hasn't happened yet. */
export function wake (): void {
  if (!started) void ready()
}

/**
 * Load the engine, and tell whether it is there.
 *
 * There is no need to wait for it. In Node.js the engine is there from the start. A browser
 * fetches it when the first store is made, and until it has arrived the parser of rdflib.js reads
 * the documents. If it can't be loaded, for example because the page's security policy forbids
 * WebAssembly, that parser goes on with it.
 */
export function ready (): Promise<boolean> {
  if (!started) {
    engine = host.now()
    started = engine
      ? Promise.resolve(true)
      : host.later().then(loaded => {
        engine = loaded
        return loaded !== null
      }, () => false)
  }
  return started
}

/** The engine, if it is there. */
export function current (): Engine | null {
  wake()
  return engine
}

/** For tests: go on without the engine (`null`), or with it again. */
export function use (other: Engine | null): Engine | null {
  wake()
  const before = engine
  engine = other
  return before
}
