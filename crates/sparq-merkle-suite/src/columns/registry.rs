//! Post-quantum hidden-issuer member: ML-DSA-44 signed registry roots.
//!
//! The issuer computes the same salted column message as the other members,
//! under its own message domain, signs it with ML-DSA-44 for the holder, and
//! appends it as a leaf of an append-only Poseidon2 Merkle registry. Each
//! epoch the issuer signs the registry root with the same ML-DSA-44 key. A
//! verifier checks that root signature natively; the query proof shows, in
//! zero knowledge, that the presented message is a leaf under the listed root.
//! The message and leaf position stay private, so presentations of one
//! credential do not link beyond the registry's anonymity set.
//! Research grade and externally unaudited.
use super::{frame, limbs, project, Error, Fr, Opening, ProofTimes, INVALID, LIMITS};
use crate::{mldsa, poseidon::field_bytes};
use ml_dsa::{
    signature::{Signer, Verifier},
    KeyInit, MlDsa44,
};
use sha2::{Digest, Sha256};
use sparq_canon::canonicalize_nquads_bounded;
use sparq_zk::poseidon2::hash;
use std::sync::LazyLock;

pub const SUITE: &str = "mldsa44-registry-columns-v1";
/// Signed column message domain of this member.
pub const MESSAGE: u64 = u64::from_be_bytes(*b"REGMSG01");
/// Registry interior node domain.
pub const NODE: u64 = u64::from_be_bytes(*b"REGNODE1");
/// Field digest of the issuer key words, carried in the authorization tuple.
pub const KEYWORD: u64 = u64::from_be_bytes(*b"REGKEYW1");
/// Leaves per registry: 2^DEPTH.
pub const DEPTH: usize = 20;
/// Holder commitment domain.
pub const HOLDER: u64 = u64::from_be_bytes(*b"REGHOLD1");

/// A post-quantum holder secret. It is generated on its own and must never
/// be derived from, or reused as, a discrete-log key: a classic holder key
/// published as a curve point would give a quantum adversary this secret.
#[derive(Clone)]
pub struct HolderSecret(Fr);

impl HolderSecret {
    /// Derive the secret from 32 bytes of fresh randomness.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        use ark_ff::PrimeField;
        let mut h = Sha256::new_with_prefix(b"REGHSEC1");
        h.update(seed);
        let wide: [u8; 32] = h.finalize().into();
        let mut h = Sha256::new_with_prefix(b"REGHSEC2");
        h.update(seed);
        let mut bytes = wide.to_vec();
        bytes.extend_from_slice(&h.finalize());
        Self(Fr::from_le_bytes_mod_order(&bytes))
    }
    /// The secret as a field element, for the proof witness only.
    pub fn value(&self) -> Fr {
        self.0
    }
}

impl Drop for HolderSecret {
    fn drop(&mut self) {
        self.0 = Fr::from(0);
    }
}

/// Holder value placed in the credential's confidence method: the Multikey
/// coordinates are (P2(HOLDER, secret), 0). It is a hash commitment, not a
/// curve point; this member proves knowledge of its opening inside the proof.
pub fn holder_key(key: &HolderSecret) -> sparq_zk::sig::PublicKey {
    let mut value = sparq_zk::sig::PublicKey(Default::default());
    value.0.x = hash(&[HOLDER.into(), key.0]);
    value.0.y = Fr::from(0);
    value
}

/// Private-use multicodec of a Poseidon2 holder commitment Multikey.
pub const HOLDER_CODEC: u32 = 0x300005;
/// Unsigned varint encoding of [`HOLDER_CODEC`].
pub const HOLDER_PREFIX: [u8; 4] = [0x85, 0x80, 0xc0, 0x01];

/// `publicKeyMultibase` (base16, "f") of a holder commitment.
pub fn holder_multikey(key: &HolderSecret) -> String {
    let mut text = String::from("f");
    for byte in HOLDER_PREFIX
        .iter()
        .chain(&field_bytes(holder_key(key).0.x))
    {
        use std::fmt::Write;
        write!(text, "{byte:02x}").expect("string formatting");
    }
    text
}

/// Parse a canonical holder commitment Multikey into its (h, 0) value.
pub fn parse_holder(value: &str) -> Result<sparq_zk::sig::PublicKey, Error> {
    use ark_ff::PrimeField;
    let bytes = value.strip_prefix('f').ok_or(INVALID)?;
    if bytes.len() != 72 || !bytes.is_ascii() {
        return Err(INVALID);
    }
    let raw = (0..36)
        .map(|i| u8::from_str_radix(&bytes[2 * i..2 * i + 2], 16).map_err(|_| INVALID))
        .collect::<Result<Vec<_>, _>>()?;
    if raw[..4] != HOLDER_PREFIX {
        return Err(INVALID);
    }
    let h = Fr::from_be_bytes_mod_order(&raw[4..]);
    if h == Fr::from(0) || field_bytes(h)[..] != raw[4..] {
        return Err(INVALID);
    }
    let mut out = sparq_zk::sig::PublicKey(Default::default());
    out.0.x = h;
    out.0.y = Fr::from(0);
    // Only the lowercase canonical spelling is accepted.
    let mut canonical = String::from("f");
    for byte in &raw {
        use std::fmt::Write;
        write!(canonical, "{byte:02x}").expect("string formatting");
    }
    if canonical != value {
        return Err(INVALID);
    }
    Ok(out)
}

