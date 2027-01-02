//! Hidden-operand numeric FILTER over committed `xsd:integer` literals.
//!
//! The encoding gap this circuit closes: `sparq_zk::encode` commits a
//! literal as `Enc = h2(TYPE_CODE_LITERAL, h_s(token))` with
//! `h_s = blake3` over the canonical N-Triples token -- a STRING hash, so a
//! committed numeric value has no field-arithmetic binding. To prove a
//! predicate about the hidden value we re-derive the binding in-circuit for
//! exactly one short token: witness the digit bytes, rebuild the canonical
//! token `"<digits>"^^<http://www.w3.org/2001/XMLSchema#integer>`, hash it with
//! `blake3` (a measured, deliberate exception to the "never hash strings
//! in-circuit" house rule), truncate the digest to the low 31 bytes big-endian
//! (mirroring `sparq_zk::field::field_from_hash_bytes`), and assert
//! `h2(2, digest_field) == operand_enc`.
//!
//! The digit count `D` is known at compile time, so the program names how many
//! digits the operand has. Canonical non-negative `xsd:integer` only: no sign, no
//! leading zeros, D <= 20 with checked u64 accumulation. `blake3_literal` opens
//! integers of a hidden length and with a sign.

use crate::hashes::{h2, TYPE_CODE_LITERAL};

/// Comparison operator selector (public input).
pub global OP_LT: u32 = 0;
pub global OP_LE: u32 = 1;
pub global OP_GT: u32 = 2;
pub global OP_GE: u32 = 3;
pub global OP_EQ: u32 = 4;
pub global OP_NE: u32 = 5;

/// The end of the token of an integer, behind its second quote.
pub(crate) global INTEGER_SUFFIX: [u8; 44] =
    "^^<http://www.w3.org/2001/XMLSchema#integer>".as_bytes();

/// The encoding of the integer with the given digits.
fn encoding<let D: u32>(digits: [u8; D]) -> Field {
    let mut token: [u8; D + 46] = [0; D + 46];
    token[0] = 34; // '"'
    for i in 0..D {
        token[i + 1] = digits[i];
    }
    token[D + 1] = 34; // '"'
    for i in 0..44 {
        token[D + 2 + i] = INTEGER_SUFFIX[i];
    }
    let digest: [u8; 32] = std::hash::blake3(token);

    // sparq_zk::field::field_from_hash_bytes: big-endian over the low 31
    // bytes (digest[1..32]) -- truncation, not reduction (248 bits < modulus).
    let mut hs: Field = 0;
    for i in 1..32 {
        hs = hs * 256 + (digest[i] as Field);
    }
    h2(TYPE_CODE_LITERAL, hs)
}

/// `digits` are those of the committed integer `operand_enc`, and `expected` is the verdict of
/// `integer <op> bound`. Compiled programs that are pinned contain this relation.
pub fn filter_int_check<let D: u32>(
    operand_enc: Field,
    op: u32,
    bound: u64,
    expected: bool,
    digits: [u8; D],
) {
    std::static_assert(D >= 1, "at least one digit");
    // [GPT-6] Twenty digits cover u64::MAX; checked accumulation rejects overflow.
    std::static_assert(D <= 20, "at most twenty decimal digits");
    assert(op <= OP_NE, "unknown comparison operator");

    // Canonical digit string: ASCII digits, no leading zero (unless D == 1).
    for i in 0..D {
        assert((digits[i] >= 48) & (digits[i] <= 57), "not a decimal digit");
    }
    if D > 1 {
        // comptime condition -- folded per member.
        assert(digits[0] != 48, "non-canonical leading zero");
    }

    // The numeric value.
    let mut value: u64 = 0;
    for i in 0..D {
        value = value * 10 + ((digits[i] - 48) as u64);
    }

    // Rebuild the canonical N-Triples token '"' + digits + '"' + INTEGER_SUFFIX and
    // re-derive the encoding.
    assert_eq(encoding(digits), operand_enc, "operand encoding mismatch");

    // The comparison verdict. All comparisons are evaluated unconditionally
    // (flatten_cfg pays both arms anyway; noir-optimisation S13).
    let lt = value < bound;
    let eq = value == bound;
    let result = if op == OP_LT {
        lt
    } else if op == OP_LE {
        lt | eq
    } else if op == OP_GT {
        !lt & !eq
    } else if op == OP_GE {
        !lt
    } else if op == OP_EQ {
        eq
    } else {
        !eq
    };
    assert_eq(result, expected, "filter verdict mismatch");
}
