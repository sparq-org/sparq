//! Mirror the substrate's signed decimal mantissa and lexical scale. A
//! comparison key can lose low places, even for a one-digit number.
//! An integer keeps its type over the whole signed 128-bit range. Every
//! operation reports a result outside that range, and no caller promotes it.
use crate::expr_arith::{ADD, SUB, MUL};
use crate::suite_constants::{CLASS_NONE, DT_DECIMAL};
use crate::term_key::{at, decimal, digit};
use std::collections::bounded_vec::BoundedVec;
use std::ops::{WrappingAdd, WrappingMul};

pub(crate) struct Value {
    pub(crate) integer: bool,
    pub(crate) negative: bool,
    pub(crate) magnitude: u128,
    pub(crate) scale: u32,
}

pub(crate) fn zero() -> Value {
    Value { integer: false, negative: false, magnitude: 0, scale: 0 }
}

// L is the public scale bound. One conversion serves every scale.
pub(crate) fn ieee<let L: u32>(n: Value, single: bool) -> u64 {
    crate::term_float::from_decimal(n.magnitude, n.scale, n.negative, single)
}

fn limit(negative: bool) -> u128 {
    0x7fffffffffffffffffffffffffffffff + negative as u128
}

pub(crate) fn fits(x: Value) -> bool {
    x.magnitude <= limit(x.negative)
}

pub(crate) fn parse<let L: u32>(text: BoundedVec<u8, L>, dt: Field) -> (Value, bool) {
    let (value, valid, _, _) = parse_keyed(text, dt);
    (value, valid)
}

// The value, whether the spelling is valid and in range, its comparison
// key, and whether it is valid at all.
pub(crate) fn parse_keyed<let L: u32>(
    text: BoundedVec<u8, L>, dt: Field,
) -> (Value, bool, Field, bool) {
    let integer = dt != DT_DECIMAL;
    let (class, key) = decimal(text, dt, integer);
    let (n, valid) = mantissa(text, text.len(), integer, class != CLASS_NONE);
    (n, valid, key, class != CLASS_NONE)
}

// For an operand of at most 72 bytes, both its complete mantissa and
// any comparison prefix of at most 72 decimal digits fit in the field.
// Use the same checked digits as the IEEE conversion. The comparison
// key truncates after 18 fractional places, the arithmetic value never does.
pub(crate) fn from_parts<let L: u32>(
    p: crate::term_float::Parts<L>, dt: Field,
) -> (Value, bool, Field, bool) {
    std::static_assert(L <= 72, "decimal field width");
    let integer = dt != DT_DECIMAL;
    let decimal = p.valid & !p.exponent & (!integer | !p.point);
    let scale = if decimal { (-p.effective) as u32 } else { 0 };
    assert(scale <= p.count);
    let skip = if scale > 18 { scale - 18 } else { 0 };
    let mut full: Field = 0;
    let mut prefix: Field = 0;
    let mut overflow = false;
    for i in 0..L {
        if i < p.count {
            let d = p.digits[i] as Field;
            full = full * 10 + d;
            if i < p.count - skip { prefix = prefix * 10 + d; }
            else { overflow = overflow | (d != 0); }
        }
    }
    // At 73 significant digits even the smallest scaled magnitude
    // exceeds the key offset. Test the digit count before multiplying.
    let large = p.significant + 18 > 72 + scale;
    let mut scaled: Field = if large { 0 } else { prefix };
    for i in 0..18 { if i >= scale { scaled = scaled * 10; } }
    let limit_key = crate::ops_closed_numeric::OFFSET;
    overflow = overflow | large | !scaled.lt(limit_key);
    let (class, key) = crate::term_key::finish_decimal(
        dt, p.negative, decimal, full != 0, scaled, overflow,
    ).0;
    let good = (class != CLASS_NONE) & full.lt(limit(p.negative) as Field + 1);
    let magnitude = if good { full as u128 } else { 0 };
    let v = Value {
        integer, negative: p.negative & (magnitude != 0), magnitude, scale,
    };
    (if good { v } else { zero() }, good, key, class != CLASS_NONE)
}

