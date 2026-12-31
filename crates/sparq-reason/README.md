# sparq-reason

<p>
  <a href="https://crates.io/crates/sparq-reason"><img src="https://img.shields.io/crates/v/sparq-reason.svg" alt="crates.io"></a>
  <a href="https://docs.rs/sparq-reason"><img src="https://docs.rs/sparq-reason/badge.svg" alt="docs.rs"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

**Opt-in RDFS / OWL-RL / Notation3 reasoning** for the [sparq](../../README.md) RDF engine.

[Exact temporal ordering](../../skills/zk-query-proofs/references/exact-temporals.md) serves `substrate-compare`.

The reasoner forward-chains the closure (RDFS, OWL 2 RL axioms, or
user-supplied N3 rules — including RDF 1.2 `<< s p o >>` quoted-triple terms in rule
bodies and heads) over dictionary-encoded triples and **materializes** the entailed
facts, so querying stays exactly as fast as before. Reasoning runs over integer ids (joins
on fixed-width keys); the closure can be maintained incrementally under inserts/deletes, and
the non-default `explain` feature answers `why(triple)` with a proof tree. This crate is
**isolated** — depend on it to get reasoning; the core engine and wasm build carry zero cost.

## 🚀 Quickstart

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use sparq_core::Graph;
use sparq_reason::{materialize, Profile};

