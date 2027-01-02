// The two WASM engines behind one adapter surface (documented in compare-workload.mjs), for
// Node (adapters.mjs) and the browser page (page/compare.mjs). No `node:` imports.

/** SELECT rows, or 1/0 for the answer of an ASK query, as `sparq-cli bench … count` counts. */
const countOf = (answer) => (typeof answer === "boolean" ? Number(answer) : answer.length);

/** sparq: `glue` is the instantiated module of the shipped web bundle. */
export function sparqEngine(glue) {
  return {
    library: "sparq",
    // Store.load constructs the store: newStore is a no-op handle.
    newStore: () => ({}),
    load: (handle, text, format) => {
      handle.store = glue.Store.load(text, format === "ntriples" ? "ntriples" : "turtle");
    },
    size: (handle) => handle.store.size,
    queryCount: (handle, sparql) => {
      const answer = JSON.parse(handle.store.query(sparql));
      return countOf(answer.boolean ?? answer.results.bindings);
    },
    free: (handle) => handle.store?.free?.(),
  };
}

/** oxigraph: `module` is the instantiated npm package. */
export function oxigraphEngine(module) {
  const FORMATS = { ntriples: "application/n-triples", turtle: "text/turtle" };
  return {
    library: "oxigraph",
    newStore: () => new module.Store(),
    load: (store, text, format) => store.load(text, { format: FORMATS[format] }),
    size: (store) => store.size,
    queryCount: (store, sparql) => countOf(store.query(sparql)),
  };
}
