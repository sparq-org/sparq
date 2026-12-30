<!-- sq-inzv: full-template README — the published @sparq-org/sparq browser/WASM bundle. -->
# sparq-wasm

The sparq parser + triplestore + SPARQL engine compiled to WebAssembly for the
browser (and Node). Same store and engine as the native build — including the
worst-case-optimal Leapfrog Triejoin for cyclic queries — single-threaded and
with a minimal bundle (no rayon, no serde; results are serialised by hand to
SPARQL 1.1 JSON).

> Distributed via npm, not crates.io (`publish = false`). It is the source of the
> published npm `@sparq-org/sparq` bundle, packaged via `wasm-pack`, not a Rust library
> dependency.

## 🚀 Quickstart

```sh
wasm-pack build --target web --profile release-wasm            # browser (ES modules)
wasm-pack build --target nodejs --profile release-wasm --out-dir pkg-node   # Node (CommonJS)
```

```js
import init, { Store } from "./pkg/sparq_wasm.js";
await init();

const store = Store.load(turtleText, "turtle"); // "ntriples" | "nquads" | "trig" | "jsonld"*
const empty = new Store();                       // empty + mutable; build up via updateInPlace
const based = Store.loadWithBase(doc, "turtle", "http://ex/dir/"); // resolve relative IRIs
store.size;            // number of triples
store.heapBytes();     // rough in-memory footprint

const json = store.query("SELECT * WHERE { ?s ?p ?o } LIMIT 10");
const { head, results } = JSON.parse(json);       // SPARQL 1.1 JSON results
const n = store.count("SELECT ?s WHERE { ?s a <http://ex/Person> }"); // lazy, no materialise
```

## ✨ Features

- **SPARQL 1.1 query surface** — BGPs (binary + WCOJ), FILTER, OPTIONAL, UNION,
  MINUS, BIND, VALUES, aggregation (GROUP BY / HAVING), ORDER BY,
  DISTINCT/LIMIT/OFFSET, sub-SELECT. Every query *form* is exported: SELECT/ASK via
  `query` / `ask` (plus streaming `queryCursor` / `queryChunks`) and CONSTRUCT /
  DESCRIBE via `queryQuads` / `queryQuadsChunks` (N-Triples out). The non-regex
  string functions (`CONTAINS`, `STRSTARTS`, `LCASE`, …) share one
  `sparq-engine`/`sparq-core` with native, so they behave identically.
- **Opt-in builtins.** `REGEX`/`REPLACE` (`regex`), `MD5`/`SHA*` (`digest`) and
  `NOW`/`RAND`/`UUID`/`STRUUID` (`volatile-builtins`: host `Date` clock,
  `crypto.getRandomValues` entropy) are compiled OUT of the lean default bundle,
  where they fail with an `"unsupported SPARQL function"` `JsError`. The published
  npm bundles enable all three.
- **Opt-in optimizer passes.** `optimizer` joins parts that only `FILTER(?a = ?b)`
  connects by hashing, and moves the IRI of `FILTER(?p = <iri>)` into the patterns, as the
  server does. Without it, such a join builds a cross product, which can exceed the memory
  limit below. The published npm bundles enable it.
- **Opt-in JSON-LD and SHACL.** `jsonld` enables parsing. `jsonld-contexts` adds
  `Store.loadDatasetWithContexts(text, [[url, contextText], …])`, and `loadJsonLdWithContexts` to fold named
  graphs. `shacl` adds stateless `Store.validate(data, shapes, format)` and `Store.validateStore(shapes, format)`.
  The `count()` family reads the sorted indexes lazily.
- **[Forms](../../skills/shacl-forms/SKILL.md)** (`forms`, full npm bundles). `store.deriveForm` derives a description from snapshots.
  `"validate": true` throws. Use [FormWorkspace](../sparq-forms-wasm/README.md) for validation and editing.
