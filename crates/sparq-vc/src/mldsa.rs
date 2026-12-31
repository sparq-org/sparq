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

#[cfg(test)]
mod tests {
    use super::*;
    use ml_dsa::{Keypair, Signer, SigningKey};

    // Each signature is valid for its message, but only the pair of hashes is signed data.
    #[test]
    fn only_a_message_of_two_hashes_verifies() {
        let signing = SigningKey::<MlDsa44>::from_seed(&[7; 32].into());
        let key = signing.verifying_key().encode();
        for length in [0, 32, 63, 64, 65, 128] {
            let message = vec![9; length];
            let signature = signing.sign(&message).encode();
            assert_eq!(verify(&key, &message, &signature), length == 64, "{length}");
        }
    }
}
