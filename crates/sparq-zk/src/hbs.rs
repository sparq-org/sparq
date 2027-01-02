//! Stateful hash-based issuer signature over Poseidon2 (LMS-shaped).
//!
//! The structure follows RFC 8554 / NIST SP 800-208: a Winternitz one-time
//! signature (LM-OTS) per leaf and a Merkle tree over the one-time public keys
//! (LMS). The hash is the circuit's own Poseidon2 sponge ([`poseidon2::hash`])
//! over BN254 scalar-field elements, so the in-circuit verifier
//! (`zk/compose/compose_core/src/hbs.nr`) recomputes exactly these values.
//! Poseidon2 is not an approved hash for LMS: this is an LMS-*shaped*
//! construction, not a conforming RFC 8554 implementation.
//!
//! # Hashes (every call is one Poseidon2 sponge)
//! A tweak packs the 128-bit key identifier `I`, a 32-bit position `a`, a
//! 16-bit chain index `i`, an 8-bit step `j` and an 8-bit domain `d` into one
//! field element: `I + 2^128 (a + 2^32 (i + 2^16 (j + 2^8 d)))` (< 2^192).
//!
//! * chain step `j` of chain `i` at leaf `q`: `H(tweak(I,q,i,j,CHAIN), x)`
//! * one-time public key: `H(tweak(I,q,0,0,PBLC), z_0, …, z_{p-1})`
//! * message digest: `Q = H(tweak(I,q,0,0,MESG), C, m)`
//! * Merkle leaf `r = 2^h + q`: `H(tweak(I,r,0,0,LEAF), K_q)`
//! * Merkle node `r`: `H(tweak(I,r,0,0,INTR), T[2r], T[2r+1])`
//!
//! `Q` is decomposed canonically into 254 little-endian bits, grouped into
//! `w`-bit digits, followed by the `w`-bit digits of the Winternitz checksum
//! `Σ (2^w - 1 - a_k)`.
//!
//! # State (SECURITY-critical)
//! Every leaf is a ONE-TIME key: signing two different messages with the same
//! leaf exposes chain values. Every signing path calls the issuer's durable
//! compare-and-swap hook before computing a signature. See [`SecretKey::generate`]
//! for the required persistence and rollback protection.
//!
//! # Partially populated keys
//! [`SecretKey::generate`] builds `2^populated` one-time keys in the leftmost
//! subtree. With `populated < height` the remaining subtrees are represented by
//! pseudorandom subtree roots with no one-time keys beneath them, so the key
//! signs at most `2^populated` messages while verification uses the full
//! height-`h` path. The signer caps `populated` at 16, so a height-20
//! suite key signs at most 65,536 messages.
//!
//! Research grade and externally unaudited.

use crate::field::Fr;
use crate::poseidon2;
use ark_ff::{BigInteger, Field as _, PrimeField, Zero};

/// Domain of the secret chain-start derivation ("HBS_PRF1").
const PRF_DOMAIN: u64 = u64::from_be_bytes(*b"HBS_PRF1");
/// Domain of the deterministic message randomiser ("HBS_RND1").
const RAND_DOMAIN: u64 = u64::from_be_bytes(*b"HBS_RND1");
/// Domain of pseudorandom unpopulated subtree roots ("HBS_FIL1").
const FILL_DOMAIN: u64 = u64::from_be_bytes(*b"HBS_FIL1");

/// Tweak domain of a chain step.
pub const D_CHAIN: u8 = 0x00;
/// Tweak domain of the one-time public key compression.
pub const D_PBLC: u8 = 0x80;
/// Tweak domain of the randomised message digest.
pub const D_MESG: u8 = 0x81;
/// Tweak domain of a Merkle leaf.
pub const D_LEAF: u8 = 0x82;
/// Tweak domain of an internal Merkle node.
pub const D_INTR: u8 = 0x83;
const D_PRF: u8 = 0x84;
const D_RAND: u8 = 0x85;
const D_FILL: u8 = 0x86;

/// Bits of a canonical digest (BN254 scalar field elements are below 2^254).
pub const DIGEST_BITS: u32 = 254;