- **Opt-in serialiser.** The `serialize-rdf` feature (OFF by default) exposes
  `Store.serialize(format, pretty, indent, abbreviate, prefixes?)` — the store's contents
  as a **Turtle** (default graph), **TriG** (whole dataset), or **JSON-LD** (whole dataset)
  document, pretty or minified. JSON-LD `format` is `"jsonld"` (expanded by default),
  `"jsonld-expanded"`, `"jsonld-flattened"` or `"jsonld-compacted"`; `abbreviate` is
  Turtle/TriG-only. `prefixes`, a `[[prefix, iri], …]` JS array, replaces the engine's
  defaults for `@prefix` and the compacted `@context`. The writers are `sparq-engine`'s, so
  the bytes match the native ones. (`jsonld` is for INGEST and is not needed here.)
  `Store.serializeCompact(context, pretty, indent?)` runs the **full W3C JSON-LD 1.1
  Compaction Algorithm** against a caller `@context` JSON string, losslessly; a non-object
  `context` throws. `Store.serializeFramed(frame, pretty, indent?, documentLoader?)` emits
  the nodes a JSON-LD 1.1 frame selects, nested. A rejected frame throws with the
  specification's error code, and remote contexts are answered only by the caller's
  synchronous `documentLoader`.
- **Opt-in streaming ingest.** The `stream-ingest` feature (OFF by default) exposes
  `StoreLoader`: `new StoreLoader(format, base?, dataset?)`, `push(chunk)`, `finish()`. It
  parses Turtle, TriG, N-Triples or N-Quads from byte chunks cut anywhere, and holds the
  unfinished token or line instead of the document.
- **Opt-in SHACL Compact Syntax parse.** The `scs` feature (OFF by default; implies
  `shacl` + `serialize-rdf`) exposes `Store.parseShaclCompact(text, base?)` — parses a
  [SHACL Compact Syntax](https://www.w3.org/TR/shacl12-compact-syntax/) document into the
  equivalent SHACL **shapes graph** and returns it as a pretty **Turtle** string (the SCS
  *input* direction for the playground's "Compact → shapes" mode). It uses the strict parser
  of [`sparq-shaclc`](../sparq-shaclc/README.md) and the `Store.serialize` writer above:
  the bytes match `serialize("turtle", true, "  ", true)`. A malformed document throws a
  `JsError` with the source line; a `base` that is not an absolute IRI throws too.
- **Opt-in ODRL policy probe** (`policy`, OFF by default; EXPERIMENTAL, unpublished): exposes
  `policyEvaluate` / `policyConflicts` over `sparq-policy`'s fail-closed evaluator (sq-586sh).
- **Persistence is native-only** — the native `Graph::save` / `open` /
  `save_compressed` family and the mmap-backed map-in path are **deliberately not
  exported**: they need a POSIX filesystem and `mmap`, which a browser/edge wasm
  sandbox does not provide. A wasm store is built fresh each session from in-memory
  bytes (`Store.load` / `loadCompressed`); to round-trip contents back to the host,
  `CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }` through `queryQuads`. There is **no
  binary snapshot format across the wasm boundary**.
- **Single-threaded, append-only growth, 32-bit ceiling.** No `rayon` (wasm has no
  threads here). `updateInPlace` / `applyDelta` grow the indexes and dictionary
  **append-only** (deletes are masked, not reclaimed), so steady writing
  monotonically grows the footprint until a rebuild. `update` returns a fresh
  compacted store; `Store.compact()` (feature `compact`, OFF by default) rebuilds in
  place with the same query solutions. Later writes reuse the freed space, but wasm linear
  memory never shrinks. It caps at 4 GiB (a real tab is happier under ~2 GiB) — that, not
  CPU, is the binding scale limit.
- **`compact-index` for the memory-constrained target.** The wasm build keeps only
  three permutations (SPO, POS, OSP) instead of six; `loadCompressed` block-compresses
  them and compacts the dictionary so materially more triples fit in the same tab,
  for a small per-scan decode (identical results). Correctness is held to the native
  bar via differential fuzzing vs Oxigraph.

## 📚 Learn more

- **How-to** — [`skills/javascript-wasm/SKILL.md`](../../skills/javascript-wasm/SKILL.md).
- **SHACL binding** — [usage](../../skills/shacl-validation/SKILL.md) and [standalone bundle](../sparq-shacl-wasm/README.md).
- **Performance** — bundle size (`wasm_bundle_*`) and store/dict footprint
  (`store_bytes_per_triple` / `dict_bytes_per_term`) are tracked per-commit on the
  [benchmarks dashboard](https://sparq.jeswr.org/dev/bench), not in docs.
  The `test/perf.cjs`, `test/mem.cjs`, and `test/smoke.cjs` harnesses reproduce them.
- **Contribute** — [`AGENTS.md`](../../AGENTS.md).

\* `"jsonld"` (and `"json-ld"` / `"application/ld+json"`) is parsed only with the
opt-in `jsonld` feature; Turtle / N-Triples / N-Quads / TriG need no feature.

## License

[MIT](../../LICENSE).
