//! Comparisons for checked numeric keys in fixed-size parameter lists.
//! Binary32 keys carry their exact widened binary64 value.
use crate::expr_compare::relation;
use crate::expr_core::{Lane, truth, SCALE};
use crate::ops_closed_numeric::{OFFSET, PREFIX};
use crate::suite_constants::{DT_FLOAT, DT_DOUBLE};
use crate::table::TermCell;
use crate::term::bounded_lt;

pub(crate) fn nan(c: TermCell) -> bool {
    (c.key_class == 0x7f) & ((c.dt == DT_FLOAT) | (c.dt == DT_DOUBLE))
}

// Class 1 stores |decimal| * 10^18 in at most 240 bits. To compare
// after promotion, locate this integer in the IEEE rounding interval.
// Both endpoints are included exactly when the significand is even.
fn mixed(exact: TermCell, ieee: TermCell) -> (bool, bool) {
    let payload = exact.key - PREFIX;
    payload.assert_max_bit_size::<240>();
    let neg = bounded_lt::<240>(payload, OFFSET);
    let mag = if neg { OFFSET - payload } else { payload - OFFSET };
    let word = crate::ops_core_expr::temporal_payload_for_class(ieee.key, 2) as u64;
    let sign = (word >> 63) == 0;
    let bits = if sign { !word } else { word ^ 0x8000000000000000 };
    let absolute = bits & 0x7fffffffffffffff;
    let exponent = (absolute >> 52) as u32;
    let single = ieee.dt == DT_FLOAT;
    let mantissa = (absolute & 0xfffffffffffff) | 0x10000000000000;
    let step: u64 = if single { 1 << 29 } else { 1 };
    // The spacing below a power of two is half that above it.
    let below = if mantissa == 0x10000000000000 { step } else { step * 2 };
    let lower = (mantissa * 4 - below) as Field * SCALE;
    let upper = (mantissa * 4 + step * 2) as Field * SCALE;
    let even = (mantissa & step) == 0;
    // Nonzero exact keys lie between 2^-60 and 2^180. In this range
    // each scaled endpoint is below 2^241. On a right shift, saturate
    // the opposite side above both endpoints before multiplying instead.
    let e = if (exponent >= 963) & (exponent <= 1202) { exponent } else { 1077 };
    let right = e < 1077;
    let shift = if right { 1077 - e } else { e - 1077 };
    let factor = (1_u128 << (shift as u128)) as Field;
    let limit: Field = 0x100000000000000000000000000000;
    let n = if right { (if bounded_lt::<240>(mag, limit) { mag } else { limit }) * factor } else { mag };
    let d = if right { 1 } else { factor };
    let mut lt = bounded_lt::<250>(n, lower * d) | (!even & (n == lower * d));
    let mut gt = bounded_lt::<250>(upper * d, n) | (!even & (n == upper * d));
    if (mag == 0) | (exponent < 963) | (exponent > 1202) {
        gt = (mag != 0) & (exponent < 963);
        lt = ((mag == 0) & (absolute != 0)) | (exponent > 1202);
        // Overflow to binary32 infinity rounds at 2^128 - 2^103.
        let overflow: Field = 0xffffff80000000000000000000000000 * SCALE;
        if single & (absolute == 0x7ff0000000000000) { lt = bounded_lt::<240>(mag, overflow); }
    }
    let same = !lt & !gt & (neg == sign);
    let less = if neg != sign { neg } else if neg { gt } else { lt };
    (same, less)
}

pub(crate) fn compare(a: TermCell, b: TermCell, op: u8) -> (Lane<bool>, bool) {
    if nan(a) | nan(b) { truth(false, false) }
    else if a.key_class == b.key_class {
        let eq = a.key == b.key;
        // A checked key has 31 bytes.
        let lt = bounded_lt::<248>(a.key, b.key);
        truth(relation(eq, lt, !eq & !lt, op), false)
    } else {
        let reverse = a.key_class == 2;
        let (eq, lt) = mixed(if reverse { b } else { a }, if reverse { a } else { b });
        let gt = !eq & !lt;
        truth(relation(eq, if reverse { gt } else { lt }, if reverse { lt } else { gt }, op), false)
    }
}
