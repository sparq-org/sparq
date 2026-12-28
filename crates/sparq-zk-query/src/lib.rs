//! Bounded query plans for the research query method. Not externally audited.

pub mod answer;
mod canonical_result;
pub mod capacity;
pub mod closed_arith;
pub mod codegen;
mod construct;
pub mod credential;
mod credential_content;
pub mod credential_graphs;
pub mod credential_pq;
mod disclosure;
#[cfg(not(target_arch = "wasm32"))]
pub mod driver;
#[cfg(not(target_arch = "wasm32"))]
pub mod ecdsa;
pub mod envelope_policy;
mod float_output;
pub mod interp;
pub mod interp_closed_group;
mod interp_closed_group_plan;
mod interp_closed_join;
pub mod interp_closed_order;
pub mod issuer_policy;
mod lexical;
pub mod lower;
mod numeric;
mod openings;
mod pattern;
pub mod plan;
pub mod plan_closed;
mod plan_reads;
pub mod presentation;
mod reads_closed;
pub mod request;
pub mod revealed;
pub mod statement;
mod temporal;
mod unicode;
mod value;
pub mod witness;
pub mod witness_closed;

/// Lane B's proof lifecycle primitive; lane E supplies the protocol adapter.
pub mod method {
    #[cfg(not(target_arch = "wasm32"))]
    pub use crate::driver::Compiler;
    pub use crate::presentation::{Prepared, Presentation};
}

/// Stable admission and evaluation refusals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Invalid SPARQL syntax.
    Parse(String),
    /// A named construct outside this method.
    Excluded(String),
    /// A named construct outside the implemented stage.
    Unsupported(String),
    /// A request or evaluation exceeds a compiled bound.
    Capacity(String),
    /// Private evaluation exceeded a bound during holder proof preparation.
    EvaluationCapacity,
    /// The holder's row bucket policy refuses the requested plan.
    RowBucketsNotAllowed,
    /// Two active credential slots have the same issuer IRI and canonical quads.
    DuplicateCredential,
    /// The supplied object does not follow the plan contract.
    Invalid(String),
    /// Native tooling or local artifact storage failed.
    Infrastructure(String),
    /// The shared request/challenge contract rejected the operation.
    Protocol(sparq_query_protocol::ProtocolError),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(why) => write!(f, "SPARQL parse refused: {why}"),
            Self::Excluded(name) => write!(f, "{name} is excluded by the query method"),
            Self::Unsupported(name) => write!(f, "{name} is not yet supported by the query method"),
            Self::Capacity(name) => write!(f, "capacity refusal: {name}"),
            Self::EvaluationCapacity => f.write_str("capacity refusal"),
            Self::RowBucketsNotAllowed => write!(f, "row buckets not allowed by holder policy"),
            Self::DuplicateCredential => {
                f.write_str("CREDENTIAL_NOT_ADMITTED_ERROR: duplicate credential content")
            }
            Self::Invalid(why) => write!(f, "invalid query-method input: {why}"),
            Self::Infrastructure(why) => write!(f, "query-method infrastructure: {why}"),
            Self::Protocol(why) => write!(f, "{why}"),
        }
    }
}
impl std::error::Error for Error {}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
