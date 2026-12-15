//! Experimental bounded exact answers. See the README for the trust model.
#![forbid(unsafe_code)]

mod admission;
mod artifacts;
mod r1cs;
mod relation;
pub mod service;
mod statement;
mod witness;

pub use admission::{Issuer, Plan, Request};
pub use artifacts::{Approved, HolderCache, Setup, VerifierKey};
pub use witness::{Evidence, Imported};

pub const METHOD: &str = "urn:sparq:vcq:method:exact-g16:v1";
pub const PROFILE: &str = "age-64-bn254-fresh-v1";
pub type Digest = [u8; 32];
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