fn mantissa<let L: u32>(
    text: BoundedVec<u8, L>, len: u32, integer: bool, mut valid: bool,
) -> (Value, bool) {
    let negative = at(text, 0) == 45;
    let maximum = limit(negative);
    let mut magnitude: u128 = 0;
    let mut scale: u32 = 0;
    for i in 0..L {
        let b = text.get_unchecked(i);
        if (i < len) & (b == 46) { scale = len - i - 1; }
        if (i < len) & digit(b) {
            let d = (b - 48) as u128;
            valid = valid & (magnitude <= (maximum - d) / 10);
            magnitude = (if valid { magnitude } else { 0 }) * 10 + d;
        }
    }
    let v = Value {
        integer, negative: negative & (magnitude != 0), magnitude, scale,
    };
    (if valid { v } else { zero() }, valid)
}

comptime fn powers<let N: u32>() -> [Field; N] {
    let mut out = [1; N];
    for i in 1..N { out[i] = out[i - 1] * 10; }
    out
}

// The powers of ten below 2^128, and the largest magnitude that keeps each
// product within 2^127. That bound holds for either sign, as no positive
// power of ten divides 2^127.
global POWERS: [u128; 39] = comptime {
    let field = powers::<39>();
    let mut out: [u128; 39] = [1; 39];
    for i in 0..39 { out[i] = field[i] as u128; }
    out
};
global LIMITS: [u128; 39] = comptime {
    let mut out: [u128; 39] = [0x80000000000000000000000000000000; 39];
    for i in 1..39 { out[i] = 0x80000000000000000000000000000000 / powers::<39>()[i] as u128; }
    out
};

fn power(scale: u32) -> u128 {
    if scale <= 38 { POWERS[scale] } else { 0 }
}

pub(crate) fn truncate(mut x: Value) -> Value {
    let divisor = power(x.scale);
    x.magnitude = if divisor > 0 { x.magnitude / divisor } else { 0 };
    x.negative = x.negative & (x.magnitude != 0);
    x.scale = 0;
    x
}

pub(crate) fn unary(mut x: Value, op: u8) -> (Value, bool) {
    if op == 77 { x.negative = !x.negative & (x.magnitude != 0); }
    else if op == 78 { x.negative = false; }
    else if x.scale > 0 {
        let divisor = power(x.scale);
        let tail = if divisor > 0 { x.magnitude % divisor } else { x.magnitude };
        let up = if op == 79 {
            (divisor > 0) & (tail >= divisor / 2 + x.negative as u128)
        } else { (tail > 0) & (x.negative == (op == 81)) };
        x.magnitude = truncate(x).magnitude + up as u128;
        x.negative = x.negative & (x.magnitude != 0);
        x.scale = 0;
    }
    (x, !fits(x))
}

// The magnitude at a scale larger by k, and whether it leaves 2^127.
fn scaled(magnitude: u128, k: u32) -> (u128, bool) {
    let i = if k <= 38 { k } else { 38 };
    let lost = (magnitude != 0) & ((k > 38) | (magnitude > LIMITS[i]));
    ((if lost { 0 } else { magnitude }) * POWERS[i], lost)
}

// The product, and whether it leaves 2^127. Two factors of more than 64
// bits always do. Otherwise the product is below 2^192.
fn product(a: u128, b: u128) -> (u128, bool) {
    let short = (a < 0x10000000000000000) | (b < 0x10000000000000000);
    let value = if short { a as Field * b as Field } else { 0 };
    let lost = !short | crate::term::bounded_lt::<240>(0x80000000000000000000000000000000, value);
    ((if lost { 0 } else { value }) as u128, lost)
}

