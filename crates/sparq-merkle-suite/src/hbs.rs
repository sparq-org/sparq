//! Field-native member signed with the stateful hash-based signature of
//! `sparq_zk::hbs` (LMS-shaped, Winternitz width 2, height 20, Poseidon2).
//!
//! Quads, salts, tree and metadata layout are those of the Baby Jubjub member
//! ([`crate::poseidon`]); only the suite identifier, the verification-key
//! Multikey and the signature differ. The issuer key is stateful: see
//! `sparq_zk::hbs` for the one-time key discipline. Research grade and
//! externally unaudited.
use crate::{poseidon as p, Error, Fr};
use oxrdf::{Literal, Term};
use sha2::{Digest, Sha256};
use sparq_zk::{hbs, poseidon2};

/// Data Integrity cryptosuite name of this member.
pub const LMS_POSEIDON2_MERKLE_2026: &str = "lms-poseidon2-merkle-2026";
/// Private-use multicodec for the hash-based issuer key (identifier, root).
pub const MULTIKEY_CODEC: u32 = 0x300002;
/// Unsigned varint encoding of [`MULTIKEY_CODEC`].
pub const MULTIKEY_PREFIX: [u8; 4] = [0x82, 0x80, 0xc0, 0x01];
/// Length of a holder hash-key literal: it fits the default Solid opening
/// profile's 65-byte object bound, unlike a 73-byte multicodec form.
pub const HOLDER_MULTIKEY_LENGTH: usize = 65;

/// Field identifier of this cryptosuite.
pub fn suite_id() -> Fr {
    p::hash_bytes(p::SUITE_DOMAIN, LMS_POSEIDON2_MERKLE_2026.as_bytes())
}

fn hex(bytes: impl IntoIterator<Item = u8>) -> String {
    use std::fmt::Write;
    let mut text = String::from("f");
    for byte in bytes {
        write!(text, "{byte:02x}").expect("string formatting");
    }
    text
}

/// `f` + hex(varint(codec) || identifier_be32 || root_be32); same length as
/// the Baby Jubjub Multikey. Only the suite parameter set is admitted.
pub fn multikey(key: &hbs::PublicKey) -> Result<String, Error> {
    if key.params != hbs::Params::SUITE {
        return Err(Error("hash-based key parameters"));
    }
    Ok(hex(MULTIKEY_PREFIX
        .into_iter()
        .chain(p::field_bytes(Fr::from(key.id)))
        .chain(p::field_bytes(key.root))))
}

/// Literal key cell of the issuer key.
pub fn key_cell(key: &hbs::PublicKey) -> Result<p::TermCell, Error> {
    p::term_cell(
        &Term::Literal(Literal::new_simple_literal(multikey(key)?)),
        0,
    )
}

/// Trust-set key word, mirrored in-circuit as `h3(HBS_SUITE_ID, id, root)`.
pub fn key_word(key: &hbs::PublicKey) -> Fr {
    poseidon2::hash(&[suite_id(), Fr::from(key.id), key.root])
}

/// `f` + hex(key_be32) for a hash-preimage holder key. The literal carries no
/// multicodec header; its length alone separates it from every issuer and
/// Baby Jubjub key literal of this suite family, and the key itself is
/// domain-separated by [`hbs::HOLDER_HASH_DOMAIN`].
pub fn holder_multikey(key: Fr) -> String {
    hex(p::field_bytes(key))
}

