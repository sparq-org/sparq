# @sparq-org/rdflib-compat

The API of [rdflib.js](https://github.com/linkeddata/rdflib.js) with
[sparq](https://github.com/sparq-org/sparq) underneath. Turtle and N-Triples are read by sparq's own
parser in WebAssembly, and the store, its queries and its writers do less work for the same answers.
Everything else is rdflib.js as it is: the fetcher, the updater, RDFa and Notation3, and, but for a
few repairs, the readers of RDF/XML and JSON-LD.

The package isn't published yet. It is built and tested in this repository:

```sh
npm ci --ignore-scripts                      # in the root of the repository
cd packages/rdflib-compat
npm run build                                # needs wasm-pack and the wasm32 target of Rust
npm test                                     # compares random input with rdflib.js
npm run test:upstream                        # rdflib.js's own test suite on this package
```

## Use

Import it where you import `rdflib`. Nothing else changes:

```js
import * as $rdf from '@sparq-org/rdflib-compat'

const store = $rdf.graph()
$rdf.parse('@prefix : <#> . :a :knows :b .', store, 'https://example.org/doc', 'text/turtle')
store.any(store.sym('https://example.org/doc#a'), store.sym('https://example.org/doc#knows'))
```

- **Modules.** `lib/` (CommonJS) and `esm/` have a file for each module of rdflib.js, so
  `rdflib/lib/…` can be replaced too. The types are those of rdflib.js.
- **A page without a bundler.** `dist/rdflib.min.js` is a classic script with the global `$rdf`, and
  `dist/rdflib.mjs` an ES module. Keep the other files of `dist/` beside them: the engine, and the
  parsers for JSON-LD and N-Quads, which are only loaded when they are needed.
- **Loading the engine.** Node.js has it from the start. A browser fetches it when the first store is
  made. Until it has arrived, and where a page forbids WebAssembly, rdflib.js's own parser reads the
  documents. There is no need to wait, but `await $rdf.ready()` does, and tells whether the engine is
  there.

## What sparq does

| Part | How |
| --- | --- |
| Turtle, N-Triples | The Turtle reader of `sparq-core`, in [`sparq-syntax-wasm`](../../crates/sparq-syntax-wasm). A document that isn't strict Turtle 1.1 goes to the parser of rdflib.js, which also words the errors |
| Store | The methods that add, find and remove statements. The public arrays, indexes, callbacks and errors are the same |
| Queries | The matching behind `query`, `querySync` and SPARQL. Queries that follow links are left to rdflib.js |
| Writing | N-Triples, N-Quads, JSON-LD, and the parts of Turtle, Notation3 and RDF/XML that took most time |
| N-Quads, JSON-LD (reading) | N3.js and jsonld.js, as in rdflib.js, but loaded on demand |

Stores that use `sameAs` or a term factory with ids of its own take the methods of rdflib.js.

## Where the result differs

Only where rdflib.js changes the data or can't read valid Turtle:

| Input | rdflib.js | Here |
| --- | --- | --- |
| The number `1E3` | `1` | `1000` |
| Whole and decimal numbers with more digits than a double holds | Rounded | Kept |
| `"\U0001F600"` | The character is dropped | Read |
| A line break `\r\n` in a long string | The `\r` is dropped | Kept |
| `true` or `false` in a list | Two undefined elements | One element |
| `ex:a:b` in a list | Two elements | One name |
| `'text'`, `;;` | An error | Read |
| `[]` at the same place of two documents | The same node | Two nodes |
| A list in a list in N-Triples, reading or writing | Elements can be lost | Kept |
| Blank nodes in a ring, writing Turtle, RDF/XML or JSON-LD | Left out | Written |
| A blank node without statements that several statements mention, writing Turtle or JSON-LD | A new node each time | One node |
| Blank nodes in a list in a list, writing Turtle or JSON-LD | Not connected with their statements | Connected |
| A blank node in another one, writing RDF/XML | Other statements | Written |
| A list as a subject, writing Turtle, RDF/XML or JSON-LD | A blank node without the elements | Written |
| A list in RDF/XML with literals, or with nodes that have no statements | These elements are left out | Written |
| A list that leads back to itself, writing RDF/XML | An error | Written |
| White space in an empty node or list, reading RDF/XML | A value | Nothing |
| `</a:p><a:q>` after `parseType="Resource"` or a collection, reading RDF/XML | `a:q` is read as a node in `a:p` | The next property |
| The boolean `"true"`, writing Turtle | `false` | `true` |
| A character such as an emoji, writing N-Triples or N-Quads | Two halves, an error in other programs | The character |
| A named graph in JSON-LD | An error | Read |
| A blank node or a literal as `rdf:type` in JSON-LD, reading or writing | An IRI | The blank node or literal |

The names of the blank nodes that stand for `[]` can differ too.

## How it is built

`scripts/build.mjs` takes the sources of the pinned `rdflib` and puts the modules in `src/` in place
of its own. A module of rdflib.js that is replaced stays there as `<name>-rdflib`, and ours is built on
it. To move to another version of rdflib.js, change it in `package.json` and in
`scripts/upstream.mjs`, and run both test commands.

rdflib.js is under the MIT licence, in [`LICENSE-rdflib`](./LICENSE-rdflib).
