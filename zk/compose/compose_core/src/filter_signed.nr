//! [OPUS-4.8] sq-1q9h: hidden-operand numeric FILTER over committed SIGNED
//! `xsd:integer` and `xsd:decimal` literals -- extends `filter_int` (canonical
//! NON-negative `xsd:integer` only) to the negative-integer and decimal
//! fragments that real credential FILTER queries need (negative coordinates,
//! decimal amounts).
//!
//! # Same soundness anchor as `filter_int`
//! `sparq_zk::encode` commits a literal as `Enc = h2(LITERAL, h_s(token))` with
//! `h_s = blake3` over the canonical N-Triples token. oxrdf's
//! `Literal::to_string()` passes the lexical form through VERBATIM (it does NOT
//! re-canonicalise), so the committed token is `"<lexical>"^^<datatype>` with
//! `<lexical>` exactly the bytes that were ingested. These relations re-derive
//! that binding in-circuit: witness the lexical bytes (a sign flag + magnitude
//! digits, plus a fractional part for decimals), rebuild the EXACT token,
//! blake3-hash it (`short_literal`, one compression -- the same deliberate
//! exception `filter_int` documents), truncate to the low 31 bytes
//! big-endian (mirroring `sparq_zk::field::field_from_hash_bytes`), and assert
//! `h2(LITERAL, hs) == operand_enc`. So `operand_enc` (the scan-proof anchor)
//! pins the EXACT committed literal, and the compared numeric value is a
//! CONSTRAINED function of the SAME witnessed bytes -- no free value the prover
//! could lie with. This is the `binding_consistency` edge, identical mechanism
//! to `filter_int`.
//!
//! # Why two relations, not signed `i64`
//! Noir's `Field` is unsigned; mixing sign into a single magnitude+flag pair and
//! doing sign-aware comparison over `u64` magnitudes keeps every assertion in the
//! native range-checked integer domain (no wrap, no signed-cast pitfalls;
//! noir-circuit-patterns "Standard library traits"). All comparison arms are
//! evaluated unconditionally so the gate count never depends on a secret value
//! (constant-shape rule).
//!
//! # Scope (HONEST deferral)
//! - `filter_signed_int_check`: the full `xsd:integer` fragment in the magnitude
//!   range of `MD <= 17` magnitude digits, whose token fits one block of BLAKE3,
//!   with an optional leading `-`. Canonical-form discipline (no leading zero unless the magnitude
//!   is `0`; `-0` rejected) mirrors `filter_int`.
//! - `filter_decimal_check`: the `xsd:decimal` fragment with `ID` integer digits
//!   and a comptime `FD` fraction digits, fixed-point compared at `FD` decimal
//!   places against a host-prescaled `bound` (sign + `bound_scaled = round(|v| *
//!   10^FD)`). The general `xsd:double` fractional/scientific/rounded fragment
//!   (needing an in-circuit decimal->IEEE round-to-nearest-even parser over an
//!   arbitrary lexical form) remains DEFERRED -- see the README "sparq-zk API
//!   gaps" and follow-up bead sq-7lrq; the integer-valued double fragment is
//!   already covered by `filter_float::filter_f64_composable_check`.

use crate::filter_int::{INTEGER_SUFFIX, OP_EQ, OP_GE, OP_GT, OP_LE, OP_LT, OP_NE};
use crate::short_literal::number_encoding;

/// Sign-aware comparison verdict over two `(neg, magnitude)` operands at a
/// common scale (the caller scales decimals to a shared fixed point first).
/// `(true, 0)` is normalised to `(false, 0)` by the callers (no `-0`), so the
/// zero comparison is unambiguous. Returns the public verdict for `op`.
///
/// Numeric order: a negative is always `<` a non-negative; among negatives the
/// LARGER magnitude is the SMALLER value; among non-negatives the larger
/// magnitude is the larger value. All six predicates evaluated unconditionally.
// [OPUS-5] sq-rsd3v.3 (#2946): `pub(crate)` so the N3 `math:` comparison gadget
// (`crate::n3`) reuses this verdict VERBATIM rather than restating the signed
// order -- design record sec 4.3 ("reuse the EXISTING filter_int / filter_signed /
// decimal comparison circuits verbatim"). Behaviour unchanged.
pub(crate) fn signed_verdict(v_neg: bool, v_mag: u64, b_neg: bool, b_mag: u64, op: u32) -> bool {
    // lt := value < bound, eq := value == bound, over the signed order.
    let eq = (v_neg == b_neg) & (v_mag == b_mag);
    let lt = if v_neg & !b_neg {
        // negative < non-negative (covers -k < 0 and -k < +m)
        true
    } else if !v_neg & b_neg {
        // non-negative is never < a negative
        false
    } else if v_neg & b_neg {
        // both negative: -a < -b  <=>  a > b
        v_mag > b_mag
    } else {
        // both non-negative
        v_mag < b_mag
    };

    if op == OP_LT {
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
    }
}

