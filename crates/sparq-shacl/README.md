<!-- sq-inzv: README brought to template. -->
# sparq-shacl

<p>
  <a href="https://crates.io/crates/sparq-shacl"><img src="https://img.shields.io/crates/v/sparq-shacl.svg" alt="crates.io"></a>
  <a href="https://docs.rs/sparq-shacl"><img src="https://docs.rs/sparq-shacl/badge.svg" alt="docs.rs"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

Opt-in **SHACL Core + SHACL-SPARQL** validation over [`sparq_core::Graph`]s.
Core checks use dictionary IDs. For multiple IRI targets, a sole `sh:sparql` constraint can use default
graph indexes for outgoing projections with an optional object test. Single-edge `EXISTS` and `NOT EXISTS`
probes require a node shape, indexed targets and no pending updates. Only engine calls count toward
`sparql_constraint_executions()`. Reports support `to_turtle()`, `to_ntriples()`, `to_json()` and `to_text()`.

Like `sparq-reason`, this crate is **isolated**: `sparq-core` / `sparq-engine` never depend on
it, so the core engine and the default wasm bundle carry zero SHACL code. The browser/JS
consumer opts in through `sparq-wasm`'s non-default `shacl` feature
(`Store.validate(data, shapes, format)`, a drop-in for `rdf-validate-shacl`).

## 🚀 Quickstart

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
use sparq_core::Graph;

