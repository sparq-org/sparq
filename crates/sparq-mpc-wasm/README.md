<!-- internal-stub -->
# sparq-mpc-wasm

The three-party engine of [sparq-mpc](../sparq-mpc/README.md) in one browser tab: a sum or count over the
graphs of several holders, with a join, answered without bringing the graphs together. It is research
code that nobody outside the project has audited. All holders and parties run in this one module, so it
shows the protocol and **protects nothing**.

```js
import init, { answerInTurns } from "./sparq_mpc_wasm.js";
await init();
const integer = "http://www.w3.org/2001/XMLSchema#integer";
const result = JSON.parse(answerInTurns(JSON.stringify({
  query: `SELECT (SUM(?pay) > 50000 AS ?enough) WHERE {
    GRAPH ?a { ?p <urn:pays> ?pay } GRAPH ?b { ?p <urn:rents> <urn:flat> } }`,
  holders: [
    `<urn:ada> <urn:pays> "52000"^^<${integer}> <urn:employer> .`,
    "<urn:ada> <urn:rents> <urn:flat> <urn:landlord> .",
  ],
})));
```

Recipe 5c of the [MPC skill](../../skills/mpc/SKILL.md) describes the request and the result. Run
`wasm-pack test --node` in this directory for the tests. [License](../../LICENSE).
