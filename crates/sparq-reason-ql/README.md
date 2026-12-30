# sparq-reason-ql

<p>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

**Experimental OWL 2 QL query rewriting** for [sparq](../../README.md). PerfectRef
turns a conjunctive query into a union of conjunctive queries (UCQ). On a consistent
DL-Lite_R graph this gives certain answers without materialising a closure.

This unpublished crate has a store-independent gate and extractor. Enable `experimental`
for rewriting or `ql-consistency` for rewriting and consistency checking.

## 🚀 Quickstart

From a workspace checkout, put the ontology and data in the same default graph and run

```sh
cargo run -p sparq-cli --features ql -- query data.ttl turtle --reason ql \
  'PREFIX : <urn:ex:> SELECT ?x ?y { ?x :p ?z . ?y :p ?z }' --format tsv
```

If `:a a :A` and every `:A` has a `:p` successor, the answer includes `(:a, :a)` even
without an asserted `:p` edge. Both atoms can use one anonymous witness. Selecting the
successor itself would still require a known value.

Violations exit 1 naming the axiom. Unknown consistency gives a note with counts.
Unsupported or oversized queries, a missing feature and `reason … ql` exit 2.

In a sibling crate use `sparq-reason-ql = { path = "../sparq-reason-ql", features = ["experimental"] }`.

```rust
# #[cfg(feature = "experimental")] {
use spargebra::SparqlParser;
use sparq_reason_ql::{rewrite_production, rewrite_with_data, DataFacts, TBox};

let axiom = "<urn:Manager> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <urn:Employee> .";
let schema = [axiom.parse().unwrap()];
let q = SparqlParser::new().parse_query("SELECT ?x { ?x a <urn:Employee> }").unwrap();
let ordinary = rewrite_production(&q, &schema).unwrap();
assert_eq!(ordinary.report.disjuncts, 2);

struct Unknown;
impl DataFacts for Unknown {}
let tbox = TBox::extract(&schema);
let specialised = rewrite_with_data(&q, &tbox, &Unknown).unwrap();
assert_eq!(ordinary.query, specialised.query);
# }
```

## ✨ Features

- `as_conjunctive_query` and `as_ucq` check SELECT or ASK over the default graph.
  Each branch binds every projected variable. A body can use named classes, fixed role
  predicates, literal objects, shared blank nodes and paths built with `/`, `^` and `|`.
  Since QL does not enumerate individuals, `?x a owl:Thing` requires another atom on
  `?x` in the branch. The gate drops the type atom and keeps the nonliteral constraint.
  Stable FILTERs on locally bound answer variables and fully bound VALUES rows on answer
  variables stay with their branch. The gate returns `CqError::OutOfScope(reason)` for
  unsupported shapes including OPTIONAL, MINUS, aggregates, FROM, GRAPH, EXISTS, variable
  predicates, schema predicates and recursive, zero-length or negated paths.
- `rewrite` applies PerfectRef (Calvanese et al., JAR 2007). It handles class and role
  inclusion, named equivalences, domain, range, inverse roles and unqualified
  `owl:someValuesFrom owl:Thing` restrictions. A generator can consume only an unshared
  existential outside the answer tuple. Reduction can identify answer columns or bind
  them to constants. Each disjunct restores those columns with BIND before VALUES and
  FILTER. Original subjects cannot bind to literals. SELECT returns distinct projected
  tuples even when several proofs produce the same answer.
  The worklist also folds tree witnesses. Before minimisation or pruning, saturation
  allows `MAX_REWRITING_CQS` (100,000 distinct CQs) across all branches. Exceeding
  the limit returns `CqError::TooLarge` without a partial result.
- `rewrite_production` minimises by containment. One substitution must map both the
  ordered answer tuple and body. An undecided comparison keeps the disjunct.
- `rewrite_with_data` specialises the result to one snapshot. Supply a `TBox` and
  `DataFacts` (defaults disable pruning). Recompute when the data changes.

### Data-aware pruning

`may_match` can rule out an asserted triple pattern, including either constant endpoint.
A class is probed as `(subject, rdf:type, class)`. The other positive evidence comes from
`concept_included` and `role_included` on **asserted** extensions. An existential concept
is the domain of its oriented role. An inverse swaps the pair. An ontology axiom alone
cannot establish any of these facts.

Following the ABox dependency optimisation of Rodríguez-Muro, Kontchakov and Zakharyaschev,
the rewriter closes a copy of a candidate body under verified inclusions. It drops the
candidate only when another live disjunct covers it. A failed or unfinished proof keeps
the candidate. `is_consistent` permits a separate check for bodies that would violate
captured disjointness. Return true only after checking this graph against this ontology.

`RewriteReport` gives `disjuncts_before_minimisation`, final `disjuncts` and counts for
`pruned_empty`, `pruned_inclusion` and `pruned_disjoint`. The remaining decrease is
ordinary containment. If no disjunct survives, SELECT has no rows and ASK is false.

### Consistency and scope

Call `check_consistency(&triples)` or `check_consistency_with(&tbox, &triples)` with
schema and assertions together. Violation queries share a hash index. Each gets its own
CQ limit. Exceeding it gives `Unknown(QlConsistencyGap::RewritingTooLarge)` unless
another query proves inconsistency. Stop on inconsistency because every tuple follows.
For `Unknown`, leave `is_consistent` false and flag potentially incomplete answers.

`TBox::fully_captured()` requires zero skipped axioms and unrecognised schema terms.
QL ignores annotation-only domain, range and subproperty axioms. `skipped_axioms` counts
declared object or datatype subproperties of annotation-only properties and each axiom using
a restriction with conflicting properties or fillers. Qualified existentials and functional roles are outside
the fragment. Uncaptured negatives and unchecked literals can prevent a verdict.

DL-Lite_R and eligible W3C `pr:QL` cases have separate conformance floors.

## 📚 Learn more

- [Inference guide](../../skills/inference/SKILL.md) and [CLI guide](../../skills/cli/SKILL.md)
- Local API reference via `cargo doc -p sparq-reason-ql --all-features --open`
- [OWL 2 QL design](../../research/owl2-el-ql-reasoning-spike.md) and [gate design](../../research/owl2-ql-cq-gate-broadening.md)
- [Agent instructions](../../AGENTS.md) and [contributing](../../CONTRIBUTING.md)

## License

[MIT](../../LICENSE).