/// ML-DSA-44 issuer verification key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key(pub Box<[u8; mldsa::KEY_BYTES]>);

/// ML-DSA-44 issuer signing key.
pub struct SigningKey(Box<mldsa::SigningKey>);

impl SigningKey {
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(Box::new(mldsa::signing_key(seed)))
    }
    pub fn public_key(&self) -> Key {
        Key(Box::new(mldsa::public_key(&self.0)))
    }
    fn sign(&self, input: &[u8]) -> Vec<u8> {
        let sig: ml_dsa::Signature<MlDsa44> = self.0.sign(input);
        sig.encode().to_vec()
    }
}

impl Key {
    pub fn valid(&self) -> bool {
        ml_dsa::VerifyingKey::<MlDsa44>::new_from_slice(self.0.as_slice()).is_ok()
    }
    pub fn bytes(&self) -> &[u8] {
        self.0.as_slice()
    }
    /// Two field limbs of a framed SHA-256 digest of the suite and key.
    pub fn words(&self) -> [Fr; 2] {
        let mut h = Sha256::new_with_prefix(b"REGKEY01");
        frame(&mut h, SUITE.as_bytes());
        frame(&mut h, self.bytes());
        limbs(&h.finalize().into())
    }
    /// The single tuple word that commits to [`Key::words`].
    pub fn word(&self) -> Fr {
        let [a, b] = self.words();
        hash(&[KEYWORD.into(), a, b])
    }
    fn check(&self, input: &[u8], signature: &[u8]) -> bool {
        ml_dsa::VerifyingKey::<MlDsa44>::new_from_slice(self.bytes()).is_ok_and(|v| {
            ml_dsa::Signature::<MlDsa44>::try_from(signature)
                .is_ok_and(|s| v.verify(input, &s).is_ok())
        })
    }
    pub fn verify_message(&self, message: Fr, signature: &[u8]) -> bool {
        self.check(&message_input(message), signature)
    }
    pub fn verify_root(&self, root: &Root) -> bool {
        self.check(
            &root_input(&root.method, root.schema, root.epoch, root.size, root.root),
            &root.signature,
        )
    }
}

pub const SIGNATURE_BYTES: usize = mldsa::SIGNATURE_BYTES;

fn message_input(m: Fr) -> [u8; 64] {
    let mut bytes = [0; 64];
    bytes[..32].copy_from_slice(&Sha256::digest(SUITE));
    bytes[32..].copy_from_slice(&field_bytes(m));
    bytes
}

fn root_input(method: &str, schema: u64, epoch: u64, size: u32, root: Fr) -> Vec<u8> {
    let mut h = Sha256::new_with_prefix(b"REGROOT1");
    frame(&mut h, SUITE.as_bytes());
    frame(&mut h, method.as_bytes());
    h.update(schema.to_be_bytes());
    h.update(epoch.to_be_bytes());
    h.update(size.to_be_bytes());
    h.update(field_bytes(root));
    h.finalize().to_vec()
}

/// One issuer-signed registry root for a verification method and profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    pub method: String,
    pub schema: u64,
    pub epoch: u64,
    /// Leaves under this root, as attested by the issuer. It bounds the
    /// anonymity set; holders refuse roots below their own floor.
    pub size: u32,
    pub root: Fr,
    pub signature: Vec<u8>,
}

/// Holder material. `signature` lets the holder authenticate the message at
/// import, before the issuer publishes the next root.
#[derive(Clone)]
pub struct Credential {
    pub schema: u64,
    pub document: String,
    pub method: String,
    pub key: Key,
    pub salt: [u8; 32],
    pub times: ProofTimes,
    pub signature: Vec<u8>,
}

/// Issue a credential under an explicit profile with independent secret salt.
pub fn issue(
    schema: u64,
    input: &str,
    method: &str,
    secret: &SigningKey,
    salt: [u8; 32],
    times: ProofTimes,
) -> Result<(Credential, Fr), Error> {
    if super::capacity(schema).is_none() {
        return Err(INVALID);
    }
    let document = canonicalize_nquads_bounded(input, &LIMITS).map_err(|_| INVALID)?;
    let key = secret.public_key();
    let opening = project(&document, times, SUITE, schema)?;
    let message = opening.digest(method, key.words(), &salt, MESSAGE)?;
    Ok((
        Credential {
            schema,
            document,
            method: method.into(),
            key,
            salt,
            times,
            signature: secret.sign(&message_input(message)),
        },
        message,
    ))
}

