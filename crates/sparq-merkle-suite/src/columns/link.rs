//! Revealed signatures over salted column digests. Each pair links all shows.
use super::{frame, limbs, project, Error, Fr, Opening, ProofTimes, INVALID, LIMITS};
use crate::{mldsa, poseidon::field_bytes};
use ml_dsa::{
    signature::{Signer, Verifier},
    KeyInit, MlDsa44,
};
use sha2::{Digest, Sha256};
use sparq_canon::canonicalize_nquads_bounded;

pub const MESSAGE: u64 = u64::from_be_bytes(*b"LINKMSG2");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Ed25519([u8; 32]),
    MlDsa44(Box<[u8; mldsa::KEY_BYTES]>),
}

pub enum SigningKey {
    Ed25519(Box<ed25519_dalek::SigningKey>),
    MlDsa44(Box<mldsa::SigningKey>),
}

impl SigningKey {
    pub fn ed25519(seed: [u8; 32]) -> Self {
        Self::Ed25519(Box::new(ed25519_dalek::SigningKey::from_bytes(&seed)))
    }

    pub fn ml_dsa44(seed: [u8; 32]) -> Self {
        Self::MlDsa44(Box::new(mldsa::signing_key(seed)))
    }

    pub fn public_key(&self) -> Key {
        match self {
            Self::Ed25519(k) => Key::Ed25519(k.verifying_key().to_bytes()),
            Self::MlDsa44(k) => Key::MlDsa44(Box::new(mldsa::public_key(k))),
        }
    }
    fn sign(&self, input: &[u8; 64]) -> Vec<u8> {
        match self {
            Self::Ed25519(k) => {
                use ed25519_dalek::Signer;
                k.sign(input).to_bytes().to_vec()
            }
            Self::MlDsa44(k) => {
                let sig: ml_dsa::Signature<MlDsa44> = k.sign(input);
                sig.encode().to_vec()
            }
        }
    }
}

impl Key {
    pub fn suite(&self) -> &'static str {
        match self {
            Self::Ed25519(_) => "ed25519-columns-link-v3",
            Self::MlDsa44(_) => "mldsa44-columns-link-v3",
        }
    }
    pub fn signature_bytes(&self) -> usize {
        match self {
            Self::Ed25519(_) => 64,
            Self::MlDsa44(_) => mldsa::SIGNATURE_BYTES,
        }
    }
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Ed25519(k) => k,
            Self::MlDsa44(k) => k.as_slice(),
        }
    }
    pub fn valid(&self) -> bool {
        match self {
            // Decoding accepts a few unreduced y coordinates. Their point
            // re-encodes differently, so one key keeps one spelling.
            Self::Ed25519(k) => ed25519_dalek::VerifyingKey::from_bytes(k)
                .is_ok_and(|v| !v.is_weak() && v.to_edwards().compress().as_bytes() == k),
            Self::MlDsa44(k) => {
                ml_dsa::VerifyingKey::<MlDsa44>::new_from_slice(k.as_slice()).is_ok()
            }
        }
    }
    pub fn words(&self) -> [Fr; 2] {
        let mut h = Sha256::new_with_prefix(b"LINKKEY1");
        frame(&mut h, self.suite().as_bytes());
        frame(&mut h, self.bytes());
        limbs(&h.finalize().into())
    }
    fn input(&self, m: Fr) -> [u8; 64] {
        let mut bytes = [0; 64];
        bytes[..32].copy_from_slice(&Sha256::digest(self.suite()));
        bytes[32..].copy_from_slice(&field_bytes(m));
        bytes
    }
    pub fn verify(&self, m: Fr, signature: &[u8]) -> bool {
        if !self.valid() {
            return false;
        }
        let input = self.input(m);
        match self {
            Self::Ed25519(k) => ed25519_dalek::VerifyingKey::from_bytes(k).is_ok_and(|v| {
                ed25519_dalek::Signature::from_slice(signature)
                    .is_ok_and(|s| v.verify_strict(&input, &s).is_ok())
            }),
            Self::MlDsa44(k) => ml_dsa::VerifyingKey::<MlDsa44>::new_from_slice(k.as_slice())
                .is_ok_and(|v| {
                    ml_dsa::Signature::<MlDsa44>::try_from(signature)
                        .is_ok_and(|s| v.verify(&input, &s).is_ok())
                }),
        }
    }
}

#[derive(Clone)]
pub struct Credential {
    pub document: String,
    pub method: String,
    pub key: Key,
    pub salt: [u8; 32],
    pub times: ProofTimes,
    pub signature: Vec<u8>,
}

/// Issue a distinct companion with independent secret random salt.
pub fn issue(
    input: &str,
    method: &str,
    secret: &SigningKey,
    salt: [u8; 32],
    times: ProofTimes,
) -> Result<Credential, Error> {
    let document = canonicalize_nquads_bounded(input, &LIMITS).map_err(|_| INVALID)?;
    let key = secret.public_key();
    let opening = project(&document, times, key.suite(), super::SCHEMA)?;
    let message = opening.digest(method, &key.words(), &salt, MESSAGE)?;
    Ok(Credential {
        document,
        method: method.into(),
        key: key.clone(),
        salt,
        times,
        signature: secret.sign(&key.input(message)),
    })
}

/// Reconstruct every projection and authenticate it before wallet import.
pub fn open(c: &Credential) -> Result<(Opening, Fr), Error> {
    if canonicalize_nquads_bounded(&c.document, &LIMITS).map_err(|_| INVALID)? != c.document {
        return Err(INVALID);
    }
    let opening = project(&c.document, c.times, c.key.suite(), super::SCHEMA)?;
    let message = opening.digest(&c.method, &c.key.words(), &c.salt, MESSAGE)?;
    if !c.key.verify(message, &c.signature) {
        return Err(INVALID);
    }
    Ok((opening, message))
}

#[test]
fn ed25519_keys_have_one_spelling() {
    let key = SigningKey::ed25519([7; 32]).public_key();
    assert!(key.valid());
    // y + p still fits in 255 bits for y below 19. Decoding reduces it.
    let mut rejected = 0;
    for low in 0u8..19 {
        for sign in [0, 0x80] {
            let mut bytes = [0xff; 32];
            bytes[0] = 0xed + low;
            bytes[31] = 0x7f | sign;
            let decoded = ed25519_dalek::VerifyingKey::from_bytes(&bytes);
            rejected += usize::from(decoded.is_ok_and(|v| !v.is_weak()));
            assert!(!Key::Ed25519(bytes).valid());
            assert!(!Key::Ed25519(bytes).verify(Fr::from(1), &[0; 64]));
        }
    }
    // Otherwise the loop would never reach the encoding check.
    assert!(rejected > 0);
}
