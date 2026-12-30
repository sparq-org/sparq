# sparq-syntax-wasm

**The Turtle reader of [`sparq-core`](../sparq-core/README.md) in WebAssembly**, for JavaScript
libraries that keep their own terms and their own store. [`packages/rdflib-compat`](../../packages/rdflib-compat/README.md)
is built on it.

It is a bundle of its own, because [`sparq-wasm`](../sparq-wasm/README.md) always carries the query
engine. This one has the reader and nothing else.

> Not on crates.io (`publish = false`): a packaging layer built with `wasm-pack`, not a Rust library.

## 🚀 Quickstart

```sh
cd packages/rdflib-compat && npm run build:wasm   # wasm-pack build, and a copy in wasm/
```

```js
import init, { turtleForRdflib } from './wasm/sparq_syntax_wasm.js'
await init()
const table = turtleForRdflib('<#a> <#b> 1, (2 3) .', 'https://example.org/doc')
```

## ✨ Features

- **One result for a whole document.** `turtleForRdflib(text, document)` reads strict Turtle 1.1, and
  so N-Triples, the way rdflib.js does, and throws if the text is anything else. The result is a
  `Table`: every term once, and the statements as numbers into it, in typed arrays and one string. A
  call across the border for each statement would cost more than reading it. `src/table.rs`
  describes the layout, and `readTable` in `packages/rdflib-compat/src/n3parser.js` shows how to
  take it apart. Call `free()` afterwards.
- **Room for other libraries.** The grammar is `sparq_core::ttl::parse_with`. What a library wants
  differently is an implementation of the trait `sparq_core::ttl::Host`: how references are resolved,
  which form numbers have, whether lists stay lists, and how `[]` is named. `src/rdflib.rs` is the
  one for rdflib.js.
- **Tested without a browser.** Everything but the exported function is plain Rust:
  `cargo test -p sparq-syntax-wasm`. The package compares whole documents with rdflib.js.

## 📚 Learn more

- **The package**: [`packages/rdflib-compat`](../../packages/rdflib-compat/README.md).
- **The parser**: [`skills/data-formats`](../../skills/data-formats/SKILL.md).
- **Contribute**: [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
