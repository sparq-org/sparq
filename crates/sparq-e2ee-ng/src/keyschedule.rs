//! The **domain-separated key schedule** (§8.3). Every derived key is bound to a
//! distinct domain-separation label plus the exact context that scopes it, so a
//! key derived for one purpose can never be confused with, or substituted for, a
//! key for another. The KDF is HKDF-SHA-256 (RFC 5869): a fixed `extract` over
//! the label as salt, then an `expand` over the length-delimited context.
//!
//! The context fields are concatenated with an unambiguous 2-byte big-endian
//! length prefix per field, so `("ab","c")` and `("a","bc")` never collide.
//!
//! **Key commitment.** The two AEAD keys, [`block_key`] and [`wrap_key`], each
//! have a commitment: 32 bytes from the same input key and context under a label
//! of their own, stored next to the ciphertext and compared before it is
//! decrypted. This is the generic composition of Albertini et al., "How to Abuse
//! and Fix Authenticated Encryption Without Key Commitment" (USENIX Security
//! 2022), with HKDF for both functions as in the committing suites of the AWS
//! Encryption SDK. A second input key with the same commitment would be a SHA-256
//! collision.

use crate::error::{Error, Result};
use crate::ids::{BlockId, BranchId, Epoch, ObjectId, ReadSecretDigest, RepoId, Secret32};
use hmac::digest::CtOutput;
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

// --- domain-separation labels (used as the HKDF salt) -----------------------
const LABEL_OBJECT_KEY: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 object-key v0";
const LABEL_BLOCK_KEY: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 block-key v0";
const LABEL_WRAP_KEY: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 recipient-wrap v0";
const LABEL_BLOCK_KEY_COMMITMENT: &[u8] =
    b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 block-key-commitment v0";
const LABEL_WRAP_KEY_COMMITMENT: &[u8] =
    b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 recipient-wrap-commitment v0";
const LABEL_READ_SECRET_DIGEST: &[u8] =
    b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 read-secret-digest v0";

/// HKDF-Extract (RFC 5869 §2.2): `PRK = HMAC(salt, ikm)`.
fn extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(salt).expect("hmac any key len");
    mac.update(ikm);
    mac.finalize().into_bytes().into()
}

/// HKDF-Expand (RFC 5869 §2.3), specialized to a single 32-byte output block
/// (`L = 32 <= 255*HashLen`), which is all the profile derives.
fn expand32(prk: &[u8; 32], info: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(prk).expect("hmac 32-byte key");
    mac.update(info);
    mac.update(&[0x01]); // T(1) counter
    mac.finalize().into_bytes().into()
}

/// Encode `parts` as a length-delimited, unambiguous byte string used as the
/// HKDF `info`. Each part is `len(u16-be) || part`.
fn info(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in parts {
        let len = u16::try_from(p.len()).expect("context field < 64 KiB");
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(p);
    }
    out
}

/// Derive a 32-byte key from an input keying material and a labelled context.
fn derive(label: &[u8], ikm: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let prk = extract(label, ikm);
    expand32(&prk, &info(parts))
}

/// Per-object key `= HKDF(K_read; repo || branch || epoch || object_id)` (§8.3).
/// Binds the read secret to the exact (repo, branch, epoch, object) scope.
pub fn object_key(
    k_read: &Secret32,
    repo: &RepoId,
    branch: &BranchId,
    epoch: Epoch,
    object: &ObjectId,
) -> [u8; 32] {
    derive(
        LABEL_OBJECT_KEY,
        k_read.expose(),
        &[
            repo.as_bytes(),
            branch.as_bytes(),
            &epoch.0.to_be_bytes(),
            object.as_bytes(),
        ],
    )
}

/// Digest `= HKDF(K_read; repo || branch || epoch)` that an admin-signed record
/// carries to say which read secret belongs to a branch in an epoch (§8.2, §8.3).
///
/// It has its own label, so it is unrelated to every key derived from the same
/// secret. It does let anyone who holds it test a guess, so `k_read` must be
/// uniformly random ([`Secret32::random`]), as everywhere in the profile.
pub fn read_secret_digest(
    k_read: &Secret32,
    repo: &RepoId,
    branch: &BranchId,
    epoch: Epoch,
) -> ReadSecretDigest {
    ReadSecretDigest(derive(
        LABEL_READ_SECRET_DIGEST,
        k_read.expose(),
        &[repo.as_bytes(), branch.as_bytes(), &epoch.0.to_be_bytes()],
    ))
}

/// Domain-separated per-block key `= HKDF(object_key; block_id || chunk_index)`
/// (§8.3). Each block within an object gets its own AEAD key.
pub fn block_key(object_key: &[u8; 32], block: &BlockId, chunk_index: u64) -> [u8; 32] {
    derive(
        LABEL_BLOCK_KEY,
        object_key,
        &[block.as_bytes(), &chunk_index.to_be_bytes()],
    )
}

/// Commitment to the key that seals a block
/// `= HKDF(object_key; block_id || chunk_index)`: the input and context of
/// [`block_key`] under another label. As `object_key` is itself derived from the
/// read secret and its scope, it fixes those too.
///
/// It depends on the object and block ids and the index, so it does not show which
/// blocks have a read secret in common. Two envelopes with the same commitment were
/// sealed under the same ids, index and read secret, which honest writers do only
/// if they seal a block again without new ids.
pub fn block_key_commitment(
    object_key: &[u8; 32],
    block: &BlockId,
    chunk_index: u64,
) -> [u8; 32] {
    derive(
        LABEL_BLOCK_KEY_COMMITMENT,
        object_key,
        &[block.as_bytes(), &chunk_index.to_be_bytes()],
    )
}

/// Recipient-wrap key `= HKDF(ecdh_shared; recipient_pub || ephemeral_pub)`
/// (used by [`crate::wrap`]). Binding both public keys thwarts key-reuse /
/// unknown-key-share confusion.
pub fn wrap_key(shared: &[u8; 32], recipient_pub: &[u8; 32], ephemeral_pub: &[u8; 32]) -> [u8; 32] {
    derive(LABEL_WRAP_KEY, shared, &[recipient_pub, ephemeral_pub])
}

/// Commitment to a recipient-wrap key
/// `= HKDF(ecdh_shared; recipient_pub || ephemeral_pub)`: the input and context of
/// [`wrap_key`] under another label. The shared secret is fresh for every wrap.
pub fn wrap_key_commitment(
    shared: &[u8; 32],
    recipient_pub: &[u8; 32],
    ephemeral_pub: &[u8; 32],
) -> [u8; 32] {
    derive(LABEL_WRAP_KEY_COMMITMENT, shared, &[recipient_pub, ephemeral_pub])
}

/// Compare a received key commitment with the one derived from the reader's key,
/// in constant time. A mismatch is [`Error::Decrypt`], like any other wrong key.
pub(crate) fn check_key_commitment(received: &[u8; 32], derived: &[u8; 32]) -> Result<()> {
    let tag = |b: &[u8; 32]| CtOutput::<HmacSha256>::new((*b).into());
    if tag(received) == tag(derived) {
        Ok(())
    } else {
        Err(Error::Decrypt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_commitment_is_compared_in_full() {
        let derived = wrap_key_commitment(&[1; 32], &[2; 32], &[3; 32]);
        check_key_commitment(&derived, &derived).unwrap();
        for i in 0..32 {
            let mut received = derived;
            received[i] ^= 1;
            assert_eq!(check_key_commitment(&received, &derived), Err(Error::Decrypt));
        }
    }
}
