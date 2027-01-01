//! In-circuit verification of the stateful hash-based (LMS-shaped) issuer
//! signature over Poseidon2. Bit-compatible with `crates/sparq-zk/src/hbs.rs`;
//! pinned by the Rust-generated vectors in `hbs_vectors.nr`.
//!
//! A Winternitz one-time signature (width W bits per digit, P chains) proves
//! the leaf's one-time public key; a height-H Merkle path proves the leaf is
//! under the issuer's public root. Every hash is one `Poseidon2::hash` sponge
//! call, the same instance the rest of the circuit uses:
//!
//!   chain step j of chain i at leaf q:  H(tweak(I,q,i,j,CHAIN), x)
//!   one-time public key:                H(tweak(I,q,0,0,PBLC), z_0, ..., z_{P-1})
//!   message digest:                     Q = H(tweak(I,q,0,0,MESG), C, m)
//!   leaf r = 2^H + q:                   H(tweak(I,r,0,0,LEAF), K)
//!   node r:                             H(tweak(I,r,0,0,INTR), T[2r], T[2r+1])
//!
//! `tweak(I,a,i,j,d) = I + 2^128 (a + 2^32 (i + 2^16 (j + 2^8 d)))` with the
//! 128-bit key identifier I. Q is decomposed CANONICALLY into 254 bits
//! (`to_le_bits::<254>` refuses the wrapped alternative), so a prover cannot
//! choose a second digit vector for the same digest. Chains run a static
//! worst case: every step is hashed and the digit selects which steps apply.
//!
//! Poseidon2 is not an approved LMS hash: this is an LMS-shaped construction.
//! Issuer state (one-time leaves) is the signer's responsibility; the verifier
//! cannot detect leaf reuse. Research grade and externally unaudited.

use poseidon::poseidon2::Poseidon2;

pub global D_CHAIN: Field = 0;
pub global D_PBLC: Field = 0x80;
pub global D_MESG: Field = 0x81;
pub global D_LEAF: Field = 0x82;
pub global D_INTR: Field = 0x83;
global TWO_128: Field = 0x100000000000000000000000000000000;

/// The suite parameter set: W = 2, 127 message digits, 5 checksum digits.
/// Every chain costs its static worst case (2^W - 1 hashes), so W = 2 is
/// cheaper in the circuit than W = 4 despite the longer signature.
pub global SUITE_W: u32 = 2;
pub global SUITE_MESSAGE_DIGITS: u32 = 127;
pub global SUITE_CHECKSUM_DIGITS: u32 = 5;
pub global SUITE_CHAINS: u32 = 132;
pub global SUITE_HEIGHT: u32 = 20;

pub struct HbsPublicKey {
    pub id: u128,
    pub root: Field,
}

pub struct HbsSignature<let P: u32, let H: u32> {
    pub q: u32,
    pub c: Field,
    pub y: [Field; P],
    pub path: [Field; H],
}

/// The suite instance of the signature.
pub type SuiteSignature = HbsSignature<SUITE_CHAINS, SUITE_HEIGHT>;

/// Every component is range-bounded by its caller (u128 identifier, position
/// below 2^32, compile-time chain and step indices), so the packing is injective.
pub fn tweak(id: u128, a: Field, i: Field, j: Field, d: Field) -> Field {
    (id as Field) + TWO_128 * (a + 4294967296 * (i + 65536 * (j + 256 * d)))
}

/// Canonical message digits followed by the little-endian checksum digits.
pub fn digits<let W: u32, let MD: u32, let CD: u32, let P: u32>(digest: Field) -> [u32; P] {
    std::static_assert((W == 1) | (W == 2) | (W == 4) | (W == 8), "Winternitz width");
    std::static_assert(P == MD + CD, "chain count");
    std::static_assert((MD * W >= 254) & ((MD - 1) * W < 254), "message digit count");
    let max: u32 = (1 << W) - 1;
    std::static_assert(((MD * max) >> (CD * W)) == 0, "checksum digit count");
    let bits: [bool; 254] = digest.to_le_bits();
    let mut out: [u32; P] = [0; P];
    let mut checksum: u32 = 0;
    for k in 0..MD {
        let mut d: u32 = 0;
        for b in 0..W {
            let index = k * W + b;
            if index < 254 {
                if bits[index] {
                    d = d + (1 << b);
                }
            }
        }
        out[k] = d;
        checksum = checksum + (max - d);
    }
    let checksum_bits: [bool; CD * W] = (checksum as Field).to_le_bits();
    for t in 0..CD {
        let mut d: u32 = 0;
        for b in 0..W {
            if checksum_bits[t * W + b] {
                d = d + (1 << b);
            }
        }
        out[MD + t] = d;
    }
    out
}