/// Decode a witnessed signed `xsd:integer` operand and RE-DERIVE its term
/// encoding: check the magnitude digits are canonical, reconstruct the
/// magnitude, reject `-0`, and rebuild the canonical N-Triples token. Returns
/// `(encoding, neg, magnitude)` with `-0` normalised to `(false, 0)`, which is
/// what [`signed_verdict`] consumes.
///
/// The encoding is what makes the returned value TRUSTWORTHY: because the
/// digits are canonical, the term encoding determines the numeric value
/// uniquely and vice versa, so a prover can neither read one encoding as two
/// values nor emit a second encoding for one value. The CALLER asserts the
/// encoding matches the operand it claims to be -- unconditionally in the
/// FILTER lane ([`filter_signed_int_check`]), under a mask in the N3 builtin
/// gadget (`crate::n3`), whose operand slots are live only for a builtin atom.
///
/// Extracted from [`filter_signed_int_check`] so both lanes bind operands
/// through the SAME code path -- one implementation, no drift. The assert ORDER
/// is preserved exactly (digits, leading zero, `-0`, then the caller's binding)
/// so each `should_fail_with` test still pins the clause it names.
///
/// Note the canonical-digit asserts constrain only the WITNESS, never the
/// claimed operand, so they are safe to run unmasked; a caller that leaves an
/// operand slot unused must still supply canonical padding digits.
// [OPUS-5] sq-rsd3v.3 (#2946): extraction only -- no behaviour change.
pub(crate) fn signed_int_encoding<let MD: u32>(
    neg: bool,
    mag_digits: [u8; MD],
) -> (Field, bool, u64) {
    std::static_assert(MD >= 1, "at least one magnitude digit");
    std::static_assert(MD <= 17, "the token must fit one block, and the magnitude u64");

    // Canonical magnitude digits: ASCII, no leading zero unless MD == 1.
    for i in 0..MD {
        assert((mag_digits[i] >= 48) & (mag_digits[i] <= 57), "not a decimal digit");
    }
    if MD > 1 {
        assert(mag_digits[0] != 48, "non-canonical leading zero");
    }

    // The magnitude value.
    let mut mag: u64 = 0;
    for i in 0..MD {
        mag = mag * 10 + ((mag_digits[i] - 48) as u64);
    }
    // No "-0": a negative sign on a zero magnitude is not a canonical xsd:integer
    // lexical form (and would be a second encoding of 0).
    if neg {
        assert(mag != 0, "negative zero is not canonical");
    }

    // Rebuild the canonical token, with a '-' before the digits if `neg`.
    let enc = number_encoding(neg as Field, mag_digits, INTEGER_SUFFIX);
    (enc, neg, mag)
}

/// Hidden-operand FILTER over a committed SIGNED `xsd:integer`.
///
/// Witness layout: `neg` is the sign flag (a `-` is prepended iff `neg`), and
/// `mag_digits` are the `MD` decimal digits of the MAGNITUDE (canonical: no
/// leading zero unless the magnitude is exactly `0`, and `-0` is rejected). The
/// rebuilt lexical form is `"-<digits>"` when `neg` else `"<digits>"`.
///
/// `bound` is supplied as a `(bound_neg, bound)` magnitude pair (the FILTER's
/// constant, sign-split by the host). `MD` is a circuit-family parameter (the
/// token needs a length known at compile time -- mirrors `filter_int_d{D}`);
/// `MD <= 17` keeps the token in one block and the magnitude in `u64`.
pub fn filter_signed_int_check<let MD: u32>(
    operand_enc: Field,
    op: u32,
    bound_neg: bool,
    bound: u64,
    expected: bool,
    neg: bool,
    mag_digits: [u8; MD],
) {
    assert(op <= OP_NE, "unknown comparison operator");

    // Canonical-digit checks, magnitude decode and `-0` rejection -- shared
    // verbatim with the N3 `math:` gadgets.
    let (enc, v_neg, mag) = signed_int_encoding(neg, mag_digits);
    assert_eq(enc, operand_enc, "operand encoding mismatch");

    let result = signed_verdict(v_neg, mag, bound_neg & (bound != 0), bound, op);
    assert_eq(result, expected, "filter verdict mismatch");
}

