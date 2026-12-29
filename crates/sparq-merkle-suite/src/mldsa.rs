//! Field-native member whose signed message is signed with ML-DSA-44
//! (FIPS 204, pure, empty context) and verified OUTSIDE the query proof.
//!
//! Quads, salts, tree and metadata layout are those of the Baby Jubjub member;
//! the verification key is a Multikey over a field digest of the ML-DSA-44
//! public key. The query circuit releases the signed message and the key
//! encoding as public inputs and the verifier checks this signature natively,
//! so both values recur across presentations of one credential (linkable).
//! Research grade and externally unaudited.
use crate::{poseidon as p, Error, Fr};
use ml_dsa::{signature::Signer, signature::Verifier, KeyInit, MlDsa44, Signature, VerifyingKey};
use oxrdf::{Literal, Term};
use sha2::{Digest, Sha256};
use sparq_zk::poseidon2;

/// Data Integrity cryptosuite name of this member.
pub const MLDSA44_POSEIDON2_MERKLE_2026: &str = "mldsa44-poseidon2-merkle-2026";
/// Private-use multicodec for the ML-DSA-44 key digest.
pub const MULTIKEY_CODEC: u32 = 0x300004;
/// Unsigned varint encoding of [`MULTIKEY_CODEC`].
pub const MULTIKEY_PREFIX: [u8; 4] = [0x84, 0x80, 0xc0, 0x01];
/// Raw ML-DSA-44 public key bytes.
pub const KEY_BYTES: usize = 1312;
/// ML-DSA-44 signature bytes.
pub const SIGNATURE_BYTES: usize = 2420;
/// Key digest domain ("MS26MLDK").
pub const KEY_DOMAIN: u64 = u64::from_be_bytes(*b"MS26MLDK");

/// Issuer signing key.
pub type SigningKey = ml_dsa::SigningKey<MlDsa44>;

/// Field identifier of this cryptosuite.
pub fn suite_id() -> Fr {
    p::hash_bytes(p::SUITE_DOMAIN, MLDSA44_POSEIDON2_MERKLE_2026.as_bytes())
}

/// Deterministic signing key from a 32-byte seed (FIPS 204 key generation).
pub fn signing_key(seed: [u8; 32]) -> SigningKey {
    SigningKey::from_seed(&seed.into())
}

/// Encoded public key of a signing key.
pub fn public_key(key: &SigningKey) -> [u8; KEY_BYTES] {
    use ml_dsa::signature::Keypair;
    key.verifying_key()
        .encode()
        .as_slice()
        .try_into()
        .expect("ML-DSA-44 key width")
}

/// Field digest of the raw public key, carried in the Multikey and trust leaf.
pub fn key_digest(key: &[u8; KEY_BYTES]) -> Fr {
    p::hash_bytes(KEY_DOMAIN, key)
}

/// `f` + hex(varint(codec) || key_digest_be32).
pub fn multikey(key: &[u8; KEY_BYTES]) -> String {
    use std::fmt::Write;
    let mut text = String::from("f");
    for byte in MULTIKEY_PREFIX
        .into_iter()
        .chain(p::field_bytes(key_digest(key)))
    {
        write!(text, "{byte:02x}").expect("string formatting");
    }
    text
}

/// Literal key cell of the issuer key.
pub fn key_cell(key: &[u8; KEY_BYTES]) -> Result<p::TermCell, Error> {
    p::term_cell(
        &Term::Literal(Literal::new_simple_literal(multikey(key))),
        0,
    )
}

/// Trust-set key word, mirrored in-circuit as `h3(MLDSA_SUITE_ID, digest, 0)`.
pub fn key_word(key: &[u8; KEY_BYTES]) -> Fr {
    poseidon2::hash(&[suite_id(), key_digest(key), Fr::from(0u64)])
}

/// The signed bytes: suite identifier followed by the signed message.
pub fn signing_input(message: Fr) -> [u8; 64] {
    let mut bytes = [0; 64];
    bytes[..32].copy_from_slice(&p::field_bytes(suite_id()));
    bytes[32..].copy_from_slice(&p::field_bytes(message));
    bytes
}

