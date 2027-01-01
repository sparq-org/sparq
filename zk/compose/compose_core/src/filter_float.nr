//! `xsd:double` FILTER comparison building block over `sparq_ieee754`.
//!
//! `filter_f64_check` compares raw bits that nothing ties to a committed literal: a
//! building block. `filter_f64_composable_check` reads whole numbers of up to 15 digits.
//! Every other spelling of a double, such as `1.5E3`, `0.1` or `-INF`, is read by
//! `double_literal`.
//!
//! IEEE semantics note (sparql-formal-semantics / xpath F&O): SPARQL numeric
//! comparison over doubles follows IEEE 754 -- NaN is unordered against
//! everything (all of lt/le/gt/ge/eq false, ne true), which is exactly the
//! `sparq_ieee754` predicate contract (deliberately NOT std::cmp::Ord; see
//! noir-circuit-patterns "Standard library traits").

use crate::filter_int::{OP_EQ, OP_GE, OP_GT, OP_LE, OP_LT, OP_NE};
use crate::hashes::{h2, TYPE_CODE_LITERAL};
use sparq_ieee754::f64;

/// Compose the float predicate verdict over two f64 values under the public
/// operator selector. Shared by [`filter_f64_check`] (raw bits) and
/// [`filter_f64_composable_check`] (operand-bound). All six predicates are
/// evaluated unconditionally -- gate count must not depend on secret values
/// (constant-shape rule; noir-circuit-patterns "Filters").
pub(crate) fn f64_verdict(a: f64, b: f64, op: u32) -> bool {
    if op == OP_LT {
        a.lt(b)
    } else if op == OP_LE {
        a.le(b)
    } else if op == OP_GT {
        a.gt(b)
    } else if op == OP_GE {
        a.ge(b)
    } else if op == OP_EQ {
        a.eq(b)
    } else {
        a.ne(b)
    }
}

