# sparq-fedplan-wasm

The federated query planner, [`sparq-fedplan`](../sparq-fedplan/README.md), as a WebAssembly
bundle with a **JSON in, JSON out** API. Give it what each endpoint declares about itself and a
basic graph pattern; it answers which endpoints each pattern keeps or prunes, and the join plan.

It opens no connection and never executes a plan. For SELECT queries, RDF descriptors and
request pushdown use the workbench's [federation bundle](../sparq-fedclient-wasm/README.md).
HTTP execution remains native.

> Not on crates.io (`publish = false`) and not a separate npm package. The site builds it with
> `js/`'s `build:fedplan-wasm` and loads it when the federation demo on `/capabilities` opens.
> The default [`sparq-wasm`](../sparq-wasm/README.md) bundle carries none of it.

## 🚀 Quickstart

```sh
wasm-pack build crates/sparq-fedplan-wasm --target web --release
```

```js
import init, { FederationPlanner } from "./sparq_fedplan_wasm.js";
await init();

const request = {
  sources: [{
    id: "https://social.example/sparql",
    totalTriples: 50000,
    predicates: [{
      predicate: "http://xmlns.com/foaf/0.1/name",
      triples: 2000, distinctSubjects: 2000, distinctObjects: 1970,
    }],
  }],
  patterns: [["?person", "<http://xmlns.com/foaf/0.1/name>", "?name"]],
};
const { selection, plan } = JSON.parse(FederationPlanner.explain(JSON.stringify(request)));
// selection[0] => { pattern: 0, retained: [{ source: 0, estimatedCardinality: 2000 }],
//                   pruned: [], total: 2000 }
```

## ✨ Features

### Request

- **`sources`** (required): one descriptor per endpoint.
  - `id` (required) and `totalTriples` (`void:triples`, default 0).
  - `predicates`: `{ predicate, triples, distinctSubjects, distinctObjects }`, one per
    `void:propertyPartition`. The planner treats the list as complete, so a source is pruned for
    a predicate it does not declare.
  - `classes`: `{ class, entities }`, one per `void:classPartition`. Leave it out when the
    source does not list its classes.
  - `characteristicSets`: `{ subjects, predicates: [{ predicate, avgMultiplicity }] }`, the
    `scs:CharacteristicSet`s a `sparq-server` publishes.
  - `authoritiesComplete` (default `false`): set it only when the declared IRIs name every
    authority the source uses. A false claim can prune a source that holds answers.
- **`patterns`** (required): `[subject, predicate, object]` triples. Each term is `?variable`,
  `<iri>` or a quoted literal in N-Triples syntax.
- **`options`**: `requestCost`, `streamThreshold` and `usePredicateSelectivity`. What you leave
  out keeps the default of `PlanOptions`.

### Answer

- **`selection`**: for each pattern, the `retained` sources with their estimated rows, the
  `pruned` ones and the `total`. Sources are indexes into the request.
- **`plan`**: `joinOrder`, `totalCost`, `rootCardinality` and the joins as `steps`, first join
  first: `{ right, algo, cardinality, cost }`, where `algo` is `Bind`, `Hash` or `Streaming`.

Cardinalities and costs are the planner's abstract estimates over the declared statistics, not
measurements.

### Errors and limits

`explain` throws an `Error` that names the entry at fault: an unknown field, a negative or
fractional count, a relative IRI, a predicate declared twice, or statistics so large that an
estimate overflows. A request is limited to 256 KiB, 32 sources, 32 patterns, 512
characteristic sets and 2,048 bytes per term.

## 📚 Learn more

- [`skills/federated-planning/SKILL.md`](../../skills/federated-planning/SKILL.md): how the
  planner decides, and the native Rust API.
- `tests/api.rs` checks the JSON answers against direct calls of the planner, and
  `tests/fixtures/surface-federation.json` is the sample the site shows.
- [`AGENTS.md`](../../AGENTS.md): contributing.

## License

[MIT](../../LICENSE).
