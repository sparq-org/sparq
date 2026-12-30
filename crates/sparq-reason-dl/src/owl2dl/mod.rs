//! The OWL 2 structural model, RDF mapping and checks for DL, EL, QL and RL.
//!
//! [`extract()`] maps an RDF graph to a [`model::Ontology`] or identifies the
//! triple it could not read. [`check_dl`] reports violations of OWL 2 DL typing,
//! property hierarchy, anonymous individual and datatype rules with the source
//! triples. It records any checks that remain open, including unloaded imports.
//!
//! Pass the same ontology and DL report to [`check_profiles`] for the EL, QL
//! and RL grammars and the EL property chain rule. Each [`ProfileCheck::verdict`]
//! requires a complete DL check for membership. Any definite violation rules
//! out the profile even if another check remains open. For each chain missing
//! required ranges, EL reports the first such range in axiom order. Only simple
//! SubObjectPropertyOf axioms propagate ranges (§2.2.6). The check ignores
//! `owl:equivalentProperty` and records an open check if it exhausts
//! [`EL_CHAIN_RANGE_BUDGET`].
//!
//! ```rust
//! use sparq_core::Graph;
//! use sparq_reason_dl::owl2dl;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let ttl = r#"
//!   @prefix : <http://ex/> . @prefix owl: <http://www.w3.org/2002/07/owl#> .
//!   :p a owl:ObjectProperty, owl:ReflexiveProperty .
//! "#;
//! let (dict, triples) = Graph::parse_to_triples(ttl, "turtle")?;
//! let onto = owl2dl::extract(&dict, &triples)?;
//! let dl = owl2dl::check_dl(&dict, &onto);
//! let profiles = owl2dl::check_profiles(&dict, &onto, &dl);
//! assert_eq!(profiles.el.verdict(), Some(true));
//! assert_eq!(profiles.ql.verdict(), Some(true));
//! assert_eq!(profiles.rl.verdict(), Some(false));
//! assert!(profiles.rl.violations[0].message.contains("ReflexiveObjectProperty"));
//! # Ok(()) }
//! ```

pub(crate) mod clausify;
pub mod data_ranges;
pub mod datatypes;
mod direct;
pub mod dl_profile;
pub mod entail;
pub mod extract;
pub(crate) mod hypertableau;
pub mod incremental;
mod justify;
pub mod model;
pub mod profiles;
pub mod reasoner;
pub(crate) mod vocab;

pub use datatypes::DatatypeMap;
pub use dl_profile::{check_dl, DlProfileReport, Unchecked, Violation, ViolationKind};
pub use entail::{entails, Entailment, EntailmentUnknown};
pub use extract::{extract, extract_with_datatype_map, ExtractError, ExtractErrorKind};
pub use incremental::{IncrementalChecker, Reuse};
pub use justify::{justify, Justification, Justifications};
pub use model::Ontology;
pub use profiles::{
    check_profiles, ProfileCheck, ProfileReport, ProfileViolation, ProfileViolationKind,
    EL_CHAIN_RANGE_BUDGET,
};
pub use reasoner::{
    check, check_with_datatype_map, Budget, Classification, Consistency, DlReport, Reasoner,
    UnknownReason, MAX_CARDINALITY,
};
