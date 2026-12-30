//! Values as field words, in the order of their first different word. A value is
//! read into its words once, so a comparison of two values costs a few gates.
//!
//! W words hold a text of up to 31 * W bytes, or a number with up to
//! 72 * (W / 2) digits on each side of its point. Two operands use the same W.
use crate::ops_calendar::Moment;
use crate::term::bounded_lt;
use crate::term_float::Parts;
use crate::term_number::{FIELD_DIGITS, power_of_ten, split};
use std::collections::bounded_vec::BoundedVec;

// Added to each limb of a signed number. It exceeds 10^72.
global SIGN: Field = 0x1000000000000000000000000000000000000000000000000000000000000;

/// Whether the two values are equal, and whether the first one is less. Each
/// word is below 2^248.
pub(crate) fn compare<let W: u32>(x: [Field; W], y: [Field; W], op: u8) -> bool {
    let mut a = x[W - 1];
    let mut b = y[W - 1];
    for i in 1..W {
        let k = W - 1 - i;
        if x[k] != y[k] {
            a = x[k];
            b = y[k];
        }
    }
    relation(a, b, op)
}

/// The relation of two fields below 2^248.
pub(crate) fn relation(a: Field, b: Field, op: u8) -> bool {
    let equal = a == b;
    let less = if op == crate::expr_compare::EQ { false } else { bounded_lt::<248>(a, b) };
    crate::expr_compare::relation(equal, less, !equal & !less, op)
}

/// The words of a string without U+0000. The bytes of UTF-8 have the order of
/// the characters. The text has zero padding, which precedes every byte.
pub(crate) fn string<let L: u32, let W: u32>(text: BoundedVec<u8, L>) -> [Field; W] {
    std::static_assert(L <= 31 * W, "text words");
    let mut words = [0; W];
    for i in 0..W {
        for j in 0..31 {
            let k = 31 * i + j;
            words[i] = words[i] * 256 + if k < L { text.get_unchecked(k) as Field } else { 0 };
        }
    }
    words
}

/// The words of an exact number: the limbs before its point, then those behind
/// it. Both signs of zero have the same words. Another text counts as zero.
pub(crate) fn number<let L: u32, let W: u32>(p: Parts<L>, decimal: bool) -> [Field; W] {
    std::static_assert(L <= FIELD_DIGITS * (W / 2), "number words");
    let fraction = if decimal { (-p.effective) as u32 } else { 0 };
    let mut words = [SIGN; W];
    let sign = if p.negative { -1 } else { 1 };
    let point = W / 2;
    if L <= FIELD_DIGITS {
        let (whole, rest) = split(if decimal { p.mantissa } else { 0 }, fraction);
        words[point - 1] = SIGN + sign * whole;
        words[point] = SIGN + sign * rest;
    } else {
        // The digits between enough zeros for every place of the point.
        let mut row = [0; L + 144 * (W / 2)];
        for i in 0..L { row[FIELD_DIGITS * point + i] = p.digits[i] as Field; }
        let first = if decimal { p.count - fraction } else { 0 };
        for k in 0..2 * point {
            let mut limb = 0;
            for j in 0..FIELD_DIGITS { limb = limb * 10 + row[first + FIELD_DIGITS * k + j]; }
            words[k] = SIGN + sign * if decimal { limb } else { 0 };
        }
    }
    words
}

/// The words of a moment: its second, then the places behind it.
pub(crate) fn moment<let L: u32, let W: u32>(text: BoundedVec<u8, L>, at: Moment) -> [Field; W] {
    std::static_assert(L <= FIELD_DIGITS * (W - 1) + 20, "time words");
    let mut words = [0; W];
    words[0] = at.second as Field;
    if L <= FIELD_DIGITS {
        // The places of a shorter text end 20 bytes before its capacity.
        if L > 20 { words[1] = at.places * power_of_ten(92 - L); }
    } else {
        for k in 0..W - 1 {
            for j in 0..FIELD_DIGITS {
                let i = at.fraction + FIELD_DIGITS * k + j;
                let digit = if (FIELD_DIGITS * k + j < L) & (i < at.end) { text.get(i) as Field - 48 } else { 0 };
                words[k + 1] = words[k + 1] * 10 + digit;
            }
        }
    }
    words
}
