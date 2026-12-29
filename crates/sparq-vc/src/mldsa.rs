//! Pure ML-DSA-44 verification shared with the authenticated RDF guest.
//! The FPWD signs the two SHA-256 digests directly with an empty FIPS 204 context.

use ml_dsa::{KeyInit, MlDsa44, Signature, Verifier, VerifyingKey};

/// Cryptosuite identifier in a Data Integrity proof.
pub const SUITE: &str = "mldsa44-rdfc-2024";
/// Raw public key size, excluding the Multikey prefix.
pub const KEY_BYTES: usize = 1312;
/// Size of the decoded proof value.
pub const SIGNATURE_BYTES: usize = 2420;

/// Verify a raw signature on the concatenated proof and document hashes.
/// Callers must authorize the key and derive both hashes from the supplied RDF.
pub fn verify(key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    if key.len() != KEY_BYTES || message.len() != 64 || signature.len() != SIGNATURE_BYTES {
        return false;
    }
    let Ok(signature) = Signature::<MlDsa44>::try_from(signature) else {
        return false;
    };
    VerifyingKey::<MlDsa44>::new_from_slice(key)
        .is_ok_and(|key| key.verify(message, &signature).is_ok())
}