/// Hidden-operand FILTER over a committed `xsd:decimal`, compared at a fixed
/// `FD`-place scale.
///
/// Witness layout: `neg` is the sign flag; `int_digits` are the `ID` integer
/// digits (canonical: no leading zero unless the integer part is `0`); and
/// `frac_digits` are EXACTLY `FD` fraction digits. The rebuilt lexical form is
/// `[-]?<int_digits>.<frac_digits>` (a decimal with a point and `FD` fraction
/// places -- the member's fixed lexical shape). The scaled magnitude is
/// `|v| * 10^FD = int_part * 10^FD + frac_part`, compared against the host-
/// prescaled `bound_scaled = round(|bound| * 10^FD)` under the same sign rules.
///
/// `ID` / `FD` are circuit-family parameters (the token needs a
/// length known at compile time). The combined precision must fit `u64`:
/// `ID + FD <= 16`, which also keeps the token in one block.
pub fn filter_decimal_check<let ID: u32, let FD: u32>(
    operand_enc: Field,
    op: u32,
    bound_neg: bool,
    bound_scaled: u64,
    expected: bool,
    neg: bool,
    int_digits: [u8; ID],
    frac_digits: [u8; FD],
) {
    std::static_assert(ID >= 1, "at least one integer digit");
    std::static_assert(FD >= 1, "at least one fraction digit");
    std::static_assert(ID + FD <= 16, "the token must fit one block, and the magnitude u64");
    assert(op <= OP_NE, "unknown comparison operator");

    // Canonical integer digits: ASCII, no leading zero unless ID == 1.
    for i in 0..ID {
        assert((int_digits[i] >= 48) & (int_digits[i] <= 57), "not a decimal digit");
    }
    if ID > 1 {
        assert(int_digits[0] != 48, "non-canonical leading zero");
    }
    // Fraction digits: ASCII decimal (a trailing zero IS canonical for decimals,
    // e.g. "3.0" -- so no no-trailing-zero rule here; the member's FD fixes the
    // fraction width and the binding pins the exact bytes).
    for i in 0..FD {
        assert((frac_digits[i] >= 48) & (frac_digits[i] <= 57), "not a decimal digit");
    }

    // The scaled magnitude: |v| * 10^FD.
    let mut int_part: u64 = 0;
    for i in 0..ID {
        int_part = int_part * 10 + ((int_digits[i] - 48) as u64);
    }
    let mut scale: u64 = 1;
    for _ in 0..FD {
        scale = scale * 10;
    }
    let mut frac_part: u64 = 0;
    for i in 0..FD {
        frac_part = frac_part * 10 + ((frac_digits[i] - 48) as u64);
    }
    let mag_scaled = int_part * scale + frac_part;
    // No "-0.0...0": a negative sign on a zero magnitude is not canonical.
    if neg {
        assert(mag_scaled != 0, "negative zero is not canonical");
    }

    // Operand binding: rebuild the text '[-]?<int>.<frac>' and the token around it.
    let mut text: [u8; ID + 1 + FD] = [46; ID + 1 + FD]; // '.' between the digits
    for i in 0..ID {
        text[i] = int_digits[i];
    }
    for i in 0..FD {
        text[ID + 1 + i] = frac_digits[i];
    }
    let suffix: [u8; 44] = "^^<http://www.w3.org/2001/XMLSchema#decimal>".as_bytes();
    assert_eq(
        number_encoding(neg as Field, text, suffix),
        operand_enc,
        "operand encoding mismatch",
    );

    let result = signed_verdict(
        neg,
        mag_scaled,
        bound_neg & (bound_scaled != 0),
        bound_scaled,
        op,
    );
    assert_eq(result, expected, "filter verdict mismatch");
}
