<!-- internal-stub -->
# sparq-fedclient-wasm

Offline [federated planning](../../skills/federated-planning/SKILL.md) for the workbench.
Build with `npm run build:fedclient-wasm` in `js/`. Test here with `wasm-pack test --node`.

```js
import init, { plan } from "./sparq_fedclient_wasm.js";
await init();
const result = JSON.parse(plan(JSON.stringify({
  query: "SELECT ?s WHERE { ?s <urn:p> ?x FILTER(BOUND(?x)) }",
  sources: [{ url: "https://example.org/sparql", interface: "sparql" }],
})));
```

`plan` accepts one SELECT basic graph pattern with FILTERs, ORDER BY and LIMIT. Each
source takes an HTTP(S) URL, `interface` (`sparql`, `brtpf` or `tpf`), optional
`serviceDescription` and `void` as Turtle or N-Triples, and optional brTPF
`maxBindings` (default 1). Discovery uses an in-memory map. No connection opens.
Missing descriptions assume an unversioned service. Missing partitions keep a source.

`selection` lists kept and pruned sources per pattern. `plan` contains the join tree,
order and estimated cost. Missing counts and dependent estimates are `null`.
`requests` lists subqueries with zero-based pushed and local indices into `filters`.
TPF and brTPF use one pattern per request. Their SELECT text describes the pattern.
Nothing executes.

Limits are 512 KiB of JSON, 16 KiB of query (128 KiB expanded), 32 patterns, 64 filter
conjuncts, 32 sources and 4096 bytes per URL. Each RDF document may use 128 KiB,
4096 triples and 1 MiB expanded. Errors throw. [License](../../LICENSE).