/// Signature or key generation refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HbsError {
    /// Winternitz width other than 1, 2, 4 or 8, or height outside 1..=24.
    Parameters,
    /// The leaf was already used or lies below the signer's counter.
    LeafReused,
    /// Every populated one-time key has been used.
    Exhausted,
    /// The counter store could not durably reserve the requested leaves.
    Persistence,
}

impl std::fmt::Display for HbsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Parameters => "unsupported hash-based signature parameters",
            Self::LeafReused => "one-time signing key already used",
            Self::Exhausted => "hash-based signing key exhausted",
            Self::Persistence => "hash-based counter reservation failed",
        })
    }
}
impl std::error::Error for HbsError {}

/// Winternitz width and tree height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    /// Bits per Winternitz digit: 1, 2, 4 or 8.
    pub w: u32,
    /// Merkle tree height: the key has `2^height` leaves.
    pub height: u32,
}

impl Params {
    /// The configuration the query suite uses: `w = 2`, height 20. In a
    /// circuit every chain costs its worst case `2^w - 1` hashes, so a smaller
    /// width is cheaper to verify there despite the longer signature.
    pub const SUITE: Params = Params { w: 2, height: 20 };

    fn check(self) -> Result<Self, HbsError> {
        if matches!(self.w, 1 | 2 | 4 | 8) && (1..=24).contains(&self.height) {
            Ok(self)
        } else {
            Err(HbsError::Parameters)
        }
    }
    /// Message digits: `ceil(254 / w)`.
    pub fn message_digits(self) -> u32 {
        DIGEST_BITS.div_ceil(self.w)
    }
    /// Checksum digits covering the largest checksum `digits * (2^w - 1)`.
    pub fn checksum_digits(self) -> u32 {
        let max = self.message_digits() * self.max_digit();
        (u32::BITS - max.leading_zeros()).div_ceil(self.w)
    }
    /// Chains per one-time signature.
    pub fn chains(self) -> u32 {
        self.message_digits() + self.checksum_digits()
    }
    /// Largest digit, which is also the number of steps in a full chain.
    pub fn max_digit(self) -> u32 {
        (1 << self.w) - 1
    }
}

/// Pack the hash tweak exactly as the circuit does.
pub fn tweak(id: u128, a: u32, i: u16, j: u8, d: u8) -> Fr {
    let high = u64::from(a) | (u64::from(i) << 32) | (u64::from(j) << 48) | (u64::from(d) << 56);
    Fr::from(id) + Fr::from(high) * Fr::from(2u64).pow([128])
}

/// One chain step.
pub fn chain_step(id: u128, q: u32, i: u16, j: u8, x: Fr) -> Fr {
    poseidon2::hash(&[tweak(id, q, i, j, D_CHAIN), x])
}

/// Randomised message digest.
pub fn message_digest(id: u128, q: u32, c: Fr, m: Fr) -> Fr {
    poseidon2::hash(&[tweak(id, q, 0, 0, D_MESG), c, m])
}

/// Message digits followed by checksum digits, little-endian within each group.
pub fn digits(params: Params, digest: Fr) -> Vec<u32> {
    let bits = digest.into_bigint().to_bits_le();
    let n = params.message_digits();
    let mut out = Vec::with_capacity(params.chains() as usize);
    for k in 0..n {
        let mut d = 0u32;
        for b in 0..params.w {
            let index = (k * params.w + b) as usize;
            if index < DIGEST_BITS as usize && bits[index] {
                d |= 1 << b;
            }
        }
        out.push(d);
    }
    let checksum: u32 = out.iter().map(|d| params.max_digit() - d).sum();
    for t in 0..params.checksum_digits() {
        out.push((checksum >> (t * params.w)) & params.max_digit());
    }
    out
}

fn leaf_hash(id: u128, height: u32, q: u32, ots_key: Fr) -> Fr {
    poseidon2::hash(&[tweak(id, (1u32 << height) + q, 0, 0, D_LEAF), ots_key])
}

fn node_hash(id: u128, r: u32, left: Fr, right: Fr) -> Fr {
    poseidon2::hash(&[tweak(id, r, 0, 0, D_INTR), left, right])
}