// Parse to (Dict, triples), expand in place with every entailed triple, then index.
let (mut dict, mut triples) = Graph::parse_to_triples(turtle, "turtle")?;
let _added = materialize(Profile::Rdfs, &mut dict, &mut triples); // OwlRl includes RDFS
let g = Graph::from_parts(dict, triples);
# let _ = g;
# Ok(()) }
# const turtle: &str = "<http://ex/a> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://ex/b> .";
```

## ✨ Features

- **RDFS entailment** — the non-explosive subset (rdfs2/3/5/7/9/11), materialized in one pass.
- **OWL 2 RL** — property/class axioms over the same fixpoint engine; use `sparq-reason-el`
  for complete class classification.
- **D-entailment** (opt-in `d-entail`) — `Profile::D`: rdfD1 datatype-typing rule under a
  recognized 30-XSD-datatype map (string/normalizedString/token + the
  language/Name/NCName/NMTOKEN pattern-restricted types, boolean, 13 integer types, decimal,
  double, float, date/dateTime/dateTimeStamp, anyURI, hexBinary/base64Binary; plus always-on
  `rdf:langString`) with **correct typed value-space equality** (`"1"^^xsd:integer` =
  `"1.0"^^xsd:decimal`, never f64). Fail-closed: unmapped datatypes/facet-invalid literals
  rejected; `xsd:time`, durations, XML datatypes deferred.
- **Notation3** — `{ … } => { … }` rules with EYE-validated builtins and shared exact
  decimal arithmetic. A premise-local `@forAll` requires an independent universal from
  the current document or closure. Inline `log:conclusion` and `log:supports` apply outer
  bindings before closing the formula. Enclosing universals stay fixed during that run.
  A formula supplied by a variable keeps its stored terms. Quantified implications match only
  asserted rules, including those with an empty premise.
  Use `reason_n3_terms` for universal facts, `reason_n3_query` for projections and
  `reason_n3_pass_all` for closure plus rules. See the [inference guide](../../skills/inference/SKILL.md)
  for containment, proof trees and `ClosureLimits`. `n3-shuttle` adds a generated second parser.
- **[RIF-Core](https://www.w3.org/TR/rif-core/)** (opt-in `rif-core`) — `rif::Document::closure`
  validates range restriction and runs Horn rules on the shared id-level rules kernel, with
  body equality by substitution and numeric value comparison and lists as terms.
- **[RIF-DTB](https://www.w3.org/TR/rif-dtb/) builtins** (opt-in `rif-builtins`, part of `rif-core`)
  — its functions, predicates, guards and casts in RIF and as N3 predicates. See `rif_dtb`.
- **Incremental maintenance** — `MaterializedGraph` (and `MaterializedN3Graph` for stratified
  N3 rules, negation included) follows inserts/deletes; cost scales with the change.
- **Stratified Datalog** (opt-in `datalog`) — a small native rule dialect (RDFox-parity
  track): single or grouped `NOT { atom, atom }` (negation as failure), `AGGREGATE … BIND
  COUNT(DISTINCT ?v)/SUM/MIN/MAX/AVG(?v) AS ?c`, variable predicates, and numeric `FILTER`
  over the shared exact/float/double tower. The **stratification checker** rejects cycles
  through NOT/AGGREGATE and conservatively couples variable predicates to every relation;
  the shared kernel runs each stratum without closure limits and also fires DRed rules.
  Each `NOT` search stops at its first match per outer key. Enable it in the CLI with
  `sparq-cli --features datalog` as `--reason datalog:<rules.dlog>`. <!-- sq-a7bmo, sq-p4zci -->
- **Quoted-triple inference** (opt-in `quoted-triples`) — RDF 1.2 reifier rules for the
  OWL-RL profile: **reif-dtr** destructures `R rdf:reifies <<( s p o )>>` into the classic
  `rdf:subject`/`rdf:predicate`/`rdf:object` view of `R` (so RL rules reason over reifier
  annotations and the recovered components), and **reif-ctr** constructs the reifies
  triple from classic-reification data — restricted to EXISTING triples over leaf
  components so the Herbrand base stays **finite** (termination argument in the `reify`
  module docs). Triple terms stay **opaque**: reification never asserts the referent triple,
  and nothing rewrites inside a triple term; `ReifyMode::DestructureOnly` drops reif-ctr for
  STRICT opacity (batch, or `MaterializedOwlGraph::with_reify_mode`). Off by default — a
  deliberate, non-normative extension; plain `Profile::OwlRl` closures are unchanged.
- **Proof trees** (`explain` feature) — `why(triple)` returns which rule fired from which
  premises, recursively down to asserted facts (a flat, ZK-witness-friendly shape). **Rule costs** (`profile` feature) — `materialize_profiled` reports the time, conclusions and new facts of each RDFS / OWL-RL rule.
- **RIF/XML importer** (opt-in `rif-xml`) — parse the W3C RIF-Core XML presentation
  syntax into a `rif::Document` with Or-split and Exists-flatten desugaring; fail-closed
  taxonomy rejects `Import` directives, non-Core elements, unknown builtins, non-RIF
  namespaces, over-deep nesting, and malformed XML with named error variants. See `rif_xml`.
- **Shared join kernels** (opt-in `substrate-join`) — the RDFS predicate join (rdfs2/3/7)
  and the rdfs9 type join drive the *same* `sparq-substrate::join` hash-join body the SPARQL
  engine drives, supplying the reasoner's own key projection + budget monomorphically.
  Also covers the OWL-RL semi-naive Δ⋈full adjacency (`prp-fp`, `prp-ifp`, `prp-trp`): a
  persistent `DeltaAdj` (two `DeltaTable`s, `sq-qonbz.2`) replaces the per-round `FxHashMap`
  probes — same closure output, only the join machinery changes.
  Off by default; byte/bundle ratchets unchanged.
- **Shared term total order** (opt-in `substrate-compare`) — `compare::IdTerm` implements the
  substrate's `CompareTerm` for dictionary ids, so ordering entailed solutions
  (`compare::sort_ids` / `compare::compare_ids`) is parity-identical to the SPARQL engine's `ORDER BY`
  total order (pinned byte-for-byte against a real engine query by `tests/compare_parity.rs`).
  Since sq-wjl8i this is a genuine TOTAL order across mixed literal kinds — kind-first rank,
  exact mixed-tier numeric ties, NaN totalised first (see the substrate `compare` docs).
  Monomorphic (no trait object on the sort loop) and purely additive — no materialiser calls
  it, so the entailed closure and its emission order are unchanged. Off by default.
- **Compiled rules** (opt-in `compiled-rules`) — `n3::compiled` evaluates rules over
  `[Id; 3]` facts on the same kernel with N3 limits. Supports store-scoped `log:includes` and
  `log:notIncludes`, selected `log:` and `string:` builtins and RDF 1.2 triple terms
  (`<<( s p o )>>`). A single quantified implication with a ground head is checked
  against asserted rules at compile time. See `tests/compiled_equivalence.rs`.

## 📚 Learn more

- **How-to** — [`skills/inference/SKILL.md`](../../skills/inference/SKILL.md) (profiles, incremental maintenance, proof trees, CLI seam).
- **API reference** — [docs.rs/sparq-reason](https://docs.rs/sparq-reason).
- **Design** — [`research/`](../../research) and [`ARCHITECTURE.md`](../../research/ARCHITECTURE.md).
- **Performance** — see the [benchmarks dashboard](https://sparq.jeswr.org/dev/bench).
- **Contribute** — [`AGENTS.md`](../../AGENTS.md) and [`CONTRIBUTING.md`](../../CONTRIBUTING.md).

## License

[MIT](../../LICENSE).