/// A complete field-native credential with an ML-DSA-44 signature.
#[derive(Debug, Clone)]
pub struct Credential {
    pub document: String,
    pub proof_config: String,
    pub salt: Fr,
    pub count: u32,
    pub root: Fr,
    pub signature: Vec<u8>,
}

/// Signed message of this member.
pub fn signed_message(
    salt: Fr,
    count: u32,
    root: Fr,
    configuration: &[u8; 32],
    metadata: Fr,
) -> Fr {
    p::message_for_suite(suite_id(), salt, count, root, configuration, metadata)
}

/// Proof metadata under the key-digest Multikey.
pub fn metadata(
    configuration: &str,
    key: &[u8; KEY_BYTES],
) -> Result<crate::metadata::Metadata, Error> {
    crate::metadata::from_configuration_with_key(
        configuration,
        MLDSA44_POSEIDON2_MERKLE_2026,
        key_cell(key)?,
    )
}

/// Issue after RDFC-1.0 canonicalization (deterministic ML-DSA signing).
pub fn issue(
    document: &str,
    proof_config: &str,
    key: &SigningKey,
    salt: Fr,
) -> Result<Credential, Error> {
    let tree = p::prepare(document, proof_config, MLDSA44_POSEIDON2_MERKLE_2026, salt)?;
    let digest: [u8; 32] = Sha256::digest(tree.proof_config.as_bytes()).into();
    let metadata = metadata(&tree.proof_config, &public_key(key))?;
    let message = signed_message(salt, tree.count, tree.root, &digest, metadata.digest);
    let signature: Signature<MlDsa44> = key.sign(&signing_input(message));
    Ok(Credential {
        document: tree.document,
        proof_config: tree.proof_config,
        salt,
        count: tree.count,
        root: tree.root,
        signature: signature.encode().to_vec(),
    })
}

/// The signed message of a held credential, after rechecking its tree.
pub fn message(credential: &Credential, key: &[u8; KEY_BYTES]) -> Result<Fr, Error> {
    let digest = p::check_tree(
        &credential.document,
        &credential.proof_config,
        MLDSA44_POSEIDON2_MERKLE_2026,
        credential.salt,
        credential.count,
        credential.root,
    )?;
    Ok(signed_message(
        credential.salt,
        credential.count,
        credential.root,
        &digest,
        metadata(&credential.proof_config, key)?.digest,
    ))
}

/// Native ML-DSA-44 verification of a released message: the verifier's check.
pub fn verify_message(key: &[u8; KEY_BYTES], message: Fr, signature: &[u8]) -> bool {
    let Ok(signature) = Signature::<MlDsa44>::try_from(signature) else {
        return false;
    };
    VerifyingKey::<MlDsa44>::new_from_slice(key)
        .is_ok_and(|key| key.verify(&signing_input(message), &signature).is_ok())
}

/// Verify the whole credential and its signature.
pub fn verify(credential: &Credential, key: &[u8; KEY_BYTES]) -> bool {
    message(credential, key).is_ok_and(|m| verify_message(key, m, &credential.signature))
}

#[cfg(test)]
mod tests {
    use super::*;
    const DOC: &str = "<urn:a> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";

    fn config() -> String {
        let method = oxrdf::NamedNode::new_unchecked("urn:method");
        crate::configuration(MLDSA44_POSEIDON2_MERKLE_2026, &method, None)
    }

    #[test]
    fn issues_and_verifies_natively() {
        let key = SigningKey::from_seed(&[3u8; 32].into());
        let pk = public_key(&key);
        let c = issue(DOC, &config(), &key, Fr::from(5u64)).unwrap();
        assert_eq!(c.signature.len(), SIGNATURE_BYTES);
        assert!(verify(&c, &pk));
        let m = message(&c, &pk).unwrap();
        assert!(!verify_message(&pk, m + Fr::from(1u64), &c.signature));
        let other = public_key(&SigningKey::from_seed(&[4u8; 32].into()));
        assert!(!verify(&c, &other));
        assert_eq!(multikey(&pk).len(), 73);
        assert_ne!(suite_id(), crate::hbs::suite_id());
    }
}
