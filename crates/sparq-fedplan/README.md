# sparq-fedplan

**Cost-based federated source selection** and **join planning** over
already-fetched source descriptors — a small, opt-in, **pure and deterministic**
planner with no network I/O (epic sq-3183). From a SPARQL BGP and a set of
`SourceDescriptor`s (VoID property/class partitions + mined `scs:` characteristic
sets) it prunes sources per pattern (HiBISCuS-style **recall-safe**), estimates
cardinality (CostFed skew-aware + characteristic-set star joins), and builds a join
order. An opt-in `adaptive-replan` feature adds stage-boundary re-planning, and the
`StreamJoin` operator spills partitions when its in-memory tables exceed a tuple budget.

> **Opt-in** (`fedplan` / `adaptive-replan` / `foldhash-maps`, OFF by default). The lean
> `sparq-core` / `sparq-engine` build and the WASM artifact are byte-identical
> without this crate. Timings observed on this work box are **non-canonical**.

## 🚀 Quickstart

```toml
[dependencies]
sparq-fedplan = { git = "https://github.com/sparq-org/sparq", tag = "v0.1.6", features = ["fedplan"] }
oxrdf = { version = "0.3", features = ["rdf-12"] }
```

```rust,ignore
use sparq_fedplan::{
    select_sources, plan_bgp, Bgp, TriplePattern, Term, Var,
    SourceDescriptor, SourceId, PredPartition, PlanOptions,
};

// 1. Build a source descriptor (or parse it from /.well-known/void).
let src = SourceDescriptor::builder(SourceId::new("https://a.example/sparql"))
    .total_triples(10_000)
    .predicate(PredPartition {
        predicate: "http://xmlns.com/foaf/0.1/knows".into(),
        triples: 2000, distinct_subjects: 1000, distinct_objects: 1800,
    })
    .build();

// 2. Supply complete predicate partitions and, if listed, complete class partitions.
//    Missing entries can prune a source.
let bgp = Bgp::new(vec![
    TriplePattern::new(
        Term::Var(Var::new("s")),
        Term::Iri("http://xmlns.com/foaf/0.1/knows".into()),
        Term::Var(Var::new("o")),
    ),
]);
let sources = [src];
// Class partitions also cover rdf:type when it has no property partition.
let selection = select_sources(&bgp, &sources);

// 3. Plan the join (greedy selectivity-first order).
let plan = plan_bgp(&bgp, &selection, &sources, &PlanOptions::default()).unwrap();
let _order: Vec<usize> = plan.join_order();
```

## ✨ Features

- **`fedplan`** (off by default) — `select_sources` (HiBISCuS recall-safe pruning +
  CostFed skew-aware cardinality) and `plan_bgp` (greedy join planning using
  characteristic-set star-join cardinality). The planner chooses `Bind` or `Hash`
  by cost and switches `Hash` to `Streaming` when the combined input estimate
  exceeds `stream_threshold`. Also exposes `StreamJoin`, an
  ANAPSID-style non-blocking symmetric hash join with bounded operator spill, for
  streaming execution of large joins without materialising a full side up front.
- **`foldhash-maps`** (implies `fedplan`) — uses foldhash for descriptor maps and sets.
- **`adaptive-replan`** (off by default; implies `fedplan`) — `AdaptiveExecutor`:
  mid-execution plan switching at stage boundaries when observed cardinalities or
  source latencies diverge from estimates past a policy factor, with hysteresis to
  prevent thrashing. Soundness boundary: only the not-yet-started suffix is reordered;
  BGP join is commutative/associative so results are unchanged.

All features are **off by default**. The crate is `forbid(unsafe_code)`.

## 📚 Learn more

- `skills/federated-planning/SKILL.md` — full public-API surface: recall-safety
  invariant, `StreamJoin` spill correctness proof, EWMA latency heuristics, and
  the `sparq-fedclient` consumer that calls this planner.
- `research/feature-research-federation.md` — the design record.
- `crates/sparq-fedclient` — the streaming federation client (epic sq-dnko) that
  discovers remote source capabilities, calls `select_sources` + `plan_bgp`, and
  streams results back over the HTTP transport.
- [`sparq-fedplan-wasm`](../sparq-fedplan-wasm/README.md) runs the planner in the browser.
- [`sparq-fedclient-wasm`](../sparq-fedclient-wasm/README.md) adds SELECT parsing,
  descriptor discovery and request planning for the workbench.
- `AGENTS.md` — contributing guidelines.

## License

MIT — see the workspace [LICENSE](../../LICENSE).