fn ots_public_key(id: u128, q: u32, ends: &[Fr]) -> Fr {
    let mut input = Vec::with_capacity(ends.len() + 1);
    input.push(tweak(id, q, 0, 0, D_PBLC));
    input.extend_from_slice(ends);
    poseidon2::hash(&input)
}

/// Apply steps `from..to` of chain `i`.
fn chain(id: u128, q: u32, i: u16, from: u32, to: u32, mut x: Fr) -> Fr {
    for j in from..to {
        x = chain_step(id, q, i, j as u8, x);
    }
    x
}

/// Public key: parameters, 128-bit identifier and Merkle root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKey {
    pub params: Params,
    pub id: u128,
    pub root: Fr,
}

/// Leaf index, randomiser, chain values and authentication path (leaf to root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub q: u32,
    pub c: Fr,
    pub y: Vec<Fr>,
    pub path: Vec<Fr>,
}

impl PublicKey {
    /// Recompute the root from a signature. Shapes are checked first.
    pub fn verify(&self, m: &Fr, sig: &Signature) -> bool {
        let Ok(params) = self.params.check() else {
            return false;
        };
        if sig.y.len() != params.chains() as usize
            || sig.path.len() != params.height as usize
            || u64::from(sig.q) >= 1u64 << params.height
        {
            return false;
        }
        let a = digits(params, message_digest(self.id, sig.q, sig.c, *m));
        let ends = sig
            .y
            .iter()
            .zip(&a)
            .enumerate()
            .map(|(i, (y, d))| chain(self.id, sig.q, i as u16, *d, params.max_digit(), *y))
            .collect::<Vec<_>>();
        let mut node = leaf_hash(
            self.id,
            params.height,
            sig.q,
            ots_public_key(self.id, sig.q, &ends),
        );
        let mut r = (1u32 << params.height) + sig.q;
        for sibling in &sig.path {
            node = if r & 1 == 0 {
                node_hash(self.id, r >> 1, node, *sibling)
            } else {
                node_hash(self.id, r >> 1, *sibling, node)
            };
            r >>= 1;
        }
        node == self.root
    }
}

/// Stateful signer. The seed is secret; the counter is security-critical state.
pub struct SecretKey {
    public: PublicKey,
    seed: Fr,
    populated: u32,
    /// Heap-ordered nodes of the populated subtree (index 1 is its root).
    nodes: Vec<Fr>,
    /// Pseudorandom sibling roots above the populated subtree, bottom first.
    fillers: Vec<Fr>,
    next: u32,
    reserve: Box<dyn FnMut(u128, u32, u32) -> Result<(), HbsError> + Send>,
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.seed);
    }
}

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretKey")
            .field("public", &self.public)
            .field("populated", &self.populated)
            .field("next", &self.next)
            .finish_non_exhaustive()
    }
}

impl SecretKey {
    /// Generate a key with `2^populated` one-time keys and a fresh counter.
    /// The seed must be secret and uniformly random; `id` must be unique per key.
    /// At most `min(height, 16)` levels can be populated.
    ///
    /// Provision a rollback-protected counter at zero exactly once per fresh
    /// identifier. All signers for this key must share it. The callback
    /// `reserve(id, expected, next)` must atomically compare the stored counter
    /// with `expected` and durably advance it to `next` before returning success.
    /// Return [`HbsError::LeafReused`] on mismatch and [`HbsError::Persistence`]
    /// on missing state or uncertain writes. Never reset or recreate lost state.
    /// A crash after reservation burns the reserved leaves.
    pub fn generate(
        params: Params,
        seed: Fr,
        id: u128,
        populated: u32,
        reserve: impl FnMut(u128, u32, u32) -> Result<(), HbsError> + Send + 'static,
    ) -> Result<Self, HbsError> {
        Self::restore(params, seed, id, populated, 0, reserve)
    }