/// [OPUS-4.8] sq-q7e + sq-tat: MANIFEST-COMPOSABLE hidden-operand `xsd:double`
/// FILTER over the INTEGER-VALUED double fragment.
///
/// # What this makes composable (and why it is sound)
/// `filter_f64_check` (below) is a raw-bits BUILDING BLOCK: its `a_bits` is
/// prover-free, so it could not be assembled into a manifest without letting a
/// prover pick any `a_bits` (a soundness hole). This relation closes that by
/// binding the hidden operand to the COMMITTED literal exactly as `filter_int`
/// does, then deriving the IEEE bits FROM the bound value rather than trusting a
/// free `a_bits`:
///
/// 1. **Operand binding (same mechanism as `filter_int`).** Witness the canonical
///    decimal digits of the value; rebuild the canonical N-Triples token
///    `"<digits>"^^<http://www.w3.org/2001/XMLSchema#double>`, blake3-hash it
///    (blackbox, one compression for short tokens), truncate to the low 31 bytes
///    big-endian (mirroring `sparq_zk::field::field_from_hash_bytes`), and assert
///    `h2(LITERAL, hs) == operand_enc`. So `operand_enc` (the scan-proof anchor)
///    pins the EXACT committed literal -- a prover cannot substitute a different
///    value than the scan disclosed (the `binding_consistency` edge).
/// 2. **Sound bits derivation (no free `a_bits`).** The value is recovered from
///    the SAME digits (`value = sum digit*10^i`), and the IEEE-754 double bit
///    pattern is `f64::from(value)` -- the in-circuit integer->double conversion
///    (`sparq_ieee754`'s `From<u64>`, round-to-nearest-even, exact for the
///    integer fragment `value <= 2^53`). There is NO independent `a_bits` witness
///    the prover could lie with: the bits are a CONSTRAINED function of the bound
///    operand. This is the key difference from the raw building block.
/// 3. **IEEE comparison.** Compare `f64::from(value)` against the public `b_bits`
///    under `op`, assert the public `expected` (IEEE/NaN-correct via
///    `sparq_ieee754`; `b_bits` is the FILTER's constant double, NaN-handled by
///    the predicate contract).
///
/// # Scope
/// Whole numbers in plain decimal digits (`"42"`, `"1000"`), where decimal->f64 is the
/// exact, constrained `f64::from(u64)` path. The digit-only token has no place for `.`,
/// `E` or a sign, so another spelling is unprovable by this member rather than silently
/// mis-bound. `double_literal::filter_double_check` takes every spelling.
///
/// `D` is the value's decimal digit count (a circuit-family parameter, the blake3
/// blackbox needs a comptime token length -- mirrors `filter_int_d{D}`). `D <= 15`
/// keeps `value <= 10^15 - 1 < 2^53`, so `f64::from` is EXACT (no rounding) over
/// the whole member.
pub fn filter_f64_composable_check<let D: u32>(
    operand_enc: Field,
    op: u32,
    b_bits: u64,
    expected: bool,
    digits: [u8; D],
) {
    std::static_assert(D >= 1, "at least one digit");
    // value <= 10^15 - 1 < 2^53 => f64::from(value) is EXACT (no rounding), so the
    // integer-valued-double fragment is fully sound for this member.
    std::static_assert(D <= 15, "integer-valued double fragment: value must be exact in f64 (< 2^53)");
    assert(op <= OP_NE, "unknown comparison operator");

    // Canonical decimal digits: ASCII, no leading zero unless D == 1. This also
    // RESTRICTS the composable fragment to plain integer-valued doubles: a token
    // with '.', 'E'/'e', or '-' is not buildable here, so the general fractional/
    // scientific fragment is out of this member (and unprovable, not mis-bound).
    for i in 0..D {
        assert((digits[i] >= 48) & (digits[i] <= 57), "not a decimal digit");
    }
    if D > 1 {
        assert(digits[0] != 48, "non-canonical leading zero");
    }

    // The numeric value (u64; D <= 15 keeps it < 2^53).
    let mut value: u64 = 0;
    for i in 0..D {
        value = value * 10 + ((digits[i] - 48) as u64);
    }

    // (1) Operand binding: rebuild the canonical N-Triples token and re-derive the
    // encoding -- identical mechanism to `filter_int`, but with the xsd:double
    // datatype IRI. Token: '"' + digits + '"' + "^^<...#double>".
    let suffix: [u8; 43] = "^^<http://www.w3.org/2001/XMLSchema#double>".as_bytes();
    let mut token: [u8; D + 45] = [0; D + 45];
    token[0] = 34; // '"'
    for i in 0..D {
        token[i + 1] = digits[i];
    }
    token[D + 1] = 34; // '"'
    for i in 0..43 {
        token[D + 2 + i] = suffix[i];
    }
    let digest: [u8; 32] = std::hash::blake3(token);
    // Big-endian over the low 31 bytes (digest[1..32]) -- mirrors
    // `sparq_zk::field::field_from_hash_bytes` (truncation, 248 bits < modulus).
    let mut hs: Field = 0;
    for i in 1..32 {
        hs = hs * 256 + (digest[i] as Field);
    }
    assert_eq(h2(TYPE_CODE_LITERAL, hs), operand_enc, "operand encoding mismatch");

    // (2) Sound bits: derive the IEEE double FROM the bound value (no free a_bits).
    let a: f64 = f64::from(value);
    let b = f64::new(b_bits);

    // (3) The IEEE comparison verdict.
    let result = f64_verdict(a, b, op);
    assert_eq(result, expected, "float filter verdict mismatch");
}

/// Compare two f64 bit patterns under the public operator selector and
/// assert the public verdict.
pub fn filter_f64_check(a_bits: u64, b_bits: u64, op: u32, expected: bool) {
    assert(op <= OP_NE, "unknown comparison operator");
    let a = f64::new(a_bits);
    let b = f64::new(b_bits);
    let result = f64_verdict(a, b, op);
    assert_eq(result, expected, "float filter verdict mismatch");
}