/// Reconstruct every projection and authenticate it before wallet import.
pub fn open(c: &Credential) -> Result<(Opening, Fr), Error> {
    if super::capacity(c.schema).is_none()
        || !c.key.valid()
        || canonicalize_nquads_bounded(&c.document, &LIMITS).map_err(|_| INVALID)? != c.document
    {
        return Err(INVALID);
    }
    let opening = project(&c.document, c.times, SUITE, c.schema)?;
    let message = opening.digest(&c.method, c.key.words(), &c.salt, MESSAGE)?;
    if !c.key.verify_message(message, &c.signature) {
        return Err(INVALID);
    }
    Ok((opening, message))
}

pub fn node(left: Fr, right: Fr) -> Fr {
    hash(&[NODE.into(), left, right])
}

static EMPTY: LazyLock<[Fr; DEPTH + 1]> = LazyLock::new(|| {
    let mut e = [Fr::from(0); DEPTH + 1];
    for i in 0..DEPTH {
        e[i + 1] = node(e[i], e[i]);
    }
    e
});

/// Leaf position and sibling path, leaf level first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub index: u32,
    pub siblings: [Fr; DEPTH],
}

impl Membership {
    pub fn root(&self, leaf: Fr) -> Fr {
        let mut cur = leaf;
        for (level, sibling) in self.siblings.iter().enumerate() {
            cur = if self.index >> level & 1 == 1 {
                node(*sibling, cur)
            } else {
                node(cur, *sibling)
            };
        }
        cur
    }
}

/// Issuer-side append-only registry. Unused leaves are zero.
#[derive(Clone, Default)]
pub struct Registry {
    levels: Vec<Vec<Fr>>,
}

impl Registry {
    /// Leaves must be distinct, so that the signed size counts credentials.
    pub fn new(leaves: Vec<Fr>) -> Result<Self, Error> {
        let distinct: std::collections::HashSet<_> = leaves.iter().collect();
        if leaves.len() > 1 << DEPTH
            || distinct.len() != leaves.len()
            || leaves.contains(&Fr::from(0))
        {
            return Err(INVALID);
        }
        let mut levels = vec![leaves];
        for level in 0..DEPTH {
            let below = &levels[level];
            let next = below
                .chunks(2)
                .map(|p| node(p[0], *p.get(1).unwrap_or(&EMPTY[level])))
                .collect();
            levels.push(next);
        }
        Ok(Self { levels })
    }
    pub fn len(&self) -> usize {
        self.levels.first().map_or(0, Vec::len)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn root(&self) -> Fr {
        self.levels
            .last()
            .and_then(|l| l.first().copied())
            .unwrap_or(EMPTY[DEPTH])
    }
    pub fn membership(&self, leaf: Fr) -> Option<Membership> {
        let index = self.levels.first()?.iter().position(|l| *l == leaf)?;
        let siblings = std::array::from_fn(|level| {
            let i = (index >> level) ^ 1;
            *self.levels[level].get(i).unwrap_or(&EMPTY[level])
        });
        Some(Membership {
            index: index as u32,
            siblings,
        })
    }
    /// Sign the current root for one verification method and profile.
    pub fn sign(&self, secret: &SigningKey, method: &str, schema: u64, epoch: u64) -> Root {
        let root = self.root();
        let size = self.len() as u32;
        Root {
            method: method.into(),
            schema,
            epoch,
            size,
            root,
            signature: secret.sign(&root_input(method, schema, epoch, size, root)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_paths_and_root_signatures() {
        let sk = SigningKey::from_seed([7; 32]);
        let pk = sk.public_key();
        assert!(pk.valid());
        let leaves: Vec<Fr> = (1..=5u64).map(Fr::from).collect();
        let reg = Registry::new(leaves.clone()).unwrap();
        for leaf in &leaves {
            let m = reg.membership(*leaf).unwrap();
            assert_eq!(m.root(*leaf), reg.root());
            assert_ne!(m.root(*leaf + Fr::from(1)), reg.root());
        }
        assert!(reg.membership(Fr::from(9)).is_none());
        assert!(Registry::new(vec![Fr::from(0)]).is_err());
        assert!(Registry::new(vec![Fr::from(1); 2]).is_err());
        let root = reg.sign(&sk, "urn:key:1", super::super::SCHEMA, 3);
        assert!(pk.verify_root(&root));
        let mut bad = root.clone();
        bad.epoch = 4;
        assert!(!pk.verify_root(&bad));
        let mut bad = root.clone();
        bad.size += 1;
        assert!(!pk.verify_root(&bad));
        assert_eq!(root.size, 5);
        let mut bad = root.clone();
        bad.method = "urn:key:2".into();
        assert!(!pk.verify_root(&bad));
        assert!(!SigningKey::from_seed([8; 32])
            .public_key()
            .verify_root(&root));
        assert_ne!(
            Registry::new(leaves[..4].to_vec()).unwrap().root(),
            reg.root()
        );
    }
}
