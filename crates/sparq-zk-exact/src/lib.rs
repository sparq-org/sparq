//! Experimental bounded exact answers. See the README for the trust model.
#![forbid(unsafe_code)]

mod admission;
mod artifacts;
mod conditions;
pub mod joint;
mod plan;
pub mod pq;
mod prover;
mod pseudonym;
mod r1cs;
mod relation;
pub mod service;
mod statement;
mod status;
mod witness;

pub use admission::{Checks, Issuer, IssuerKey, Plan, Request, StatusPolicy, TrustList};
pub use artifacts::{Approved, HolderCache, Setup, VerifierKey};
pub use conditions::{Condition, ConditionSet};
pub use plan::{
    ClosedSelectPreview, Construct, Intermediate, ReleasedOperation, ResourceReport, Select,
    SelectClassification, Width, WidthEncoding,
};
pub use prover::PROVER;
pub use pseudonym::{ChooseUse, Pseudonym};
pub use status::{
    signed::{SignedSnapshot, SignedStatus, StatusList},
    Snapshot,
};
pub use witness::{Agreement, Evidence, Imported, Inputs};

pub const METHOD: &str = "urn:sparq:vcq:method:exact-g16:v2";
pub const LINKABLE_METHOD: &str = "urn:sparq:vcq:method:exact-g16-linkable:compact:v3";
/// Request and statement profile for bounded release and public SELECT tails.
pub const PROFILE: &str = "algebra-bn254-v16";
pub type Digest = [u8; 32];

// Compact JSON for exact carriers and statement inputs. RFC 8785 orders
// object keys by UTF-16 code units, which differs from serde_json's byte
// order once a key leaves the basic multilingual plane. Writing the keys
// here also makes the output independent of its `preserve_order` feature.
fn compact_json(value: &serde_json::Value) -> String {
    use serde_json::Value;
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            Value::Object(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_unstable_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
                out.push('{');
                for (i, (key, item)) in entries.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::from(key.as_str()).to_string());
                    out.push(':');
                    write(item, out);
                }
                out.push('}');
            }
            leaf => out.push_str(&leaf.to_string()),
        }
    }
    let mut out = String::new();
    write(value, &mut out);
    out
}

#[test]
fn compact_json_orders_keys_by_utf16_code_units() {
    // U+1F600 starts with the surrogate D83D, below U+FB01.
    let value =
        serde_json::json!([{"\u{fb01}": 1, "\u{1f600}": {"b": 2, "a": "\u{1}\""}, "z": []}]);
    assert_eq!(
        compact_json(&value),
        "[{\"z\":[],\"\u{1f600}\":{\"a\":\"\\u0001\\\"\",\"b\":2},\"\u{fb01}\":1}]"
    );
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Error {
    UnsupportedQuery,
    UnsupportedChecks,
    /// The supplied list differs from the plan's canonical list.
    NeededConditions(ConditionSet),
    InvalidRequest,
    Issuer,
    Credential,
    Key,
    Plan,
    Proof,
    Commitment,
    Capacity,
    /// The complete answer exceeds the request. Keep this local to the holder.
    TooManyRows,
    /// A live operand failed a requested check. Keep this local to the holder.
    OutsideConditions(Condition),
    Window,
    Refused,
    Replay,
    Store,
    Encoding,
    /// Another computing party disagrees, sent bad data or went away.
    Peer,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    // Admission can explain a public list mismatch locally. The scheduled
    // service still collapses every failure to a single refusal.
    pub(crate) fn admission_refusal(self) -> Self {
        match self {
            Self::NeededConditions(_) => self,
            _ => Self::Refused,
        }
    }
}
impl From<ark_relations::gr1cs::SynthesisError> for Error {
    fn from(_: ark_relations::gr1cs::SynthesisError) -> Self {
        Self::Proof
    }
}

#[cfg(test)]
mod tests;
