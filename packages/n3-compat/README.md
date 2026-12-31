# @sparq-org/n3-compat

The API of [N3.js](https://github.com/rdfjs/N3.js) with other parts inside: a lexer and parser in
WebAssembly, and a store and a rule engine that keep quads in typed arrays. The terms, the writer and
the stream classes are N3.js as it is.

The package isn't published yet. It is built and tested in this repository:

```sh
npm ci --ignore-scripts          # in the root of the repository
cd packages/n3-compat
npm run build                    # needs wasm-pack and the wasm32 target of Rust
npm test                         # compares random input with N3.js
npm run test:upstream            # N3.js's own test suite on this package
```

## Use

Import it where you import `n3`. Nothing else changes:

```js
import { Parser, Store } from '@sparq-org/n3-compat'

const store = new Store(new Parser().parse('@prefix : <http://example.org/> . :a :knows :b .'))
store.getObjects('http://example.org/a', 'http://example.org/knows')
```

- **Modules.** `lib/` (CommonJS) and `esm/` have a file for each module of N3.js, so `n3/lib/…` can be
  replaced too. The types are those of `@types/n3`.
- **A page without a bundler.** `browser/n3.min.js` is a classic script with the global `N3`, and
  `browser/n3.esm.min.js` an ES module. Neither loads another file.
- **Nothing to load first.** The WebAssembly module is part of the JavaScript, and is compiled at the
  first use of a parser or lexer. A program that imports neither gets a bundle without it.

A page needs a browser that compiles such a module on its main thread: any Firefox or Safari with
WebAssembly, and Chrome or Edge from version 115. If the page has a content security policy, that has
to allow `'wasm-unsafe-eval'`.

## What is replaced

| Part | How |
| --- | --- |
| `Lexer`, `Parser`, `StreamParser` | A port to Rust in [`sparq-n3js-wasm`](../../crates/sparq-n3js-wasm), with the same quads, tokens and errors. JavaScript gets whole batches: every term once, and the quads as numbers |
| `Store` and the views it returns | Each quad is four numbers in one array, with a hash table beside it. Sorted lists for patterns are made when a pattern needs them |
| `Reasoner` | New quads are matched with the rules through hash chains, in the memory of the store |
| `readable-stream`, in browsers only | A port of the part that N3.js needs, in `src/streams.js`. Bundlers take it because of the field `browser` in `package.json`. Node.js keeps the package |

The store and the rule engine are JavaScript on purpose. Memory of a WebAssembly module isn't freed
with the objects that use it, and N3.js has no call to close a store. Most of the time of a store also
goes into the terms that it takes and returns, which are JavaScript objects in any case.

## Where the result differs

| Case | N3.js | Here |
| --- | --- | --- |
| A rule that applies to what it has just concluded | Some conclusions can be missing | All of them are drawn |
| Some wrong uses of `@forSome` and `@forAll` | A `TypeError` from inside the parser | A syntax error |
| Tokens after a syntax error, in a parser with `onToken` | The rest of the same piece of text is still read | Reading stops |
| Half of a surrogate pair in a literal, which no file can have | Kept | Replaced by U+FFFD |
| Private functions of the lexer, the parser and the store | | Not there, except those that N3.js's tests or streams use |

For everything else, `npm test` compares the two on random documents, in one piece and in many, and on
random operations on stores. `scripts/upstream.mjs` names the few tests of N3.js that can't pass here,
because they call or watch private functions, and it fails if any other test does.

## How it is built

`scripts/build.mjs` takes the sources of the pinned `n3` and puts the modules in `src/` in place of its
own. To move to another version of N3.js, change it in `package.json` and in `scripts/upstream.mjs`,
bring its changes over to `src/` and to the crate, and run both test commands.

N3.js and readable-stream are under the MIT licence, in [`LICENSE-N3.js`](./LICENSE-N3.js) and
[`LICENSE-readable-stream`](./LICENSE-readable-stream).
