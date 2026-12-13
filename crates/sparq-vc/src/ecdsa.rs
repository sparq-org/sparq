//! ECDSA over the W3C Data Integrity hashData. The V5 model compiles this
//! module directly so the guest needs neither signing entropy nor DID resolution.
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};

/// Error classes retained by the credential bridge.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    MalformedPublicKey,
    MalformedSignature,
    VerificationFailed,
}

/// Parse a P-256 SEC1 point before admitting it into a trust table.
pub fn p256_key(bytes: &[u8]) -> Result<VerifyingKey, Error> {
    VerifyingKey::from_sec1_bytes(bytes).map_err(|_| Error::MalformedPublicKey)
}

/// Check the raw P-256 r || s signature. ECDSA hashes the concatenation
/// SHA-256(canonical configuration) || SHA-256(canonical document) once more.
pub fn verify_p256(key: &VerifyingKey, hash_data: &[u8], signature: &[u8]) -> Result<(), Error> {
    let sig = Signature::from_slice(signature).map_err(|_| Error::MalformedSignature)?;
    if hash_data.len() != 64 {
        return Err(Error::VerificationFailed);
    }
    key.verify(hash_data, &sig).map_err(|_| Error::VerificationFailed)
}
