//! The order of numbers with a sign, for the calculations of N3 rules (`n3`) and the signed
//! integers of a result (`result_signed_integer`).
//!
//! Noir's `Field` is unsigned. A sign flag beside a `u64` magnitude keeps every comparison in
//! the native range-checked integers: no wrap, and no cast of a signed number. All arms are
//! evaluated unconditionally, so the gate count never depends on a secret value.

use crate::filter_int::{OP_EQ, OP_GE, OP_GT, OP_LE, OP_LT};

/// Sign-aware comparison verdict over two `(neg, magnitude)` operands at a
/// common scale (the caller scales decimals to a shared fixed point first).
/// `(true, 0)` is normalised to `(false, 0)` by the callers (no `-0`), so the
/// zero comparison is unambiguous. Returns the public verdict for `op`.
///
/// Numeric order: a negative is always `<` a non-negative; among negatives the
/// LARGER magnitude is the SMALLER value; among non-negatives the larger
/// magnitude is the larger value. All six predicates evaluated unconditionally.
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
