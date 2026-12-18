//! Mirror the substrate's signed decimal mantissa and lexical scale. A
//! comparison key can lose low places, even for a one-digit number.
use crate::expr_arith::{ADD, SUB, MUL};
use crate::suite_constants::{CLASS_NONE, DT_DECIMAL};
use crate::term_key::{at, decimal, digit};
use std::collections::bounded_vec::BoundedVec;

pub(crate) struct Value {
    pub(crate) integer: bool,
    pub(crate) negative: bool,
    pub(crate) magnitude: u128,
    pub(crate) scale: u32,
}

pub(crate) fn zero() -> Value {
    Value { integer: false, negative: false, magnitude: 0, scale: 0 }
}

fn limit(integer: bool, negative: bool) -> u128 {
    (if integer { 0x7fffffffffffffff } else { 0x7fffffffffffffffffffffffffffffff })
        + negative as u128
}

pub(crate) fn parse<let L: u32>(text: BoundedVec<u8, L>, dt: Field) -> (Value, bool) {
    let (value, valid, _) = parse_keyed(text, dt);
    (value, valid)
}

pub(crate) fn parse_keyed<let L: u32>(text: BoundedVec<u8, L>, dt: Field) -> (Value, bool, Field) {
    let integer = dt != DT_DECIMAL;
    let (class, key) = decimal(text, dt, integer);
    let (n, valid) = mantissa(text, text.len(), integer, class != CLASS_NONE);
    (n, valid, key)
}

fn mantissa<let L: u32>(
    text: BoundedVec<u8, L>, len: u32, integer: bool, mut valid: bool,
) -> (Value, bool) {
    let negative = at(text, 0) == 45;
    let maximum = limit(false, negative);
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
        integer: integer & (magnitude <= limit(true, negative)),
        negative: negative & (magnitude != 0), magnitude, scale,
    };
    (if valid { v } else { zero() }, valid)
}

fn power(scale: u32) -> u128 {
    let mut factors: [u128; 39] = [1; 39];
    for i in 1..39 { factors[i] = factors[i - 1] * 10; }
    if scale <= 38 { factors[scale] } else { 0 }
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
    (x, x.magnitude > limit(x.integer, x.negative))
}

global MAX: u128 = 0xffffffffffffffffffffffffffffffff;

fn product(a: u128, b: u128) -> (u128, bool) {
    let overflow = (b == 0) | (a > MAX / (if b == 0 { 1 } else { b }));
    ((if overflow { 0 } else { a }) * b, overflow)
}

fn align(x: Value, y: Value) -> (u32, u128, u128, bool, bool) {
    let scale = if x.scale >= y.scale { x.scale } else { y.scale };
    let (a, bad_a) = product(x.magnitude, power(scale - x.scale));
    let (b, bad_b) = product(y.magnitude, power(scale - y.scale));
    (scale, a, b, bad_a, bad_b)
}

fn sum(x: Value, y: Value, subtract: bool) -> (Value, bool) {
    let (scale, a, b, bad_a, bad_b) = align(x, y);
    // On addition, the substrate permits cancellation after an alignment
    // overflow and a zero coarse operand at any scale. Subtraction is strict.
    let mut overflow = (bad_a & (subtract | (x.magnitude != 0)))
        | (bad_b & (subtract | (y.magnitude != 0)));
    if subtract {
        overflow = overflow | (a > limit(false, x.negative)) | (b > limit(false, y.negative));
    }
    let same = x.negative == (y.negative ^ subtract);
    let negative = if a >= b { x.negative } else { y.negative ^ subtract };
    let magnitude = if same {
        overflow = overflow | (a > MAX - b);
        (if overflow { 0 } else { a }) + b
    } else if a >= b { a - b } else { b - a };
    (Value {
        integer: x.integer & y.integer, negative: negative & (magnitude != 0), magnitude, scale,
    }, overflow)
}

// Start at one fractional place. A terminating quotient keeps its first
// exact scale, otherwise round halves away from zero at scale eighteen.
fn divide(x: Value, y: Value) -> (Value, bool) {
    let mut result = zero();
    let mut overflow = false;
    let mut finished = false;
    for i in 1..19 {
        let left = i + y.scale;
        let positive = left >= x.scale;
        let diff = if positive { left - x.scale } else { x.scale - left };
        let factor = power(diff);
        let (n, bad_n) = product(x.magnitude, if positive { factor } else { 1 });
        let (d, bad_d) = product(y.magnitude, if positive { 1 } else { factor });
        let safe = if d == 0 { 1 } else { d };
        let remainder = n % safe;
        if !finished {
            overflow = overflow | bad_n | bad_d;
            if (remainder == 0) | (i == 18) {
                let magnitude = n / safe + (remainder >= safe - remainder) as u128;
                result = Value {
                    integer: false, negative: (x.negative ^ y.negative) & (magnitude != 0),
                    magnitude, scale: i,
                };
                overflow = overflow | (magnitude > limit(false, false));
                finished = true;
            }
        }
    }
    (result, overflow)
}

pub(crate) fn binary(x: Value, y: Value, op: u8) -> (Value, bool) {
    let (v, overflow) = if (op == ADD) | (op == SUB) { sum(x, y, op == SUB) }
        else if op == MUL {
            let (magnitude, failed) = product(x.magnitude, y.magnitude);
            (Value {
                integer: x.integer & y.integer, negative: (x.negative ^ y.negative) & (magnitude != 0),
                magnitude, scale: x.scale + y.scale,
            }, failed & (y.magnitude != 0))
        } else { divide(x, y) };
    (v, overflow | (v.magnitude > limit(v.integer, v.negative)))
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
