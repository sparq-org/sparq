//! Experimental bounded exact answers. See the README for the trust model.
#![forbid(unsafe_code)]

mod admission;
mod artifacts;
mod plan;
pub mod pq;
mod prover;
mod r1cs;
mod relation;
pub mod service;
mod statement;
mod status;
mod witness;

pub use admission::{Checks, Issuer, IssuerKey, Plan, Request, StatusPolicy, TrustList};
pub use artifacts::{Approved, HolderCache, Setup, VerifierKey};
pub use plan::{
    ClosedSelectPreview, Construct, Intermediate, ResourceReport, Select, SelectClassification,
    Width, WidthEncoding,
};
pub use prover::PROVER;
pub use status::Snapshot;
pub use witness::{Agreement, Evidence, Imported, Inputs};

pub const METHOD: &str = "urn:sparq:vcq:method:exact-g16:v1";
pub const LINKABLE_METHOD: &str = "urn:sparq:vcq:method:exact-g16-linkable:compact:v2";
/// Request and statement profile for setup with ordered constraint factors.
pub const PROFILE: &str = "algebra-bn254-v12";
pub type Digest = [u8; 32];

// Compact JSON for exact carriers and statement inputs. Feature unification
// can enable serde_json's insertion-ordered maps. Keep the default key order
// at every depth, including objects in arrays, without reordering the arrays.
fn compact_json(value: &mut serde_json::Value) -> String {
    value.sort_all_objects();
    value.to_string()
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Error {
    UnsupportedQuery,
    UnsupportedChecks,
    InvalidRequest,
    Issuer,
    Credential,
    Key,
    Plan,
    Proof,
    Commitment,
    Capacity,
    Window,
    Refused,
    Replay,
    Store,
    Encoding,
}
pub type Result<T> = std::result::Result<T, Error>;
impl From<ark_relations::gr1cs::SynthesisError> for Error {
    fn from(_: ark_relations::gr1cs::SynthesisError) -> Self {
        Self::Proof
    }
}

#[cfg(test)]
mod tests;
