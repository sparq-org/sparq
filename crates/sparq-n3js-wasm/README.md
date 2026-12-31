# sparq-n3js-wasm

**The lexer and parser of [N3.js](https://github.com/rdfjs/N3.js) in Rust**, compiled to WebAssembly
for [`packages/n3-compat`](../../packages/n3-compat/README.md), a package with the API of N3.js.

It is a port and not a user of sparq's own parsers, because a replacement has to give the same quads
in the same order, the same tokens, and the same errors in the same places. It also reads documents
in pieces, and Notation3 next to Turtle, TriG, N-Triples and N-Quads.

> Not on crates.io (`publish = false`): a packaging layer built with `wasm-pack`, not a Rust library.

## 🚀 Quickstart

```sh
cd packages/n3-compat && npm run build:wasm   # wasm-pack build, and a copy in wasm/
```

`Reader` is the only type. JavaScript calls `start` with the options of a document, writes a piece of
its bytes into `room` and calls `feed`, then calls `run` until the results are all read.
[`src/N3Parser.js`](../../packages/n3-compat/src/N3Parser.js) in the package shows it.

## ✨ Features

- **Few calls across the border.** `run` gives a batch: every new term once as text, and the quads as
  numbers of terms, in lists whose addresses `places` returns. `recycle` empties them for the next.
- **Same errors.** Messages, lines, and the token and state in the context of an error are those of
  N3.js.
- **Few dependencies.** `wasm-bindgen` is the only one, so that the module stays small.
- **Tested without a browser.** `cargo test -p sparq-n3js-wasm` reads documents in one piece, byte by
  byte, and from the tokens of another lexer. The package compares random documents with N3.js.

## 📚 Learn more

- **The package**: [`packages/n3-compat`](../../packages/n3-compat/README.md).
- **sparq's own parsers**: [`skills/data-formats`](../../skills/data-formats/SKILL.md).
- **Contribute**: [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE). N3.js is under the MIT licence too, in [`LICENSE-N3.js`](./LICENSE-N3.js).
