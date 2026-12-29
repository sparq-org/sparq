<!-- internal-stub -->
# sparq-prov-wasm

The workbench Lineage tool loads this separate [sparq-prov](../sparq-prov/README.md)
bundle on demand. Build it with `npm run build:prov-wasm` in `js/` and run
`wasm-pack test --node` in this directory.

```js
import init, { derive } from "./sparq_prov_wasm.js";
await init();
const result = JSON.parse(derive('<urn:s> <urn:p> "example" <urn:g> .', "nquads",
  "CONSTRUCT { ?s ?p ?o } WHERE { GRAPH ?g { ?s ?p ?o } }",
  JSON.stringify({ inputs: ["urn:g"], agent: null })));
```

`derive(data, format, query, options)` runs CONSTRUCT or DESCRIBE over a dataset.
Use absolute IRIs for `inputs` and the optional `agent`. The record names the listed
inputs. It does not identify the source of each triple. JavaScript supplies the clock.

`triples` contains arrays of three N-Triples terms. `activity` and `entity` are bare
IRIs. `turtle` and `nquads` serialize the same PROV-O record in the default graph.
The activity's `rdfs:label` names the query form. Follow
`prov:qualifiedAssociation/prov:hadPlan/prov:value` for the original query.
The call throws on bad input or a limit. Data may use up to 8 MiB, the format name
64 bytes, the query and options each 64 KiB, and the input list 256 IRIs. Loading and evaluation have
100,000 fact or row and 32 MiB work limits. Derived terms may use up to 16 MiB.

See the [lineage skill](../../skills/prov-lineage/SKILL.md) and [license](../../LICENSE).
