# @sparq-org/comunica-compat

The `QueryEngine` of [Comunica](https://comunica.dev/), with
[sparq](https://github.com/sparq-org/sparq) doing the work: the same methods, the same `context`,
the same kinds of sources. Code that imports `@comunica/query-sparql` keeps working after a change of
the import.

> This package is **private**: it is built and tested in this repository, and not on npm yet.

## 🚀 Quickstart

```js
import { QueryEngine } from '@sparq-org/comunica-compat'; // was: '@comunica/query-sparql'
import { Store } from 'n3';

const engine = new QueryEngine();
const bindings = await engine.queryBindings('SELECT ?name WHERE { ?person <http://xmlns.com/foaf/0.1/name> ?name }', {
  sources: [new Store(quads), 'https://example.org/people.ttl', { type: 'sparql', value: 'https://example.org/sparql' }],
});
for await (const row of bindings) console.log(row.get('name').value);
```

`@sparq-org/comunica-compat/file` gives an engine that can also read local files. It stands for
`@comunica/query-sparql-file`.

In a checkout, build the engine's npm package first (`npm run build` in `js/`), then run
`npm run build` and `npm test` here.

## ✨ Features

- **Methods**: `queryBindings`, `queryQuads`, `queryBoolean`, `queryVoid`, `query`, `explain`,
  `resultToString`, `invalidateHttpCache`, and `QueryEngineFactory`. The types fit Comunica's
  `IQueryEngine`.
- **Sources**, any number at once: RDF/JS stores, datasets and `match()` sources, `SparqStore`, SPARQL
  endpoints, Triple and Quad Pattern Fragments, documents on the web with links to further pages, and text
  (`{ type: 'serialized', … }`).
- **Updates** into RDF/JS stores, `SparqStore`, SPARQL endpoints, and documents that take `PATCH` or `PUT`.
- **JavaScript** functions, aggregates and SERVICE handlers (`extensionFunctions`,
  `extensionAggregators`, `serviceExecutors`).
- **HTTP**: `fetch`, `httpAuth`, timeouts, retries, proxies and Memento, as in Comunica.
- **Formats**: Turtle, TriG, N-Triples, N-Quads, N3 and JSON-LD. The optional package `rdf-parse` adds
  RDF/XML and RDFa, `shaclc-write` adds SHACL Compact Syntax. Results come in all formats that
  Comunica has, among them `table`, `tree` and `stats`.

### How a query runs

A single `SparqStore` answers the query itself, and a single endpoint gets it as it was written. SELECT,
ASK and updates for one endpoint don't use the WebAssembly part at all, so a page that only sends those
never downloads it. For everything else the engine loads the quads that the query can need into a store in
memory, and runs the whole query there. To load little, it starts with the most selective pattern and looks up only what can
join with it.

So the first result comes after the data has been read, not while it arrives. A `LIMIT` stops the reading
early where the query is simple enough for that.

### Where it differs from Comunica

- There are no actors, mediators or configuration files, and `explain(…, 'physical')` shows sparq's plan.
- A triple that several sources hold counts once, as in the RDF merge of the sources.
- Terms are compared as SPARQL says. `nonLexicalComparison`, `fullTermComparison` and
  `functionArgumentsCache` have no effect.
- `SERVICE SILENT` gives one empty solution when a document can't be read.
- An address that ends in `/sparql` is used as an endpoint without asking it for a description first.
- `metadata()` of a CONSTRUCT query knows the number of quads only after they were read.
- brTPF interfaces are read like normal fragments.

[`suite/expected-failures.json`](suite/expected-failures.json) lists every test of Comunica that fails,
with the reason.

### Tests

| Command | What it runs |
| --- | --- |
| `npm test` | This package's tests, and random queries over several sources compared with the same query over one store. |
| `npm run test:comunica` | The tests of Comunica's own `query-sparql`, at the commit in `suite/run.mjs`. |
| `npm run test:w3c` | The SPARQL 1.0, 1.1 and 1.2 tests of the W3C, after `scripts/fetch-conformance.sh`. |
| `npm run test:types` | Compiles code that uses Comunica's types with this engine. |

The last three need `npm ci --prefix suite` once. A test that starts to pass has to leave the list of
expected failures, so the lists stay true.

## 📚 Learn more

- [`skills/javascript-wasm`](../../skills/javascript-wasm/SKILL.md): the engine's own JavaScript API,
  which is faster when all data is in one store.
- [Comunica's documentation](https://comunica.dev/docs/query/): what the methods and the context mean.
- [`AGENTS.md`](../../AGENTS.md): how to work on this repository.

## License

[MIT](../../LICENSE). The tests of Comunica are fetched, not copied. They are MIT licensed by their authors.