fn align(x: Value, y: Value) -> (u32, u128, u128, bool, bool) {
    let scale = if x.scale >= y.scale { x.scale } else { y.scale };
    let (a, bad_a) = scaled(x.magnitude, scale - x.scale);
    let (b, bad_b) = scaled(y.magnitude, scale - y.scale);
    (scale, a, b, bad_a, bad_b)
}

// Only one magnitude can be scaled up. A product beyond 2^127 strictly
// exceeds the other magnitude, so a comparison needs no wider integer.
pub(crate) fn compare(x: Value, y: Value, op: u8) -> bool {
    let (_, a, b, bad_a, bad_b) = align(x, y);
    let eq = !bad_a & !bad_b & (a == b) & (x.negative == y.negative);
    let above = bad_a | (!bad_b & (a > b));
    let below = bad_b | (!bad_a & (a < b));
    let lt = if x.negative != y.negative { x.negative }
        else if x.negative { above } else { below };
    crate::expr_compare::relation(eq, lt, !eq & !lt, op)
}

#[test]
fn ordered_decimal_alignment_keeps_exact_digits() {
    let mut a = zero();
    a.magnitude = limit(false);
    a.scale = 1;
    let mut b = zero();
    b.magnitude = a.magnitude / 10 + 1;
    assert(compare(a, b, crate::expr_compare::LT));
    assert(!compare(a, b, crate::expr_compare::EQ));
    b.magnitude = a.magnitude;
    assert(compare(b, a, crate::expr_compare::GT));
    assert(compare(a, b, crate::expr_compare::LT));
    a.negative = true;
    b.negative = true;
    assert(compare(b, a, crate::expr_compare::LT));
    a.scale = 39;
    assert(compare(b, a, crate::expr_compare::LT));
    assert(compare(a, b, crate::expr_compare::GT));
    assert(compare(a, zero(), crate::expr_compare::LT));
    a.negative = false;
    a.magnitude = 0;
    assert(compare(zero(), a, crate::expr_compare::EQ));
    assert(compare(a, zero(), crate::expr_compare::EQ));
}

// Both integers must stay in range at the common scale.
fn sum(x: Value, y: Value, subtract: bool) -> (Value, bool) {
    let (scale, a, b, bad_a, bad_b) = align(x, y);
    let mut overflow = bad_a | bad_b | (a > limit(x.negative)) | (b > limit(y.negative));
    let same = x.negative == (y.negative ^ subtract);
    let negative = if a >= b { x.negative } else { y.negative ^ subtract };
    let magnitude = if same {
        overflow = overflow | (a > limit(true) - b);
        (if overflow { 0 } else { a }) + b
    } else if a >= b { a - b } else { b - a };
    (Value {
        integer: x.integer & y.integer, negative: negative & (magnitude != 0), magnitude, scale,
    }, overflow)
}

// Ten to the power of at most 76, exactly in the field and modulo 2^128.
global SHIFTS: [Field; 77] = comptime { powers::<77>() };
global LOW_SHIFTS: [u128; 77] = comptime {
    let mut out: [u128; 77] = [1; 77];
    for i in 1..77 { out[i] = out[i - 1].wrapping_mul(10); }
    out
};

struct Quotient {
    lost: bool,
    scale: u32,
    quotient: u128,
    remainder: u128,
}

// Schoolbook division of a * 10^shift by d, digit by digit.
unconstrained fn long_division(a: u128, shift: u32, d: u128) -> (u128, u128, bool) {
    let mut quotient = a / d;
    let mut remainder = a % d;
    let mut lost = false;
    for _ in 0..shift {
        let mut digit: u128 = 0;
        let mut rest: u128 = 0;
        // 10 * remainder can exceed 128 bits. Add it up below d.
        for _ in 0..10 {
            if rest >= d - remainder { rest = rest - (d - remainder); digit = digit + 1; }
            else { rest = rest + remainder; }
        }
        remainder = rest;
        lost = lost | (quotient > (limit(true) - digit) / 10);
        quotient = if lost { 0 } else { quotient * 10 + digit };
    }
    (quotient, remainder, lost)
}

