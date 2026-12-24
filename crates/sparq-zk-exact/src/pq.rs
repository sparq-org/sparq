//! Post-quantum exact method.
//!
//! The relation is the exact algebra of the Groth16 method with three
//! substitutions: issuers are ML-DSA-44 keys whose signed registry roots the
//! verifier checks natively, each live slot proves membership of its private
//! message under one listed root, and the dataset commitment is a Poseidon2
//! hash with a uniformly random field blinder. The proof is a transparent
//! zero-knowledge argument over the same R1CS (sumcheck with blinding and a
//! hiding WHIR commitment, Johnson-bound parameters). There is no trusted
//! setup: holder and verifier each compile the matrices of the request shape.
use crate::{Digest, Error};
use ark_bn254::Fr;
use ark_ff::{BigInteger, PrimeField};
use sparq_zk::poseidon2::hash;

mod proof;
pub(crate) use proof::circuit_bytes;
pub use proof::{forget_keys, prove, verification_key, verify};

pub const METHOD: &str = "urn:sparq:vcq:method:exact-whir:v1";
/// Statement domain of the post-quantum method.
pub const STATEMENT: u64 = u64::from_be_bytes(*b"PQSTMT01");
/// Domain of the hash commitment to the ordered dataset digest.
pub const COMMIT: u64 = u64::from_be_bytes(*b"PQCOMMT1");
/// Upper bound on an encoded proof for every admitted shape. Verification
/// also checks the shape's own exact length. A presentation adds its envelope
/// and the text encoding of the proof: `Request::explain().encoded_bytes` is
/// the least `max_bytes` that a request can carry.
pub const PROOF_BOUND: usize = 5 << 16;

/// Commit to the ordered selected messages under the method's message domain.
pub fn commit(messages: &[Fr], blinder: Fr, domain: u64) -> Fr {
    let mut data = vec![
        crate::statement::DATASET.into(),
        domain.into(),
        Fr::from(messages.len() as u64),
    ];
    data.extend(messages);
    hash(&[COMMIT.into(), hash(&data), blinder])
}

pub(crate) fn encode_field(v: Fr) -> Digest {
    v.into_bigint()
        .to_bytes_be()
        .try_into()
        .expect("BN254 field width")
}

pub(crate) fn decode_field(bytes: &Digest) -> crate::Result<Fr> {
    let v = Fr::from_be_bytes_mod_order(bytes);
    if encode_field(v) != *bytes {
        return Err(Error::Encoding);
    }
    Ok(v)
}
