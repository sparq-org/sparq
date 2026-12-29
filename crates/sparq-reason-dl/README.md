# sparq-reason-dl

<p>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

**Opt-in OWL 2 Direct Semantics and [profile checks](https://www.w3.org/TR/owl2-profiles/)**
for [sparq](../../README.md). Depending on this crate gives you the OWL 2 structural
model, DL restrictions, EL/QL/RL membership checks and the hypertableau in `owl2dl`.
The separate ALCH model has its own extractor, grammar checks for routing and tableau.
The `dispatch` feature enables the combined Direct-Semantics checker and its optional
reasoner dependencies. The core engine and default wasm build stay independent.

## 🚀 Quickstart

Use `owl2dl::extract(&dict, &triples)` to read an ontology. Pass it to
`owl2dl::check_dl(&dict, &onto)`, then call `owl2dl::check_profiles(&dict, &onto, &dl)`
with that report. [The example](src/owl2dl/mod.rs) checks all three profiles.

`report.el.verdict()`, `report.ql.verdict()` and `report.rl.verdict()` return `Some(true)`
only for confirmed DL and profile membership, including EL's chain and range rule.
Any violation gives `Some(false)`. An incomplete check with no violations gives `None`.
Each grammar finding appears once per axiom, construct and entity. Messages share
`Arc<str>` storage and abbreviate long terms. Use `source` for the original triples.
EL cites the first missing range per chain in axiom order. Unloaded imports and
exhaustion of `owl2dl::EL_CHAIN_RANGE_BUDGET` appear in `unchecked`.

For ALCH routing, use the smaller model from `sparq_reason_dl::extract`.

```rust
use sparq_core::Graph;
use sparq_reason_dl::{extract, ExtractError};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
const TTL: &str = r#"
  @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
  @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
  :A rdfs:subClassOf :B .
"#;
let (dict, triples) = Graph::parse_to_triples(TTL, "turtle")?;

// Fail-closed: the whole graph maps into the ALCH structural model, or the FIRST
// out-of-fragment / malformed triple is returned as a typed error.
match extract(&dict, &triples) {
    Ok(onto) => assert_eq!(onto.len(), 1),          // one SubClassOf axiom
    Err(ExtractError::OutOfFragment(_)) => {}       // e.g. a cardinality / nominal / inverse
    Err(_) => {}
}
# Ok(()) }
```

## ✨ Features

- **Structural ALCH model** (`model`) — `Axiom` / `ClassExpression` / `ObjectPropertyExpression`
  enums for the fragment: named classes, `owl:Thing`/`owl:Nothing`, `owl:intersectionOf` (⊓),
  `owl:unionOf` (⊔), `owl:complementOf` (¬), `owl:someValuesFrom` (∃R.C), `owl:allValuesFrom`
  (∀R.C) over **named object properties**; GCIs, `owl:equivalentClass`, `owl:disjointWith`,
  `rdfs:subPropertyOf`, `rdfs:domain`/`rdfs:range`, and a **ground ABox**. Purely structural —
  no semantics are attached at L1.
- **ALCH reverse RDF mapping** (`extract`) — the entire graph must map to the fragment.
  `ExtractError` distinguishes unsupported logical constructs, data constructs, malformed
  lists or expressions and unclassifiable predicates. The ALCH model omits annotations,
  declarations and ontology headers. The full structural model preserves them.
- **Forward RDF renderer** (`render`, bead sq-pbz04.4.7) — `render_to_triples(&Ontology, &mut Dict)`
  maps the structural model back to OWL RDF triples (the inverse of `extract`), enabling
  full-fragment round-trip testing (`RDF → extract → render → extract` ≡ same model) and
  diagnostics via `render_to_turtle`. No extra deps; always compiled.

**ALCH routing (L2).** `profile::profiles(onto)` returns the first grammar mismatch per
profile for the small model used by `DirectChecker`. `profile::profiles_from_extraction`
returns `Membership::Unknown` on extraction failure. For membership on the full model,
use `owl2dl::check_profiles` as above.

**ALCH tableau (L3, bead sq-pbz04.4.3):** `tableau::consistency(&Ontology, Budget)` and
`tableau::class_satisfiability(&ClassExpression, &Ontology, Budget)` decide
consistency / class satisfiability for the ALCH fragment via a completion-forest tableau —
internalisation of every GCI, left-to-right disjunction trials, rules matched modulo the
`subPropertyOf` closure, **ancestor subset blocking** and
[dependency-directed backjumping](../../research/alch-backjumping.md).
`tableau::consistency_from_extraction` is the fail-closed RDF-level entry. Verdicts
are tri-state (`Satisfiable` / `Unsatisfiable` / `Unknown`); budgets are deterministic COUNTS
(`max_nodes` / `max_rule_applications` — wall-clock banned). The termination + soundness +
completeness argument (Baader–Sattler 2001) is reproduced in the `tableau` module docs. `nnf`
supplies negation normal form and the finite subexpression closure the argument rests on.

**Fragment dispatch (L4, bead sq-pbz04.4.4, feature `dispatch`):** consistency checking
across guarded RL/EL/QL branches, the ALCH tableau and, for the rest of OWL 2 DL, `owl2dl`, plus
entailment-by-refutation. Legally punned IRIs are decided, each use on its own; graphs that are not
OWL 2 DL ontologies are `Unknown`. See the
[crate-level rustdoc](src/lib.rs) for guards, fallback rules and entailment details. The optional reasoner
dependencies stay **off by default**, so L1–L3 stay dependency-light.

**Transitive roles (opt-in `dl_transitive`, OFF by default, sq-zfwzq):** `owl:TransitiveProperty`
via the tableau's ∀₊-rule, argued in the `tableau` docs §5a. Transitivity-bearing premises may
also supply the already-established role kind for declaration-free conclusion assertions;
unknown conclusion predicates still fail closed. The ALCH layers reject (never mis-map)
inverses, cardinality, nominals, `sameAs`, datatypes and keys; `owl2dl` covers them.

**OWL 2 DL hypertableau (`owl2dl`).** Use `extract` and `check` for consistency,
classification and a strict OWL 2 DL profile report with `annotation_only` diagnostics.
Unresolved ordinary assertion predicates stay visible when filtering those diagnostics.
`Classification::direct_inferred` selects strict covers beyond the asserted named hierarchy.
Pass `DatatypeMap::Extended` to `extract_with_datatype_map` and `check_with_datatype_map`
for XSD dates, times, years, year-months and durations in logical axioms. The extension
supports named ranges and literals. Extended datatype facet restrictions remain undecided.
`entails` decides whether one graph entails another (conclusion blank nodes are existential).
`justify` uses bounded rechecks to find subset-minimal sets of logical axioms. It returns
their N-Triples and separate typing declarations, including inferred entity kinds. Replay
both lists together with the original datatype map.

## 📚 Learn more

- **How-to** — [`skills/inference/SKILL.md`](../../skills/inference/SKILL.md) (Direct-Semantics section).
- **Design** — [`research/owl2-direct-semantics-scoping.md`](../../research/owl2-direct-semantics-scoping.md)
  (the layered fail-closed scope, the ALCH fragment, and the deferral ledger).
- **Contribute** — [`AGENTS.md`](../../AGENTS.md) and [`CONTRIBUTING.md`](../../CONTRIBUTING.md).

## License

[MIT](../../LICENSE).