unconstrained fn quotient_hint(x: Value, y: Value, d: u128) -> Quotient {
    let mut out = Quotient { lost: true, scale: 1, quotient: 0, remainder: 0 };
    let mut found = false;
    for s in 1..19 {
        if !found {
            let up = y.scale + s;
            let (a, exact, shift) = if up >= x.scale { (x.magnitude, true, up - x.scale) }
                else { (tail(x.magnitude, x.scale - up).0, tail(x.magnitude, x.scale - up).1 == 0, 0) };
            let (quotient, remainder, lost) = if shift > 76 { (0, 0, x.magnitude != 0) }
                else { long_division(a, shift, d) };
            // Beyond 2^127 no larger scale can help.
            found = (exact & (remainder == 0)) | (s == 18) | lost;
            out = Quotient { lost, scale: s, quotient, remainder };
        }
    }
    // Zero has the least scale for every divisor.
    if x.magnitude == 0 { out = Quotient { lost: false, scale: 1, quotient: 0, remainder: 0 }; }
    out
}

// The magnitude without its last k digits, and those digits.
pub(crate) fn tail(magnitude: u128, k: u32) -> (u128, u128) {
    let divisor = power(k);
    if divisor == 0 { (0, magnitude) } else { (magnitude / divisor, magnitude % divisor) }
}

// The quotient at the least scale from 1 to 18 that is exact, or else at 18,
// rounded half away from zero. Only the operands and the quotient have a
// range, never the scaled numerator.
fn divide(x: Value, y: Value) -> (Value, bool) {
    // Keep the division safe, but propagate a zero divisor.
    let d = if y.magnitude == 0 { 1 } else { y.magnitude };
    // Safety: every quotient is checked below. A claim that it is out of
    // range can only refuse a value or repeat the error of an operand.
    let hint = unsafe { quotient_hint(x, y, d) };
    let mut result = zero();
    let mut overflow = (y.magnitude == 0) | hint.lost;
    if !overflow {
        let s = hint.scale;
        assert((s >= 1) & (s <= 18), "quotient scale");
        let up = y.scale + s;
        let grows = up >= x.scale;
        let k = if grows { 0 } else { x.scale - up };
        // Split off the digits of the numerator below the last place.
        let (a, cut) = tail(x.magnitude, k);
        let q = hint.quotient;
        let r = hint.remainder;
        assert(r < d, "quotient remainder");
        // Zero needs no shift, and its own scale can be of any size.
        let shift = if grows & (a != 0) { up - x.scale } else { 0 };
        assert(shift <= 76, "quotient shift");
        // Both sides are below 2^380. They agree if they agree modulo the
        // field and modulo 2^128, which have a larger product.
        assert(a as Field * SHIFTS[shift] == q as Field * d as Field + r as Field, "quotient");
        assert(a.wrapping_mul(LOW_SHIFTS[shift]) == q.wrapping_mul(d).wrapping_add(r), "quotient");
        let exact = (r == 0) & (cut == 0);
        assert(if exact { (s == 1) | (q % 10 != 0) } else { s == 18 }, "quotient scale");
        // At least half of the divisor remains. The digits that were split
        // off decide only if one half of a unit is missing.
        let gap = d - r;
        let half = power(k) / 2;
        let round = (r >= gap) | ((r + 1 == gap) & (cut >= half) & (half != 0));
        let magnitude = q + round as u128;
        result = Value {
            integer: false, negative: (x.negative ^ y.negative) & (magnitude != 0), magnitude, scale: s,
        };
        overflow = !fits(result);
    }
    (result, overflow)
}

#[test]
fn division_flags_a_zero_denominator() {
    let one = Value { integer: true, negative: false, magnitude: 1, scale: 0 };
    assert(divide(one, zero()).1);
    assert(divide(zero(), zero()).1);
    assert(!divide(zero(), one).1);
}