    /// Rebuild at the last persisted counter using the same parameters and
    /// store as [`Self::generate`]. A stale snapshot fails its first reservation.
    pub fn restore(
        params: Params,
        seed: Fr,
        id: u128,
        populated: u32,
        next: u32,
        reserve: impl FnMut(u128, u32, u32) -> Result<(), HbsError> + Send + 'static,
    ) -> Result<Self, HbsError> {
        let params = params.check()?;
        if populated > params.height.min(16) || next > 1 << populated {
            return Err(HbsError::Parameters);
        }
        let leaves = 1usize << populated;
        let mut nodes = vec![Fr::zero(); 2 * leaves];
        let shift = params.height - populated;
        for q in 0..leaves {
            let q = q as u32;
            let ends = (0..params.chains())
                .map(|i| {
                    let x = chain_start(&seed, id, q, i as u16);
                    chain(id, q, i as u16, 0, params.max_digit(), x)
                })
                .collect::<Vec<_>>();
            nodes[leaves + q as usize] =
                leaf_hash(id, params.height, q, ots_public_key(id, q, &ends));
        }
        for j in (1..leaves).rev() {
            let depth = usize::BITS - 1 - j.leading_zeros();
            let r = (1u32 << (shift + depth)) + (j - (1 << depth)) as u32;
            nodes[j] = node_hash(id, r, nodes[2 * j], nodes[2 * j + 1]);
        }
        let mut node = nodes[1];
        let mut fillers = Vec::new();
        for level in populated..params.height {
            let r = 1u32 << (params.height - level);
            let sibling = filler(&seed, id, r + 1);
            fillers.push(sibling);
            node = node_hash(id, r >> 1, node, sibling);
        }
        Ok(Self {
            public: PublicKey {
                params,
                id,
                root: node,
            },
            seed,
            populated,
            nodes,
            fillers,
            next,
            reserve: Box::new(reserve),
        })
    }

    pub fn public_key(&self) -> PublicKey {
        self.public
    }

    /// Local view of the next leaf, checked against the store at signing.
    pub fn next_leaf(&self) -> u32 {
        self.next
    }

    /// One-time keys still available.
    pub fn remaining(&self) -> u32 {
        (1u32 << self.populated).saturating_sub(self.next)
    }

    /// Sign with the next leaf; the counter advances before the signature exists.
    pub fn sign(&mut self, m: &Fr) -> Result<Signature, HbsError> {
        self.sign_with_leaf(self.next, m)
    }

    /// Sign with an explicit leaf at or above the counter. Lower leaves refuse.
    pub fn sign_with_leaf(&mut self, q: u32, m: &Fr) -> Result<Signature, HbsError> {
        if q < self.next {
            return Err(HbsError::LeafReused);
        }
        if q >= 1u32 << self.populated {
            return Err(HbsError::Exhausted);
        }
        (self.reserve)(self.public.id, self.next, q + 1)?;
        self.next = q + 1;
        let params = self.public.params;
        let id = self.public.id;
        let c = poseidon2::hash_secret(&[
            Fr::from(RAND_DOMAIN),
            self.seed,
            tweak(id, q, 0, 0, D_RAND),
            *m,
        ]);
        let a = digits(params, message_digest(id, q, c, *m));
        let y = a
            .iter()
            .enumerate()
            .map(|(i, d)| {
                chain(
                    id,
                    q,
                    i as u16,
                    0,
                    *d,
                    chain_start(&self.seed, id, q, i as u16),
                )
            })
            .collect();
        let mut path = Vec::with_capacity(params.height as usize);
        let mut j = (1usize << self.populated) + q as usize;
        while j > 1 {
            path.push(self.nodes[j ^ 1]);
            j >>= 1;
        }
        path.extend_from_slice(&self.fillers);
        Ok(Signature { q, c, y, path })
    }
}

fn chain_start(seed: &Fr, id: u128, q: u32, i: u16) -> Fr {
    poseidon2::hash_secret(&[Fr::from(PRF_DOMAIN), *seed, tweak(id, q, i, 0, D_PRF)])
}

fn filler(seed: &Fr, id: u128, r: u32) -> Fr {
    poseidon2::hash_secret(&[Fr::from(FILL_DOMAIN), *seed, tweak(id, r, 0, 0, D_FILL)])
}

/// Domain of the hash-preimage holder key ("ZKSIG_HH").
pub const HOLDER_HASH_DOMAIN: u64 = u64::from_be_bytes(*b"ZKSIG_HH");

