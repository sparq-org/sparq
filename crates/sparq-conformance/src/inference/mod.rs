//! The inference/reasoning conformance suites (run by the
//! `sparq-inference-conformance` binary):
//!
//! 1. **RDF Semantics** (`rdfmt`) — w3c/rdf-tests `rdf/rdf11/rdf-mt`: simple /
//!    RDF / RDFS entailment + datatype (D) entailment and inconsistency.
//! 2. **OWL 2 RL** (`owl_suite`) — the W3C OWL WG test-case export, filtered
//!    to RDF-based-semantics tests applicable to the RL profile, run through
//!    `sparq_reason::materialize_owl_rl` + `inconsistencies`.
//! 3. **N3** (`n3_suite`) — the w3c/N3 community-group manifests (reasoner +
//!    parser + extended), run through the `sparq_reason::n3` engine.
//! 4. **SPARQL entailment regimes** (`sparql_entail`) — `sparql11/entailment`,
//!    evaluated as query-over-materialized-closure.
//!
//! Shared machinery: `entail` (regime closures, the bnode-homomorphism
//! entailment check, D-inconsistency), `report` (the honest four-bucket
//! scoreboard: pass / fail / documented divergence / out-of-scope-with-reason).

pub mod entail;
mod json_value;
// The optional Direct arm checks both profile tag directions on the full
// OWL 2 model and uses DirectChecker for consistency and entailment.
// tests/dl_suite.rs gates these lanes separately from the inference binary.
#[cfg(feature = "dl-direct")]
pub mod dl_suite;
pub mod n3_suite;
pub mod owl_suite;
pub mod rdfmt;
pub mod report;
pub mod sparql_entail;