pub(crate) fn binary(x: Value, y: Value, op: u8) -> (Value, bool) {
    let (v, overflow) = if (op == ADD) | (op == SUB) { sum(x, y, op == SUB) }
        else if op == MUL {
            let (magnitude, failed) = product(x.magnitude, y.magnitude);
            (Value {
                integer: x.integer & y.integer, negative: (x.negative ^ y.negative) & (magnitude != 0),
                magnitude, scale: x.scale + y.scale,
            }, failed)
        } else { divide(x, y) };
    (v, overflow | !fits(v))
}

// Normalize a *validated* lexical without allocating an unbounded integer.
// The decimal order counts places from the first nonzero digit to the
// point. Leading signs, leading zeros and trailing fractional zeros vanish.
struct Digits<let L: u32> {
    text: BoundedVec<u8, L>, first: u32, point: u32, order: i32, negative: bool,
}

fn digits<let L: u32>(text: BoundedVec<u8, L>) -> Digits<L> {
    let mut first = text.len();
    let mut point = text.len();
    for i in 0..L {
        let b = text.get_unchecked(i);
        if (i < first) & (b >= 49) & (b <= 57) { first = i; }
        if (i < text.len()) & (b == 46) { point = i; }
    }
    let zero = first == text.len();
    let order = if zero { -2147483647 }
        else { point as i32 - first as i32 + (point < first) as i32 };
    Digits { text, first, point, order, negative: !zero & (at(text, 0) == 45) }
}

fn significant<let L: u32>(n: Digits<L>, i: u32) -> u8 {
    let j = n.first + i;
    let k = j + ((n.first <= n.point) & (j >= n.point)) as u32;
    if k < n.text.len() { n.text.get(k) } else { 48 }
}

pub(crate) fn lexical_relation<let L: u32, let M: u32>(
    a: BoundedVec<u8, L>, b: BoundedVec<u8, M>, op: u8,
) -> bool {
    compare_digits(digits(a), digits(b), op)
}

// A u128 needs at most 39 digits plus a sign. Shift the decimal order
// directly so an arbitrarily deep fractional prefix never needs padding.
pub(crate) fn lexical_amount<let L: u32>(
    text: BoundedVec<u8, L>, n: Value, reverse: bool, op: u8,
) -> bool {
    let x = digits(text);
    let mut y = digits(crate::ops_number_format::render::<40>(
        n.negative, n.magnitude, 0, false, false,
    ));
    if n.magnitude != 0 { y.order = y.order - n.scale as i32; }
    if reverse { compare_digits(y, x, op) } else { compare_digits(x, y, op) }
}

fn compare_digits<let L: u32, let M: u32>(x: Digits<L>, y: Digits<M>, op: u8) -> bool {
    let mut equal = x.order == y.order;
    let mut smaller = x.order < y.order;
    for i in 0..L + M {
        let left = significant(x, i);
        let right = significant(y, i);
        smaller = smaller | (equal & (left < right));
        equal = equal & (left == right);
    }
    equal = equal & (x.negative == y.negative);
    let less = if x.negative != y.negative { x.negative }
        else { !equal & (smaller ^ x.negative) };
    crate::expr_compare::relation(equal, less, !equal & !less, op)
}

#[test]
fn decimal_scale_is_independent_of_comparison_key() {
    let text = BoundedVec::<u8, 21>::from_array("0.0000000000000000001".as_bytes());
    let (x, good) = parse(text, DT_DECIMAL);
    assert(good & (x.scale == 19) & (x.magnitude == 1));
    let (square, failed) = binary(x, x, MUL);
    assert(!failed & (square.scale == 38) & (square.magnitude == 1));
    let (ceil, _) = unary(x, 80);
    assert((ceil.magnitude == 1) & (ceil.scale == 0));
    let (large, valid) = parse(BoundedVec::<u8, 1>::from_array("2".as_bytes()), DT_DECIMAL);
    assert(valid);
    let (sum, overflow) = binary(large, x, ADD);
    assert(!overflow & (sum.scale == 19) & (sum.magnitude == 20000000000000000001));
    let (v, _) = binary(x, large, crate::expr_arith::DIV);
    assert((v.magnitude == 0) & (v.scale == 18));
}

