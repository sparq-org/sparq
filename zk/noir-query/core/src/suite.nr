//! Complete, salted credential openings. No unsalted digest is released.
use poseidon::poseidon2::Poseidon2;
use compose::issuer::Point;
use crate::suite_signature::verify;
use crate::term::TermCell;
use crate::suite_constants::{QUAD_DOMAIN, SALT_DOMAIN, LEAF_DOMAIN, NODE_DOMAIN, MESSAGE_DOMAIN, SUITE_ID, KIND_IRI, KIND_BLANK_NODE, KIND_LITERAL};

unconstrained fn borrow_hint(a: (Field, Field), b: (Field, Field)) -> bool {
    let borrow = !a.0.lt(b.0);
    // Diagnostic only. The caller's ranges constrain the order.
    assert(a.1.lt(b.1) | (!borrow & (a.1 == b.1)), "quads not strictly increasing");
    borrow
}

/// Assert a < b for the canonical 128-bit halves (low, high) of two fields.
fn assert_halves_increase(a: (Field, Field), b: (Field, Field)) {
    let two128 = 0x100000000000000000000000000000000;
    // Safety: with either borrow, both differences are in range only if a < b.
    let borrow = unsafe { borrow_hint(a, b) } as Field;
    let low = b.0 - a.0 - 1 + borrow * two128;
    let high = b.1 - a.1 - borrow;
    low.assert_max_bit_size::<128>();
    high.assert_max_bit_size::<128>();
}

pub fn quad_hash(enc: [Field; 4]) -> Field {
    Poseidon2::hash([QUAD_DOMAIN, enc[0], enc[1], enc[2], enc[3]], 5)
}
pub fn leaf_salt(salt: Field, index: u32) -> Field { Poseidon2::hash([SALT_DOMAIN, salt, index as Field], 3) }
pub fn leaf(q: Field, salt: Field, index: u32) -> Field { Poseidon2::hash([LEAF_DOMAIN, q, leaf_salt(salt, index)], 3) }

/// Minimal tree: a larger compiled capacity never changes an issued root.
/// Padding encodings and supplied salts are canonical zero outside `count`.
pub fn credential_root<let N: u32>(quads: [[TermCell; 4]; N], salts: [Field; N], salt: Field, count: u32) -> Field {
    let (root, _) = credential_root_and_content(quads, salts, salt, count);
    root
}

// MRK-35 uses the very same ordered hashes as the signed tree.
// Fold only occupied leaves so that different slot capacities compare equally.
pub(crate) fn credential_root_and_content<let N: u32>(
    quads: [[TermCell; 4]; N], salts: [Field; N], salt: Field, count: u32,
) -> (Field, Field) {
    std::static_assert((N > 0) & ((N & (N - 1)) == 0), "power-of-two credential capacity");
    assert((count > 0) & (count <= N), "wrong count");
    let mut row: [Field; N] = [0; N];
    let mut previous: (Field, Field) = (0, 0);
    for i in 0..N {
        let mut value: Field = 0;
        if i < count {
            let quad = quads[i];
            for j in 0..4 { assert(quad[j].bound(), "wrong count"); }
            assert((quad[0].kind() == KIND_IRI) | (quad[0].kind() == KIND_BLANK_NODE), "subject kind");
            assert(quad[1].kind() == KIND_IRI, "predicate kind");
            assert(quad[2].kind() > 0, "object kind");
            assert(quad[3].kind() < KIND_LITERAL, "graph kind");
            let q = quad_hash([quad[0].enc(), quad[1].enc(), quad[2].enc(), quad[3].enc()]);
            let halves = std::field::bn254::decompose(q);
            if i > 0 { assert_halves_increase(previous, halves); }
            previous = halves;
            assert(salts[i] == leaf_salt(salt, i), "leaf salt not derived from tree salt");
            value = leaf(q, salt, i);
        } else {
            for j in 0..4 { quads[i][j].assert_padding(); }
            assert(salts[i] == 0, "non-zero padding");
        }
        row[i] = value;
    }
    let mut result = row[0];
    let mut depth: u32 = 0;
    for bit in 0..32 { if (N >> bit) > 1 { depth = depth + 1; } }
    for level in 0..depth {
        let width = N >> level;
        for i in 0..width / 2 {
            row[i] = Poseidon2::hash([NODE_DOMAIN, row[2 * i], row[2 * i + 1]], 3);
        }
        let covered = 1 << (level + 1);
        if (count > covered / 2) & (count <= covered) { result = row[0]; }
    }
    (result, crate::credential_content::digest(quads, count))
}

/// Both configuration halves are range-constrained by their u128 types.
pub fn signed_message(salt: Field, count: u32, root: Field, config: [u128; 2], metadata: Field) -> Field {
    Poseidon2::hash([MESSAGE_DOMAIN, SUITE_ID, salt, count as Field, root, config[0] as Field, config[1] as Field, metadata], 8)
}

/// The same message under another suite identifier (hash-based member).
pub fn signed_message_for_suite(suite: Field, salt: Field, count: u32, root: Field, config: [u128; 2], metadata: Field) -> Field {
    Poseidon2::hash([MESSAGE_DOMAIN, suite, salt, count as Field, root, config[0] as Field, config[1] as Field, metadata], 8)
}

/// Revealed mode releases only the salted signed message. Configuration is an
/// agreed public input; salt, terms, count, root and signature remain private.
pub(crate) fn tree_message<let N: u32>(quads: [[TermCell; 4]; N], salts: [Field; N], salt: Field, count: u32, config: [u128; 2], metadata: Field) -> Field {
    signed_message(salt, count, credential_root(quads, salts, salt, count), config, metadata)
}

/// Hidden mode returns nothing. The caller exposes the issuer public key and
/// agreed configuration, and keeps message and all credential material private.
pub(crate) fn check_credential_signature<let N: u32>(quads: [[TermCell; 4]; N], salts: [Field; N], salt: Field, count: u32, config: [u128; 2],
    pk: Point, r: Point, s: Field, e: Field, e_k: Field, metadata: Field) {
    let message = tree_message(quads, salts, salt, count, config, metadata);
    verify(pk, r, s, e, e_k, message);
}

// Public credential entry points authenticate the envelope metadata as well.
pub use crate::suite_metadata::{open_credential_hidden, open_credential_revealed, open_bounded_credential_hidden, open_bounded_credential_revealed, open_credential_hidden_from_quads, open_credential_revealed_from_quads, open_bounded_credential_mixed_hidden, open_bounded_credential_mixed_revealed, open_digest_credential_hidden, open_digest_credential_revealed};
