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

`ask` hands each prompt to your function and reads the reply, three times at most. The module
sends nothing itself, so it never sees the address or the key of the model. A query that does
not parse, writes, calls another endpoint or names an unknown class or property goes back to
the model with the reason. `sparql` is the query that passed. It has not run, and it can still
answer another question. When none passed, `error` says why. `rounds` lists every prompt,
reply and problem.

`prompt(question)` returns the text that `ask` would send first, with sample values from the
data. A third argument of `new Questions` names the graph that the data are in your store: the
queries then read it through a `FROM` clause.

See the [NL to SPARQL skill](../../skills/genai-retrieval/SKILL.md) and [license](../../LICENSE).