/// Hash-preimage holder key: the issuer signs this digest into the credential
/// and the holder proves knowledge of `hsk` inside the query proof. A zero
/// secret is refused.
pub fn holder_hash_key(hsk: &Fr) -> Option<Fr> {
    (!hsk.is_zero()).then(|| poseidon2::hash_secret(&[Fr::from(HOLDER_HASH_DOMAIN), *hsk]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: Params = Params { w: 4, height: 3 };

    fn key(populated: u32) -> SecretKey {
        SecretKey::generate(
            SMALL,
            Fr::from(77u64),
            0x0123_4567_89ab_cdef_u128,
            populated,
            |_, _, _| Ok(()),
        )
        .unwrap()
    }

    #[test]
    fn parameter_sets_match_the_winternitz_counts() {
        let p = |w| Params { w, height: 20 };
        assert_eq!(
            (p(1).chains(), p(2).chains(), p(4).chains(), p(8).chains()),
            (262, 132, 67, 34)
        );
        assert_eq!(Params::SUITE.checksum_digits(), 5);
        assert!(SecretKey::generate(
            Params { w: 3, height: 4 },
            Fr::from(1u64),
            1,
            1,
            |_, _, _| Ok(())
        )
        .is_err());
        assert!(SecretKey::generate(SMALL, Fr::from(1u64), 1, 4, |_, _, _| Ok(())).is_err());
    }

    #[test]
    fn restoring_checks_the_tree_and_the_counter() {
        let restore = |height, populated, next| {
            let params = Params { w: 4, height };
            SecretKey::restore(params, Fr::from(1u64), 1, populated, next, |_, _, _| Ok(()))
        };
        // The counter may stand after the last key, and then no key is left.
        let mut used = restore(3, 2, 4).unwrap();
        assert_eq!(used.remaining(), 0);
        assert_eq!(used.sign(&Fr::from(5u64)), Err(HbsError::Exhausted));
        assert!(restore(3, 3, 0).is_ok());
        for (height, populated, next) in [(3, 2, 5), (3, 4, 0), (20, 17, 0)] {
            assert!(restore(height, populated, next).is_err(), "{populated} {next}");
        }
    }

    #[test]
    fn keys_depend_on_every_part_of_their_address() {
        let seed = Fr::from(77u64);
        let starts = [
            chain_start(&seed, 7, 0, 0),
            chain_start(&Fr::from(78u64), 7, 0, 0),
            chain_start(&seed, 8, 0, 0),
            chain_start(&seed, 7, 1, 0),
            chain_start(&seed, 7, 0, 1),
            filler(&seed, 7, 0),
            filler(&Fr::from(78u64), 7, 0),
            filler(&seed, 8, 0),
            filler(&seed, 7, 1),
        ];
        for (i, a) in starts.iter().enumerate() {
            assert!(!a.is_zero() && !starts[..i].contains(a), "{i}");
        }
    }

    #[test]
    fn tweak_packs_disjoint_fields() {
        let t = tweak(u128::MAX, u32::MAX, u16::MAX, u8::MAX, u8::MAX);
        assert_eq!(t + Fr::from(1u64), Fr::from(2u64).pow([192]));
        assert_ne!(tweak(1, 0, 0, 0, D_LEAF), tweak(1, 0, 0, 0, D_INTR));
    }

    #[test]
    fn digits_carry_the_checksum() {
        let w4 = Params { w: 4, height: 20 };
        let a = digits(w4, Fr::zero());
        assert_eq!(a.len(), 67);
        assert!(a[..64].iter().all(|d| *d == 0));
        // 64 * 15 = 960 = 0x3c0, little-endian nibbles.
        assert_eq!(&a[64..], &[0, 0xc, 0x3]);
        let top = digits(w4, -Fr::from(1u64));
        assert!(top[63] <= 3, "canonical top digit");
    }

    #[test]
    fn full_and_partial_trees_sign_and_verify() {
        for populated in [3, 1] {
            let mut sk = key(populated);
            let pk = sk.public_key();
            for n in 0..(1u64 << populated) {
                let m = Fr::from(1000 + n);
                let sig = sk.sign(&m).unwrap();
                assert_eq!(sig.q as u64, n);
                assert!(pk.verify(&m, &sig));
                assert!(!pk.verify(&(m + Fr::from(1u64)), &sig));
            }
            assert_eq!(sk.sign(&Fr::from(5u64)), Err(HbsError::Exhausted));
        }
    }

    #[test]
    fn signer_refuses_one_time_key_reuse() {
        let mut sk = key(3);
        let first = sk.sign(&Fr::from(1u64)).unwrap();
        assert_eq!(first.q, 0);
        assert_eq!(
            sk.sign_with_leaf(0, &Fr::from(2u64)),
            Err(HbsError::LeafReused)
        );
        let skipped = sk.sign_with_leaf(5, &Fr::from(3u64)).unwrap();
        assert_eq!(skipped.q, 5);
        assert_eq!(
            sk.sign_with_leaf(4, &Fr::from(4u64)),
            Err(HbsError::LeafReused)
        );
        assert_eq!(sk.next_leaf(), 6);
        assert_eq!(sk.remaining(), 2);
    }

    #[test]
    fn stale_or_failed_reservations_cannot_release_signatures() {
        use std::sync::{
            atomic::{AtomicU32, Ordering},
            Arc,
        };
        let counter = Arc::new(AtomicU32::new(0));
        let reserve = {
            let counter = Arc::clone(&counter);
            move |id, expected, next| {
                assert_eq!(id, 7);
                counter
                    .compare_exchange(expected, next, Ordering::SeqCst, Ordering::SeqCst)
                    .map(|_| ())
                    .map_err(|_| HbsError::LeafReused)
            }
        };
        let seed = Fr::from(77u64);
        let message = Fr::from(9u64);
        let mut sk = SecretKey::generate(SMALL, seed, 7, 2, reserve.clone()).unwrap();
        assert_eq!(sk.sign_with_leaf(1, &message).unwrap().q, 1);
        assert_eq!(counter.load(Ordering::SeqCst), 2);
        let mut stale = SecretKey::restore(SMALL, seed, 7, 2, 0, reserve.clone()).unwrap();
        assert_eq!(stale.sign(&message), Err(HbsError::LeafReused));
        let mut restored = SecretKey::restore(SMALL, seed, 7, 2, 2, reserve).unwrap();
        assert_eq!(restored.public_key(), sk.public_key());
        assert_eq!(restored.sign(&message).unwrap().q, 2);
        assert_eq!(sk.sign(&message), Err(HbsError::LeafReused));
        let mut offline =
            SecretKey::restore(SMALL, seed, 7, 2, 3, |_, _, _| Err(HbsError::Persistence)).unwrap();
        assert_eq!(offline.sign(&message), Err(HbsError::Persistence));
        assert_eq!(offline.next_leaf(), 3);
    }

    #[test]
    fn tampered_signatures_and_keys_reject() {
        let mut sk = key(3);
        let pk = sk.public_key();
        let m = Fr::from(42u64);
        let sig = sk.sign(&m).unwrap();
        let mut bad = sig.clone();
        bad.y[10] += Fr::from(1u64);
        assert!(!pk.verify(&m, &bad));
        let mut bad = sig.clone();
        bad.c += Fr::from(1u64);
        assert!(!pk.verify(&m, &bad));
        let mut bad = sig.clone();
        bad.path[2] += Fr::from(1u64);
        assert!(!pk.verify(&m, &bad));
        // The last one is far outside the tree and must not overflow.
        for q in [1, 1 << 3, u32::MAX] {
            let mut bad = sig.clone();
            bad.q = q;
            assert!(!pk.verify(&m, &bad));
        }
        let mut bad = sig.clone();
        bad.y.pop();
        assert!(!pk.verify(&m, &bad));
        // A signature has one form, so nothing can be added to it either.
        let mut bad = sig.clone();
        bad.y.push(Fr::from(1u64));
        assert!(!pk.verify(&m, &bad));
        let mut bad = sig.clone();
        bad.path.push(Fr::from(1u64));
        assert!(!pk.verify(&m, &bad));
        let other = PublicKey {
            id: pk.id + 1,
            ..pk
        };
        assert!(!other.verify(&m, &sig));
    }

    #[test]
    fn holder_hash_key_refuses_zero() {
        assert!(holder_hash_key(&Fr::zero()).is_none());
        assert_ne!(
            holder_hash_key(&Fr::from(1u64)),
            holder_hash_key(&Fr::from(2u64))
        );
    }
}
