<!-- internal-stub -->
# sparq-nlq-wasm

The "Ask" bar of the workbench's query tool loads this separate
[sparq-nlq](../sparq-nlq/README.md) bundle on demand. Build it with
`npm run build:nlq-wasm` in `js/` and run `wasm-pack test --node` in this directory.

```js
import init, { Questions } from "./sparq_nlq_wasm.js";
await init();
const data = new Questions('<urn:ada> <urn:worksAt> <urn:acme> .', "ntriples");
const { sparql, error, rounds } = JSON.parse(
  await data.ask("Who works at Acme?", async (prompt) => await myModel(prompt)),
);
data.free();
```

`ask` hands each prompt to your function and reads the reply. The module sends nothing
itself, so it never sees the address or the key of the model. It asks at most three times:
a query that does not parse, writes, calls another endpoint or names an unknown class or
property goes back to the model with the reason. `sparql` is the query that passed, not
its result. When none passed, `error` says why and `sparql` is the last one, if any.
`rounds` lists every prompt, reply and problem. A rejection of your function is passed on.

`prompt(question)` returns the text that `ask` would send first. It holds a summary of the
data with sample values, so show it to people before they send private data.

The third argument of `new Questions(data, format, graph)` is the name that the data have as
a named graph in your store. The queries then read that graph through a `FROM` clause.

A query can pass every check and still answer another question.

See the [NL to SPARQL skill](../../skills/genai-retrieval/SKILL.md) and [license](../../LICENSE).