/// Recompute the issuer root implied by a signature on `message`.
pub fn lms_root<let W: u32, let MD: u32, let CD: u32, let P: u32, let H: u32>(
    id: u128,
    sig: HbsSignature<P, H>,
    message: Field,
) -> Field {
    std::static_assert((H > 0) & (H <= 24), "tree height");
    assert(sig.q < (1 << H), "hash-based leaf index");
    let q_bits: [bool; 32] = (sig.q as Field).to_le_bits();
    let q = sig.q as Field;
    let digest = Poseidon2::hash([tweak(id, q, 0, 0, D_MESG), sig.c, message], 3);
    let a = digits::<W, MD, CD, P>(digest);
    let max: u32 = (1 << W) - 1;
    let mut ots: [Field; P + 1] = [0; P + 1];
    ots[0] = tweak(id, q, 0, 0, D_PBLC);
    for i in 0..P {
        let mut x = sig.y[i];
        for j in 0..max {
            let next = Poseidon2::hash([tweak(id, q, i as Field, j as Field, D_CHAIN), x], 2);
            x = if j >= a[i] { next } else { x };
        }
        ots[i + 1] = x;
    }
    let key = Poseidon2::hash(ots, P + 1);
    let leaf_index = ((1 as u32) << H) as Field + q;
    let mut node = Poseidon2::hash([tweak(id, leaf_index, 0, 0, D_LEAF), key], 2);
    // high[l] = q >> l, so the parent of the level-l node is 2^(H-1-l) + high[l+1].
    let mut high: [Field; H + 1] = [0; H + 1];
    for k in 0..H {
        let l = H - 1 - k;
        high[l] = 2 * high[l + 1] + (q_bits[l] as Field);
    }
    for l in 0..H {
        let parent = ((1 as u32) << (H - 1 - l)) as Field + high[l + 1];
        let sibling = sig.path[l];
        let left = if q_bits[l] { sibling } else { node };
        let right = if q_bits[l] { node } else { sibling };
        node = Poseidon2::hash([tweak(id, parent, 0, 0, D_INTR), left, right], 3);
    }
    node
}

/// Generic verification relation.
pub fn lms_verify<let W: u32, let MD: u32, let CD: u32, let P: u32, let H: u32>(
    pk: HbsPublicKey,
    sig: HbsSignature<P, H>,
    message: Field,
) {
    assert(lms_root::<W, MD, CD, P, H>(pk.id, sig, message) == pk.root, "hash-based issuer signature");
}

/// The suite instance (W = 2, height 20).
pub fn suite_verify(pk: HbsPublicKey, sig: SuiteSignature, message: Field) {
    lms_verify::<SUITE_W, SUITE_MESSAGE_DIGITS, SUITE_CHECKSUM_DIGITS, SUITE_CHAINS, SUITE_HEIGHT>(pk, sig, message);
}

// Cross vectors from the Rust signer (`hbs_vectors.nr`) and negative controls.
use crate::hbs_vectors as v;

#[test]
fn suite_vectors_verify() {
    suite_verify(v::SUITE_KEY, v::suite_signature_0(), v::SUITE_MESSAGE_0);
    suite_verify(v::SUITE_KEY, v::suite_signature_3(), v::SUITE_MESSAGE_3);
}
#[test]
fn fully_populated_small_tree_verifies() {
    lms_verify::<4, 64, 3, 67, 3>(v::SMALL_KEY, v::small_signature_5(), v::SMALL_MESSAGE_5);
}
#[test]
fn width_two_instance_verifies() {
    lms_verify::<2, 127, 5, 132, 3>(v::W2_KEY, v::w2_signature_0(), v::SMALL_MESSAGE_5);
}
#[test(should_fail_with = "hash-based issuer signature")]
fn rejects_another_message() {
    suite_verify(v::SUITE_KEY, v::suite_signature_0(), v::SUITE_MESSAGE_3);
}
#[test(should_fail_with = "hash-based issuer signature")]
fn rejects_a_changed_chain_value() {
    let mut sig = v::suite_signature_0();
    sig.y[131] = sig.y[131] + 1;
    suite_verify(v::SUITE_KEY, sig, v::SUITE_MESSAGE_0);
}
#[test(should_fail_with = "hash-based issuer signature")]
fn rejects_a_changed_randomiser() {
    let mut sig = v::suite_signature_0();
    sig.c = sig.c + 1;
    suite_verify(v::SUITE_KEY, sig, v::SUITE_MESSAGE_0);
}
#[test(should_fail_with = "hash-based issuer signature")]
fn rejects_a_changed_path() {
    let mut sig = v::suite_signature_3();
    sig.path[19] = sig.path[19] + 1;
    suite_verify(v::SUITE_KEY, sig, v::SUITE_MESSAGE_3);
}
#[test(should_fail_with = "hash-based issuer signature")]
fn rejects_another_leaf_index() {
    let mut sig = v::suite_signature_3();
    sig.q = 2;
    suite_verify(v::SUITE_KEY, sig, v::SUITE_MESSAGE_3);
}
#[test(should_fail_with = "hash-based issuer signature")]
fn rejects_another_key_identifier() {
    let pk = HbsPublicKey { id: v::SUITE_KEY.id + 1, root: v::SUITE_KEY.root };
    suite_verify(pk, v::suite_signature_0(), v::SUITE_MESSAGE_0);
}
#[test(should_fail_with = "hash-based leaf index")]
fn rejects_a_leaf_index_beyond_the_tree() {
    // Isolate the range check. Comparing the root with SMALL_KEY would
    // independently reject a change to q, which is also in the hash tweaks.
    // A tree of height 3 ends at leaf 7.
    let mut sig = v::small_signature_5();
    sig.q = 8;
    let _root = lms_root::<4, 64, 3, 67, 3>(v::SMALL_KEY.id, sig, v::SMALL_MESSAGE_5);
}
#[test]
fn checksum_digits_of_zero() {
    let a = digits::<4, 64, 3, 67>(0);
    assert((a[63] == 0) & (a[64] == 0) & (a[65] == 12) & (a[66] == 3));
}
#[test]
fn holder_hash_key_vector() {
    crate::holder::holder_preimage_pok(v::HOLDER_KEY, v::HOLDER_SECRET);
}
#[test(should_fail_with = "holder hash key mismatch")]
fn holder_hash_key_rejects_another_secret() {
    crate::holder::holder_preimage_pok(v::HOLDER_KEY, v::HOLDER_SECRET + 1);
}
#[test(should_fail_with = "zero holder secret")]
fn holder_hash_key_rejects_zero() {
    crate::holder::holder_preimage_pok(crate::holder::holder_hash_key(0), 0);
}
