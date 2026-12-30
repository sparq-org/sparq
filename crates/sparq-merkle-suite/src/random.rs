//! Optional entropy acquisition; the deterministic suite core performs no I/O.
use crate::{poseidon, Error};
use ark_ff::PrimeField;
use sparq_zk::sig;

/// Issue using a fresh uniform field salt from the platform entropy source.
/// Native builds use OS entropy; WebAssembly uses the selected JS backend.
pub fn issue(
    document: &str,
    proof_config: &str,
    key: &sig::SecretKey,
) -> Result<poseidon::Credential, Error> {
    poseidon::issue(document, proof_config, key, salt()?)
}

/// `issue` for the indexed member, with the same salt contract.
pub fn issue_indexed(
    document: &str,
    proof_config: &str,
    key: &sig::SecretKey,
) -> Result<poseidon::Credential, Error> {
    crate::indexed::issue(document, proof_config, key, salt()?)
}

/// A fresh canonical field element, by rejection sampling. Every member's salt
/// is a uniform element, never a reduced byte string.
fn salt() -> Result<crate::Fr, Error> {
    loop {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| Error("entropy source unavailable"))?;
        let salt = crate::Fr::from_be_bytes_mod_order(&bytes);
        if poseidon::field_bytes(salt) == bytes {
            return Ok(salt);
        }
    }
}