/// A complete field-native credential under the hash-based issuer signature.
#[derive(Debug, Clone)]
pub struct Credential {
    /// Canonical N-Quads in strictly increasing quad-hash order.
    pub document: String,
    /// Canonical Data Integrity configuration.
    pub proof_config: String,
    /// Private, canonical field salt.
    pub salt: Fr,
    /// The signed quad count.
    pub count: u32,
    /// Salted Merkle root, private inside the query method.
    pub root: Fr,
    /// One-time signature and authentication path.
    pub signature: hbs::Signature,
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

/// Proof metadata under the hash-based verification key.
pub fn metadata(
    configuration: &str,
    key: &hbs::PublicKey,
) -> Result<crate::metadata::Metadata, Error> {
    crate::metadata::from_configuration_with_key(
        configuration,
        LMS_POSEIDON2_MERKLE_2026,
        key_cell(key)?,
    )
}

/// Issue after RDFC-1.0 canonicalization. The signer's durable counter
/// reservation must succeed before the credential signature is computed.
pub fn issue(
    document: &str,
    proof_config: &str,
    key: &mut hbs::SecretKey,
    salt: Fr,
) -> Result<Credential, Error> {
    let tree = p::prepare(document, proof_config, LMS_POSEIDON2_MERKLE_2026, salt)?;
    let digest: [u8; 32] = Sha256::digest(tree.proof_config.as_bytes()).into();
    let public = key.public_key();
    let metadata = metadata(&tree.proof_config, &public)?;
    let signature = key
        .sign(&signed_message(
            salt,
            tree.count,
            tree.root,
            &digest,
            metadata.digest,
        ))
        .map_err(|_| Error("hash-based signing key refused"))?;
    Ok(Credential {
        document: tree.document,
        proof_config: tree.proof_config,
        salt,
        count: tree.count,
        root: tree.root,
        signature,
    })
}

/// The signed message of a held credential, after rechecking its tree.
pub fn message(credential: &Credential, key: &hbs::PublicKey) -> Result<Fr, Error> {
    let digest = p::check_tree(
        &credential.document,
        &credential.proof_config,
        LMS_POSEIDON2_MERKLE_2026,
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

/// Verify the whole credential and its hash-based signature.
pub fn verify(credential: &Credential, key: &hbs::PublicKey) -> bool {
    message(credential, key).is_ok_and(|m| key.verify(&m, &credential.signature))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(populated: u32) -> hbs::SecretKey {
        hbs::SecretKey::generate(
            hbs::Params::SUITE,
            Fr::from(9u64),
            0xabcd,
            populated,
            |_, _, _| Ok(()),
        )
        .unwrap()
    }
    const DOC: &str = "<urn:a> <urn:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";

    fn config() -> String {
        let method = oxrdf::NamedNode::new_unchecked("urn:method");
        crate::configuration(LMS_POSEIDON2_MERKLE_2026, &method, None)
    }

    #[test]
    fn issues_verifies_and_refuses_changes() {
        let mut sk = key(1);
        let pk = sk.public_key();
        let c = issue(DOC, &config(), &mut sk, Fr::from(5u64)).unwrap();
        assert!(verify(&c, &pk));
        let mut other = c.clone();
        other.salt += Fr::from(1u64);
        assert!(!verify(&other, &pk));
        let second = issue(DOC, &config(), &mut sk, Fr::from(6u64)).unwrap();
        assert_eq!(second.signature.q, 1);
        assert!(
            issue(DOC, &config(), &mut sk, Fr::from(7u64)).is_err(),
            "exhausted"
        );
        // The Baby Jubjub member's configuration names another suite.
        let schnorr = config().replace("lms-poseidon2", "schnorr-poseidon2");
        assert!(issue(DOC, &schnorr, &mut key(1), Fr::from(5u64)).is_err());
    }

    #[test]
    fn multikeys_have_distinct_codecs_and_the_schnorr_length() {
        let pk = key(0).public_key();
        let text = multikey(&pk).unwrap();
        assert_eq!(text.len(), crate::metadata::MULTIKEY_LENGTH);
        assert!(text.starts_with("f8280c001"));
        assert!(holder_multikey(Fr::from(1u64)).starts_with("f0000"));
        assert_eq!(
            holder_multikey(Fr::from(1u64)).len(),
            HOLDER_MULTIKEY_LENGTH
        );
        assert_ne!(suite_id(), p::suite_id());
        let other = hbs::PublicKey {
            params: hbs::Params { w: 4, height: 20 },
            ..pk
        };
        assert!(multikey(&other).is_err());
    }
}