#[test]
fn lexical_amount_handles_sign_scale_and_trailing_digits() {
    let mut n = Value { negative: false, magnitude: 123, scale: 2, integer: false };
    let more = BoundedVec::<u8, 42>::from_array("1.2300000000000000000000000000000000000001".as_bytes());
    assert(lexical_amount(more, n, false, crate::expr_compare::GT));
    assert(lexical_amount(more, n, true, crate::expr_compare::LT));
    let equal = BoundedVec::<u8, 6>::from_array("-1.230".as_bytes());
    n.negative = true;
    assert(lexical_amount(equal, n, true, crate::expr_compare::EQ));
    assert(lexical_amount(equal, zero(), false, crate::expr_compare::LT));
}

#[test]
fn shared_digits_match_the_full_decimal_read() {
    let check = |text: BoundedVec<u8,72>, dt: Field| {
        let (old, valid, key, old_form) = parse_keyed(text, dt);
        let (new, good, image, form) = from_parts(crate::term_float::parts(text), dt);
        assert((valid == good) & (key == image) & (form == old_form));
        assert((old.magnitude == new.magnitude) & (old.scale == new.scale));
        assert((old.negative == new.negative) & (old.integer == new.integer));
    };
    check(BoundedVec::from_array("-170141183460469231731687303715884105728".as_bytes()), DT_DECIMAL);
    check(BoundedVec::from_array("170141183460469231731687303715884105728".as_bytes()), DT_DECIMAL);
    check(BoundedVec::from_array("0.00000000000000000000100".as_bytes()), DT_DECIMAL);
    check(BoundedVec::from_array("0004.10000000000000000000000".as_bytes()), DT_DECIMAL);
    check(BoundedVec::from_array("004.10000000000000000000001".as_bytes()), DT_DECIMAL);
    check(BoundedVec::from_array("9e-1".as_bytes()), DT_DECIMAL);
    check(BoundedVec::from_array(".".as_bytes()), DT_DECIMAL);
    check(BoundedVec::from_array("1.".as_bytes()), crate::suite_constants::DT_INTEGER);
    check(BoundedVec::from_array("9223372036854775808".as_bytes()), crate::suite_constants::DT_INTEGER);
    check(BoundedVec::from_array("+128".as_bytes()), crate::suite_constants::DT_BYTE);
    check(BoundedVec::from_array("-0".as_bytes()), crate::suite_constants::DT_POSITIVEINTEGER);
    check(BoundedVec::from_array([57;72]), crate::suite_constants::DT_INTEGER);
}

#[test]
fn integers_use_the_whole_signed_range() {
    let last = 0x7fffffffffffffffffffffffffffffff;
    let integer = |negative: bool, magnitude: u128| Value { integer: true, negative, magnitude, scale: 0 };
    let one = integer(false, 1);
    let (v, failed) = binary(integer(false, 9223372036854775807), one, ADD);
    assert(!failed & v.integer & (v.magnitude == 9223372036854775808));
    let (v, failed) = binary(integer(false, last - 1), one, ADD);
    assert(!failed & v.integer & (v.magnitude == last));
    assert(binary(integer(false, last), one, ADD).1);
    let (v, failed) = binary(integer(true, last), one, SUB);
    assert(!failed & v.negative & (v.magnitude == last + 1));
    assert(binary(integer(true, last + 1), one, SUB).1);
    assert(binary(integer(false, 0x100000000000000000), integer(false, 0x1000000000000000), MUL).1);
    // Only the least value has no negation and no absolute value.
    assert(unary(integer(true, last + 1), 77).1 & unary(integer(true, last + 1), 78).1);
    assert(!unary(integer(true, last), 77).1 & !unary(integer(true, last + 1), 80).1);
}
