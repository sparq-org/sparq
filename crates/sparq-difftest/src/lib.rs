//! Engine-independent comparison of SPARQL answers and admission decisions.
//!
//! The query differential in `sparq-bench fuzz` compares sparq with in-process Oxigraph
//! and, with `--jena`, Apache Jena ARQ. The in-process adapters copy the term components
//! into [`Term`]. The Jena adapter reads [`json`] bindings and graph cells. The fuzzer
//! generates SELECT, ASK, CONSTRUCT and DESCRIBE queries and compares every pair of
//! answers with [`answer::Answer::compare`].
//!
//! # Independence
//!
//! Canonicalising every engine's output with the engine under test could hide a shared
//! error. This crate has no sparq dependencies. [`numeric`] uses [`num_bigint`] and
//! [`bigdecimal`] for exact integers and decimals. [`temporal`] handles time zones and
//! partial duration orders. [`filter`] supplies the value rules for independently
//! checking reviewed departures, including cross-family equality and NaN.
//!
//! # Comparison policy
//!
//! * [`term::term_equal_rdf`] preserves RDF lexical identity. [`multiset::rdf_multiset_equal`]
//!   checks sparq's two serialisation paths with that rule.
//! * The query differential uses [`term::canonical_key`] for both stored and computed
//!   bindings because stores can change lexical forms. Its adapters fold derived integer
//!   datatypes with [`numeric::fold_derived_integer`]. Pure spelling differences and distinctions
//!   between those integer subtypes are outside this cross-store check.
//! * [`answer::Table::compare`] checks headers, multiplicities and [`multiset`] ordering
//!   up to ties. Windows without a total order check headers and cardinality only.
//! * [`iso`] compares graph results and whole tables containing blank nodes under one
//!   consistent relabelling per pair. The harness counts [`IsoError`] separately from agreement.
//! * [`decision`] compares allow/deny sets and fail-closed asymmetry in policy harnesses.
//!
//! # Admission-decision overlap boundary
//!
//! Admission-decision comparisons deliberately do not validate or reconcile a
//! producer's contradictory `allow ∩ deny` outcome. In particular, a reference/baseline tuple
//! present in both sets counts as already allowed for the structural
//! `candidate.allow \ baseline.allow` check, so that overlap can mask a deny-to-allow escalation.
//! Rejecting or normalising contradictory outcomes belongs to the producing policy harness and
//! is a documented non-goal of this engine-independent comparator.
//!

pub mod answer;
pub mod decision;
pub mod filter;
pub mod iso;
pub mod json;
pub mod multiset;
pub mod numeric;
pub mod temporal;
pub mod term;

pub use decision::{
    decision_diff, fail_closed_asymmetry, Baseline, Candidate, DecisionDiff, DecisionOutcome,
};
pub use iso::{
    canonical_graph, canonical_solutions, graph_isomorphic, solutions_have_blank_nodes,
    solutions_isomorphic, term_has_blank_node, IsoError,
};
pub use json::{parse_results_json, QueryResults, Solution};
pub use multiset::{multiset_equal, order_by_equal};
pub use numeric::{canonical_double_string, numeric_equal, parse_numeric, NumericValue};
pub use temporal::{
    dt_compare, duration_compare, parse_datetime, parse_duration, Duration, TemporalOrder,
};
pub use term::{canonical_key, term_equal_rdf, Term};
