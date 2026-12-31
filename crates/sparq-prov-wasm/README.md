<!-- internal-stub -->
# sparq-prov-wasm

The workbench Lineage tool loads this separate [sparq-prov](../sparq-prov/README.md)
bundle on demand. Build it with `npm run build:prov-wasm` in `js/` and run
`wasm-pack test --node` in this directory.

```js
import init, { derive, explainMissing } from "./sparq_prov_wasm.js";
await init();
const query = "CONSTRUCT { ?s ?p ?o } WHERE { GRAPH ?g { ?s ?p ?o } }";
const result = JSON.parse(derive('<urn:s> <urn:p> "example" <urn:g> .', "nquads", query,
  JSON.stringify({ inputs: ["urn:g"], agent: null })));
const reason = explainMissing("", "nquads", query, JSON.stringify({ s: "<urn:s>" }));
```

`derive(data, format, query, options)` runs CONSTRUCT or DESCRIBE over a dataset. `inputs` and
the optional `agent` are absolute IRIs. The record names the inputs, not the source of each
triple. JavaScript supplies the clock. `triples` holds arrays of three N-Triples terms,
`activity` and `entity` bare IRIs, `turtle` and `nquads` the PROV-O record. Its activity has the
query form as `rdfs:label` and the query under `prov:qualifiedAssociation/prov:hadPlan/prov:value`.

`explainMissing(data, format, query, answer)` says in English why the query lacks an answer
with these values, or any answer for `{}`. It returns `undefined` if there is one. `answer` maps
names of variables to terms as in SPARQL, which may use the prefixes of the query.

Both throw on bad input or a limit: 8 MiB of data, 64 bytes for the format, 64 KiB each for the
query, `options` and `answer`, 256 inputs, and 16 MiB of derived terms. Loading and evaluation have
100,000 fact or row and 32 MiB work limits. See the [skill](../../skills/prov-lineage/SKILL.md) and [license](../../LICENSE).