let data = Graph::load_str(r#"
    @prefix ex: <http://example.org/> .
    ex:alice a ex:Person ; ex:age "thirty" .
"#, "turtle")?;

let shapes = Graph::load_str(r#"
    @prefix sh: <http://www.w3.org/ns/shacl#> .
    @prefix ex: <http://example.org/> .
    @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    ex:PersonShape a sh:NodeShape ;
      sh:targetClass ex:Person ;
      sh:property [ sh:path ex:age ; sh:datatype xsd:integer ; sh:minCount 1 ] .
"#, "turtle")?;

let report = sparq_shacl::validate(&data, &shapes);
if !report.conforms {
    eprintln!("{}", report.to_text());   // or report.to_turtle() for the report graph
}
// SHACL-1.2 default `conforms` fails on {Violation,Warning,Info}; the stricter toggle:
if report.conforms_violations_only() { /* fails on sh:Violation only */ }
# assert!(!report.conforms);
# Ok(()) }
```

Reuse `ShapesModel::parse(&shapes)` across data graphs with `validate_with_model` or recheck specific nodes with `validate_focus_nodes`. If the class hierarchy stands in the shapes graph, add `.with_sub_class_of_in_shapes_graph(true)` to the model.
Run `cargo run -p sparq-shacl --example validate -- data.ttl shapes.ttl [--turtle]`.

## ✨ Features

- **W3C core conformance — 98 / 98 (100%)** of the core `sht:Validate` entries of the
  official [w3c/data-shapes](https://github.com/w3c/data-shapes) SHACL 1.0 suite.
  Run `fetch-shacl-tests.sh` then `cargo test -p sparq-shacl --test w3c_core`.
- **SHACL 1.2 Core constraints** cover lists, path comparisons, reifiers and
  per-constraint severity, messages and deactivation. `sh:equals`, `sh:disjoint` and
  `sh:subsetOf` preserve value order and repeated violations when checking membership.
  See the SHACL validation skill and [conformance gap map](../../research/shacl12-conformance-gap.md).
- **SHACL 1.2 conditional shapes** check focus nodes through `sh:condition`, including nested
  shapes and shape-class superclasses. Failed checks surface as strict errors and
  lenient diagnostics. Only conforming candidates qualify for `sh:targetWhere`.
  A conforming `sh:someValue` candidate resolves the check even if another failed.
- **SHACL-SPARQL and custom components** — `sh:sparql` (§5.2) reports `sh:sourceConstraint`.
  Pre-bound variables reach every part of a query, also in validators, targets and SPARQL rules.
  The W3C `sparql/*` suites cover `sh:ConstraintComponent`, `sh:parameter` and `sh:validator` (§6),
  including syntax and constraints on parameter values.
- **SHACL 1.2 node expressions** — with or without `shacl-af`, `eval_node_expression_result`
  distinguishes empty output from failure. SELECT expressions reject `SERVICE` even in `EXISTS`.
  `sum` preserves decimal precision within capacity. SPARQL functions support custom bodies.
  `sparql:encode-for-uri` and its earlier name `sparql:encode` both use `ENCODE_FOR_URI`.
- **`query-budget`** (opt-in, implied by `validate-service`) adds `NodeExpressions` to reuse a parsed
  shapes graph and `with_query_budget` to bound validation and nested queries. Rows include validation
  results. Only scopes sharing the exhausted limit stop, even if validation skips the query.
- **SHACL Advanced Features (opt-in `shacl-af`)** — `sh:TripleRule`, `sh:SPARQLRule`, value rules,
  `sh:expression` and `sh:nodeByExpression`. `apply_rules` and standalone `conforms` use SHACL 1.0
  result semantics. Use `conforms_shacl12` for SHACL 1.2 standalone shape checks.
  `validate_with_domain` (and its model variant) selects asserted facts or `data ∪ inferred`. `apply_rules_in_scope` /
  `expand_dataset` take a `GraphScope` and a `Destination`, keeping asserted named graphs (gh-6614). Off ⇒ none compiles.
- **Differential fuzzing** — a deterministic SplitMix64 fuzzer (`tests/diff_fuzz.rs`)
  cross-checks reports against pluggable reference engines (pySHACL, Jena SHACL, the
  Zazuko / `rdf-validate-shacl` Node engines); `#[ignore]`d, a nightly CI lane.
- **Full path + target support** — all SHACL path forms (sequence / alternative /
  inverse / `zeroOrMore`·`oneOrMore`·`zeroOrOne`), `sh:targetNode`/`Class`/
  `SubjectsOf`/`ObjectsOf` + implicit class targets, the SHACL-1.2 targets
  `sh:targetWhere`/`sh:shape`/`sh:ShapeClass` + targets & value nodes computed by
  `sh:select`/`sh:sparqlExpr` or, with `shacl-af`, any node expression (sq-rnkdh), plus `sh:severity`/`sh:message`/`sh:deactivated`.
- **SHACL Compact Syntax parser (opt-in `scs`, deprecated: use [`sparq-shaclc`](../sparq-shaclc/README.md))** — `parse_scs(text, base)` / `parse_scs_to_graph(text, base)` turn a
  [W3C SHACL Compact Syntax](https://w3c.github.io/shacl/shacl-compact-syntax/) document into shapes triples `validate` consumes;
  round-trips **32/32** vendored W3C fixtures graph-isomorphically; zero new deps. Off ⇒ none compiles.
- **SPARQL-RL (opt-in `sparql-rl`, default off)** — `sparql_rl::{parse, check_well_formed, stratify, infer, infer_with_limits}` provide syntax, well-formedness checks, dependency stratification and delta-driven recursive inference over one incremental working graph. Earlier bindings restrict cyclic delta joins and matches inside triple terms. Deterministic XSD casts in FILTER preserve delta evaluation. IMPORTS is refused. See the usage skill and module docs for limits and pinned conformance.
- **Shapes-graph assembly (opt-in `imports`)** — `resolve_shapes_graph`/`resolve_imports`:
  `sh:shapesGraph` + cycle-guarded `owl:imports` closure via a caller-supplied loader. Off ⇒ none compiles.
- **Validation inside a query (opt-in `validate-service`)** — `service::ValidateService` answers
  `SERVICE <urn:sparq:shacl:validate>` with one row per result, in the SHACL results vocabulary.

## 📚 Learn more

- **How-to** — [`skills/shacl-validation/SKILL.md`](../../skills/shacl-validation/SKILL.md)
  (the exhaustive supported-constraint list and the report shape). SPARQL constraints, validators and targets retain VERSION metadata through prebinding. Unsupported labels use the existing ill-formed-shape policy; see the [EBV dialect contract](../../skills/sparql-query/ebv-dialects.md).
- **API reference** — [docs.rs/sparq-shacl](https://docs.rs/sparq-shacl).
- **Spec** — W3C SHACL (Core, SPARQL, AF); the surface is pinned by [`tests/`](tests/).
- **Contribute** — [`AGENTS.md`](../../AGENTS.md).

## Scope and non-goals

`validate_strict` rejects invalid pre-binding, malformed shapes, unsupported entailment and declared
rule failures. `validate` reports diagnostics. Neither fully validates SHACL itself. Admission follows
SHACL 1.2 by default. `validate_strict_shacl10` uses Appendix A, counts nested results at any severity
and ignores shape-owned `sh:condition`. SHACL 1.2 rule entailment uses `rules12` with `shacl-af`.
Constraints and validators can query `$shapesGraph` and SPARQL rules can query the asserted `<urn:graph:base>`.
Nested shapes report once per parent route. Re-entrant recursion conforms. Paths and node expressions
nest up to 64 levels (`path::MAX_DEPTH`).

## License

[MIT](../../LICENSE).
