//! Comparisons for checked numeric keys in fixed-size parameter lists.
//! Binary32 keys carry their exact widened binary64 value.
use crate::expr_compare::relation;
use crate::expr_arith::{powers_of_two, small_word};
use crate::expr_core::{Lane, truth, SCALE};
use crate::ops_closed_numeric::{OFFSET, PREFIX};
use crate::suite_constants::{DT_FLOAT, DT_DOUBLE};
use crate::table::TermCell;
use crate::term::{bounded_lt, less_hint};

pub(crate) fn nan(c: TermCell) -> bool {
    (c.key_class == 0x7f) & ((c.dt == DT_FLOAT) | (c.dt == DT_DOUBLE))
}

global POWERS: [Field; 126] = comptime { powers_of_two::<126>(0) };

// An IEEE number as its comparison word orders it: its sign, its exponent, and
// its fraction in units of its own format.
pub(crate) struct Parts {
    pub(crate) negative: bool,
    pub(crate) exponent: Field,
    pub(crate) half: Field,
    pub(crate) odd: bool,
}

// The sign of an exact number, and the parts of an IEEE number.
pub(crate) unconstrained fn split(exact: TermCell, ieee: TermCell) -> (bool, Parts) {
    let word = ieee_word(ieee) as u64;
    let unit = last_place(ieee);
    let negative = word < 0x8000000000000000;
    let size = if negative { 0x7fffffffffffffff - word } else { word - 0x8000000000000000 };
    let fraction = (size & 0xfffffffffffff) / unit as u64;
    let parts = Parts { negative, exponent: (size >> 52) as Field, half: (fraction / 2) as Field, odd: fraction % 2 == 1 };
    (less_hint(exact.key - PREFIX, OFFSET), parts)
}

fn ieee_word(cell: TermCell) -> Field {
    (cell.key - PREFIX * 2) / 0x100000000000000000000000000000000000000000000
}

// The last place of the format in a binary64 fraction.
fn last_place(cell: TermCell) -> Field { if cell.dt == DT_FLOAT { 0x20000000 } else { 1 } }

// Whether both are equal, and whether the exact number is less than the other.
// Class 1 stores |decimal| * 10^18 in at most 239 bits. To compare
// after promotion, locate this integer in the IEEE rounding interval.
// Both endpoints are included exactly when the significand is even.
pub(crate) fn mixed(exact: TermCell, ieee: TermCell) -> (bool, bool) {
    // Safety: the check accepts one sign and one split.
    let (neg, y) = unsafe { split(exact, ieee) };
    checked_mixed(exact, ieee, neg, y)
}

pub(crate) fn checked_mixed(exact: TermCell, ieee: TermCell, neg: bool, y: Parts) -> (bool, bool) {
    let payload = exact.key - PREFIX;
    // The range fits only one sign, because a negative number is not zero.
    let mag = if neg { OFFSET - payload } else { payload - OFFSET };
    (mag - neg as Field).assert_max_bit_size::<239>();
    let single = ieee.dt == DT_FLOAT;
    let unit = last_place(ieee);
    let word = ieee_word(ieee);
    // These ranges leave one split of the word.
    y.exponent.assert_max_bit_size::<11>();
    y.half.assert_max_bit_size::<51>();
    let fraction = unit * (2 * y.half + y.odd as Field);
    fraction.assert_max_bit_size::<52>();
    let size = y.exponent * 0x10000000000000 + fraction;
    assert(word == if y.negative { 0x7fffffffffffffff - size } else { 0x8000000000000000 + size }, "IEEE key");
    let mantissa = 0x10000000000000 + fraction;
    // The spacing below a power of two is half that above it.
    let below = if fraction == 0 { unit } else { unit * 2 };
    let lower = (mantissa * 4 - below) * SCALE;
    let upper = (mantissa * 4 + unit * 2) * SCALE;
    // Nonzero exact keys lie between 2^-60 and 2^180. In this range
    // each scaled endpoint is below 2^241. On a right shift, saturate
    // the opposite side above both endpoints before multiplying instead.
    let small = bounded_lt::<11>(y.exponent, 963);
    let large = bounded_lt::<11>(1202, y.exponent);
    let e = if small | large { 1077 } else { y.exponent };
    let right = bounded_lt::<11>(e, 1077);
    let factor = POWERS[small_word(if right { 1077 - e } else { e - 1077 })];
    let limit: Field = 0x100000000000000000000000000000;
    let n = if right { (if bounded_lt::<240>(mag, limit) { mag } else { limit }) * factor } else { mag };
    let d = if right { 1 } else { factor };
    // Overflow to binary32 infinity rounds at 2^128 - 2^103.
    let overflow: Field = 0xffffff80000000000000000000000000 * SCALE;
    let infinite = single & (size == 0x7ff0000000000000);
    let zero = mag == 0;
    let lt = bounded_lt::<250>(n, if infinite { overflow } else { lower * d + y.odd as Field });
    let gt = bounded_lt::<250>(upper * d, n + y.odd as Field);
    let gt = if zero | small | large { !zero & small } else { gt };
    let lt = if zero { size != 0 } else if infinite { lt } else if small | large { large } else { lt };
    let same = !lt & !gt & (neg == y.negative);
    let less = if neg != y.negative { neg } else if neg { gt } else { lt };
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
