//! Exact decimal-to-IEEE rounding for bounded lexical bytes. Integer numerator
//! and denominator arithmetic avoids intermediate floating-point rounding.
//! A quotient hint is checked against both consecutive multiples before use.
use std::collections::bounded_vec::BoundedVec;
use crate::term_key::{at, digit, equals};

// Base 2^32 limbs times a u64 factor, with at most a u64 carry.
// The wide intermediate fits in 96 bits. No high limb may be lost.
fn multiply<let W: u32>(a: [u32; W], factor: u64, add: u64) -> [u32; W] {
    let mut out = [0; W];
    let mut carry = add as u128;
    for i in 0..W {
        let n = a[i] as u128 * factor as u128 + carry;
        out[i] = n as u32;
        carry = n >> 32;
    }
    assert(carry == 0, "float rational capacity");
    out
}
fn ge<let W: u32>(a: [u32; W], b: [u32; W]) -> bool {
    let mut equal = true;
    let mut greater = false;
    for i in 0..W {
        let j = W - 1 - i;
        greater = greater | (equal & (a[j] > b[j]));
        equal = equal & (a[j] == b[j]);
    }
    equal | greater
}
fn subtract<let W: u32>(a: [u32; W], b: [u32; W]) -> [u32; W] {
    let mut out = [0; W];
    let mut borrow: u64 = 0;
    for i in 0..W {
        let n = 0x100000000 + a[i] as u64 - b[i] as u64 - borrow;
        out[i] = n as u32;
        borrow = 1 - (n >> 32);
    }
    out
}
fn shift<let W: u32>(a: [u32; W], bits: u32) -> [u32; W] {
    let mut out = [0; W];
    let words = bits / 32;
    let rem = bits % 32;
    for i in 0..W {
        // Check the limbs falling off the top, including the high
        // bits of the last partial word. This also covers bits >= 32*W.
        let discarded = if words >= W - i { a[i] as u64 }
            else if words + 1 == W - i { a[i] as u64 >> (32 - rem) as u64 }
            else { 0 };
        assert(discarded == 0, "float shift overflow");
        let low = if i >= words { (a[i - words] as u64 << rem as u64) as u32 } else { 0 };
        let high = if i > words { (a[i - words - 1] as u64 >> (32 - rem) as u64) as u32 } else { 0 };
        out[i] = low | high;
    }
    out
}
fn log2<let W: u32>(a: [u32; W]) -> i32 {
    let mut result: u32 = 0;
    for i in 0..W {
        let bits = (a[i] as Field).to_le_bits::<32>();
        for b in 0..32 { if bits[b] { result = i * 32 + b; } }
    }
    result as i32
}
unconstrained fn quotient_hint<let W: u32>(mut r: [u32; W], d: [u32; W]) -> u64 {
    let mut quotient: u64 = 0;
    for j in 0..53 {
        let bit = 52 - j;
        let trial = shift(d, bit);
        if ge(r, trial) { r = subtract(r, trial); quotient = quotient + (1_u64 << bit as u64); }
    }
    quotient
}

// Both inequalities are required, including at a rounding boundary.
// The double-precision significand has at most 53 bits before rounding.
fn checked_round<let W: u32>(r: [u32; W], d: [u32; W], q: u64) -> u64 {
    assert(q < 0x20000000000000, "float quotient width");
    assert(ge(r, multiply(d, q, 0)), "float quotient high");
    assert(!ge(r, multiply(d, q + 1, 0)), "float quotient low");
    let twice = multiply(r, 2, 0);
    let halfway = multiply(d, 2 * q + 1, 0);
    let up = ge(twice, halfway) & ((twice != halfway) | ((q & 1) == 1));
    q + up as u64
}

fn rounded_bits<let W: u32>(numerator: [u32; W], denominator: [u32; W], single: bool) -> (u64, u8) {
    let mut exponent = log2(numerator) - log2(denominator);
    let below = if exponent >= 0 { !ge(numerator, shift(denominator, exponent as u32)) }
        else { !ge(shift(numerator, (-exponent) as u32), denominator) };
    if below { exponent = exponent - 1; }
    let mantissa: i32 = if single { 23 } else { 52 };
    let bias: i32 = if single { 127 } else { 1023 };
    let min_exp: i32 = if single { -126 } else { -1022 };
    let max_exp: i32 = if single { 127 } else { 1023 };
    let e = if exponent < min_exp { min_exp } else if exponent > max_exp { max_exp } else { exponent };
    let scale = mantissa - e;
    let r = if exponent > max_exp { [0; W] }
        else if scale >= 0 { shift(numerator, scale as u32) } else { numerator };
    let d = if scale < 0 { shift(denominator, (-scale) as u32) } else { denominator };
    // Safety: checked_round constrains q*d <= r < (q+1)*d with
    // non-wrapping limbs and computes the tie decision independently.
    let q = unsafe { quotient_hint(r, d) };
    let mut quotient = checked_round(r, d, q);
    // Position of the exact positive rational relative to its IEEE image.
    // The checked quotient is the floor before rounding. No second
    // approximation (or bounded decimal mantissa) is needed for total order.
    let position: u8 = if (exponent > max_exp) | (quotient > q) { 0 }
        else if r == multiply(d, q, 0) { 1 } else { 2 };
    let implicit: u64 = 1_u64 << mantissa as u64;
    let mut final_exp = e;
    if quotient >= implicit * 2 { quotient = quotient >> 1; final_exp = final_exp + 1; }
    let infinity: u64 = if single { 0x7f800000 } else { 0x7ff0000000000000 };
    let bits = if (exponent > max_exp) | (final_exp > max_exp) { infinity }
    else if quotient < implicit { quotient }
    else { ((final_exp + bias) as u64 << mantissa as u64) | (quotient - implicit) };
    (bits, position)
}

unconstrained fn decimal_hint(n: u128, scale: u32, single: bool) -> u64 {
    from_decimal(n, scale, false, single)
}

// Decimal addition preserves the maximum scale of its inputs. For short
// public lexical slots 5^scale fits in 168 bits. A quarter-ulp midpoint
// has a coefficient below 2^56. Cross multiply as ordinary integers, with
// bounds checked before either multiplication so the field cannot wrap.
fn check_decimal_image(n: u128, scale: u32, bits: u64, single: bool) {
    assert(scale <= 72, "decimal input scale");
    let bounds = crate::ops_sequence_numeric::interval(bits, single);
    if n == 0 { assert(bits == 0, "decimal zero image"); }
    else {
        let mut twos: [Field; 225] = [1; 225];
        let mut fives: [Field; 73] = [1; 73];
        for i in 1..225 { twos[i] = twos[i - 1] * 2; }
        for i in 1..73 { fives[i] = fives[i - 1] * 5; }
        // Compare n with midpoint * 5^scale * 2^(shift+scale).
        // For n >= 1 the smallest normalizing exponent is -240.
        // Moving 2^scale to the other side leaves at most 222 bits
        // of left shift, even for a binary64 quarter ulp.
        let power = bounds.shift + scale as i32;
        assert((power >= -222) & (power <= 102), "decimal shift");
        let left = if power < 0 { (-power) as u32 } else { 0 };
        let right = if power > 0 { power as u32 } else { 0 };
        let a = n as Field;
        let b = fives[scale];
        assert(a.lt(twos[224 - left]) & b.lt(twos[168 - right]), "decimal factors");
        let x = a * twos[left];
        let unit = b * twos[right];
        let lower = unit * bounds.lower as Field;
        let upper = unit * bounds.upper as Field;
        assert(!x.lt(lower) & ((x != lower) | bounds.even), "decimal lower midpoint");
        assert(bounds.infinite | x.lt(upper) | ((x == upper) & bounds.even), "decimal upper midpoint");
    }
}

pub(crate) fn short_decimal(n: u128, scale: u32, negative: bool, single: bool) -> u64 {
    // Safety: the checked interval binds the entire unsigned bit pattern,
    // including subnormal, overflow and tie cases. The sign is applied here.
    let bits = unsafe { decimal_hint(n, scale, single) };
    check_decimal_image(n, scale, bits, single);
    let sign: u64 = if single { 0x80000000 } else { 0x8000000000000000 };
    bits | (if negative { sign } else { 0 })
}

// At scale 365 even the largest u128 rounds to zero. The last
// chunk may saturate once only the sign relative to zero matters.
fn decimal_ratio(n: u128, scale: u32) -> ([u32; 44], [u32; 44]) {
    let mut numerator: [u32; 44] = [0; 44];
    for i in 0..4 { numerator[i] = (n >> (32 * i) as u128) as u32; }
    let mut denominator: [u32; 44] = [0; 44];
    denominator[0] = 1;
    for i in 0..21 {
        let remaining = if scale > 18 * i { scale - 18 * i } else { 0 };
        denominator = multiply(denominator, power10(remaining), 0);
    }
    (numerator, denominator)
}

// Intermediate arithmetic has no lexical opening. Convert the exact
// decimal mantissa with the same constrained rational rounding as an input.
pub(crate) fn from_decimal(n: u128, scale: u32, negative: bool, single: bool) -> u64 {
    let (numerator, denominator) = decimal_ratio(n, scale);
    let raw = rounded_bits(numerator, denominator, single).0;
    let sign: u64 = if single { 0x80000000 } else { 0x8000000000000000 };
    raw | (if negative { sign } else { 0 })
}

fn power10(exponent: u32) -> u64 {
    let mut powers: [u64; 19] = [1; 19];
    for i in 1..19 { powers[i] = powers[i - 1] * 10; }
    powers[if exponent < 18 { exponent } else { 18 }]
}

// Share one spelling check between the direct parser and the ORDER BY
// rounding-interval proof. Digits exclude the sign, decimal point and exponent.
pub(crate) struct Parts<let L: u32> {
    pub negative: bool,
    pub valid: bool,
    pub digits: [u8; L],
    pub count: u32,
    pub significant: u32,
    pub effective: i32,
    pub point: bool,
    pub exponent: bool,
    pub inf: bool,
    pub nan: bool,
}

pub(crate) fn parts<let L: u32>(text: BoundedVec<u8, L>) -> Parts<L> {
    let negative = at(text, 0) == 45;
    let start = if negative | (at(text, 0) == 43) { 1 } else { 0 };
    let mut valid = text.len() > start;
    let mut in_exp = false;
    let mut exp_start: u32 = 0;
    let mut exp_negative = false;
    let mut exp_digits: u32 = 0;
    let mut exp: u32 = 0;
    let mut dot = false;
    let mut fraction: u32 = 0;
    let mut mantissa_digits: u32 = 0;
    let mut significant: u32 = 0;
    let mut nonzero = false;
    let mut digits: [u8; L] = [0; L];
    for i in 0..L {
        let active = (i >= start) & (i < text.len());
        let b = text.get_unchecked(i);
        let is_digit = digit(b);
        let d = if is_digit { b - 48 } else { 0 };
        // Write only to the next unused slot. It exists even on the last
        // iteration because each preceding byte produced at most one digit.
        assert(mantissa_digits < L);
        let mantissa = active & !in_exp & (b != 101) & (b != 69) & (b != 46);
        digits[mantissa_digits] = if mantissa { d } else { 0 };
        if active {
            if in_exp {
                if (i == exp_start) & ((b == 43) | (b == 45)) { exp_negative = b == 45; }
                else {
                    valid = valid & is_digit;
                    exp_digits = exp_digits + 1;
                    let next = exp * 10 + d as u32;
                    exp = if next > L + 400 { L + 400 } else { next };
                }
            } else if (b == 101) | (b == 69) { in_exp = true; exp_start = i + 1; }
            else if b == 46 { valid = valid & !dot; dot = true; }
            else {
                valid = valid & is_digit;
                mantissa_digits = mantissa_digits + 1;
                if dot { fraction = fraction + 1; }
                nonzero = nonzero | (d != 0);
                if nonzero { significant = significant + 1; }
            }
        }
    }
    valid = valid & (mantissa_digits > 0) & (!in_exp | (exp_digits > 0));
    let effective = (if exp_negative { -(exp as i32) } else { exp as i32 }) - fraction as i32;
    let inf = equals(text, "INF".as_bytes()) | equals(text, "+INF".as_bytes()) | equals(text, "-INF".as_bytes());
    let nan = equals(text, "NaN".as_bytes());
    Parts { negative, valid, point: dot, exponent: in_exp, digits, count: mantissa_digits, significant, effective, inf, nan }
}

pub(crate) fn parse<let L: u32>(text: BoundedVec<u8, L>, single: bool) -> (bool, bool, u64) {
    let (valid, nan, raw) = parse_native(text, single);
    (valid, nan, if single { crate::expr_arith::widen_float(raw) } else { raw })
}

// Arithmetic on xsd:float needs the original binary32 bits. Comparison
// keys use the widened representation and normalize signed zero.
pub(crate) fn parse_native<let L: u32>(text: BoundedVec<u8, L>, single: bool) -> (bool, bool, u64) {
    let (valid, nan, bits, _) = ranked(text, single);
    (valid, nan, bits)
}

unconstrained fn image_hint<let L: u32>(p: Parts<L>, single: bool) -> u64 {
    if p.valid { rational_image(p, single).0 } else { 0 }
}

fn rational_image<let L: u32>(parts: Parts<L>, single: bool) -> (u64, u8) {
    let valid = parts.valid;
    let nonzero = parts.significant > 0;
    let effective = parts.effective;
    let order = effective + parts.significant as i32;
    // At most L decimal digits, 325 decimal places of scale, and two
    // significand widths for checked rounding. Consume 18 digits per limb.
    let mut n: [u32; (4 * L + 1280) / 32] = [0; (4 * L + 1280) / 32];
    let mut chunk: u64 = 0;
    let mut multiplier: u64 = 1;
    for i in 0..L {
        if i < parts.count {
            chunk = chunk * 10 + parts.digits[i] as u64;
            multiplier = multiplier * 10;
        }
        if ((i + 1) % 18 == 0) | (i + 1 == L) {
            n = multiply(n, multiplier, chunk);
            chunk = 0;
            multiplier = 1;
        }
    }
    let too_large = order > 309;
    let too_small = order < -325;
    let effective = if valid & nonzero & !too_large & !too_small { effective } else { 0 };
    let mut denominator: [u32; (4 * L + 1280) / 32] = [0; (4 * L + 1280) / 32];
    denominator[0] = 1;
    let mut scaled = if effective < 0 { denominator } else { n };
    let power = (if effective < 0 { -effective } else { effective }) as u32;
    for i in 0..(L + 325 + 17) / 18 {
        let left = if power > i * 18 { power - i * 18 } else { 0 };
        scaled = multiply(scaled, power10(left), 0);
    }
    if effective < 0 { denominator = scaled; } else { n = scaled; }
    let (raw, position) = rounded_bits(n, denominator, single);
    let position = if !nonzero { 1 } else if too_large { 0 }
        else if too_small { 2 } else { position };
    let raw = if too_large & nonzero { if single { 0x7f800000 } else { 0x7ff0000000000000 } }
        else if too_small | !nonzero { 0 } else { raw };
    (raw, position)
}

pub(crate) fn ranked<let L: u32>(text: BoundedVec<u8, L>, single: bool) -> (bool, bool, u64, u8) {
    ranked_parts(parts(text), single)
}

pub(crate) fn ranked_parts<let L: u32>(parts: Parts<L>, single: bool) -> (bool, bool, u64, u8) {
    let negative = parts.negative;
    let valid = parts.valid;
    let (raw, position) = if L <= 755 {
        // Safety: the constrained parser fixes the digits and decimal exponent.
        // checked_image proves membership in exactly one IEEE rounding interval,
        // including at zero, halfway points and overflow. At this public width
        // an ordinary effective exponent is at least -325 - L >= -1080.
        let bits = unsafe { image_hint(parts, single) };
        (bits, crate::ops_sequence_numeric::checked_image(parts, bits, single))
    } else {
        rational_image(parts, single)
    };
    let inf = parts.inf;
    let nan = parts.nan;
    let infinity: u64 = if single { 0x7f800000 } else { 0x7ff0000000000000 };
    let sign: u64 = if single { 0x80000000 } else { 0x8000000000000000 };
    let bits = if inf { infinity } else { raw };
    let signed = bits | if negative { sign } else { 0 };
    (valid | inf | nan, nan, signed, if negative { 2 - position } else { position })
}

#[test]
fn shift_keeps_the_last_bit() {
    assert_eq(shift([1u32, 0], 63), [0, 0x80000000]);
}

#[test(should_fail_with="float shift overflow")]
fn shift_cannot_drop_partial_word() {
    let _ = shift([2u32, 0], 63);
}

#[test(should_fail_with="float shift overflow")]
fn shift_cannot_drop_whole_word() {
    let _ = shift([1u32, 0], 64);
}

#[test]
fn float_decimal_chunk_and_halfway_boundaries() {
    let bytes = BoundedVec::<u8, 18>::from_array("1.0000000596046448".as_bytes());
    let (ok, _, bits) = parse_native(bytes, true);
    assert(ok);
    assert_eq(bits, 0x3f800001);
    let below = BoundedVec::<u8, 18>::from_array("1.0000000596046447".as_bytes());
    let (_, _, bits) = parse_native(below, true);
    assert_eq(bits, 0x3f800000);
    let tiny = BoundedVec::<u8, 6>::from_array("5e-324".as_bytes());
    let (_, _, bits) = parse_native(tiny, false);
    assert_eq(bits, 1);
    let big = BoundedVec::<u8, 22>::from_array("1.7976931348623157e308".as_bytes());
    let (_, _, bits) = parse_native(big, false);
    assert_eq(bits, 0x7fefffffffffffff);
    assert_eq(checked_round([5u32], [2u32], 2), 2);
    assert_eq(checked_round([7u32], [2u32], 3), 4);
}

#[test(should_fail_with = "float quotient high")]
fn float_quotient_rejects_larger_hint() {
    let _bad = checked_round([7u32], [2u32], 4);
}

#[test(should_fail_with = "float quotient low")]
fn float_quotient_rejects_smaller_hint() {
    let _bad = checked_round([7u32], [2u32], 2);
}

#[test]
fn intermediate_decimal_rounds_once_in_the_target_format() {
    assert_eq(from_decimal(10000000596046448, 16, false, true), 0x3f800001);
    assert_eq(from_decimal(10000000596046447, 16, false, true), 0x3f800000);
    assert_eq(from_decimal(9007199254740993, 0, true, false), 0xc340000000000000);
    assert_eq(from_decimal(5, 324, false, false), 1);
    assert_eq(from_decimal(1, 512, true, false), 0x8000000000000000);
}

#[test]
fn narrow_decimal_promotions_match_the_full_ratio() {
    let check = |n: u128, scale: u32, single: bool| {
        assert_eq(short_decimal(n, scale, true, single), from_decimal(n, scale, true, single));
    };
    check(0, 0, true);
    check(10000000596046448, 16, true);
    check(10000000596046447, 16, true);
    check(9007199254740993, 0, false);
    check(0x80000000000000000000000000000000, 0, true);
    check(0xffffffffffffffffffffffffffffffff, 0, true);
    check(1, 72, false);
    check(1, 72, true);
    check(1, 45, true);
    check(11754943508222875, 54, true);
}

#[test(should_fail_with="IEEE upper midpoint")]
fn image_rejects_wrong_candidate() {
    let p = parts(BoundedVec::<u8,3>::from_array("2.5".as_bytes()));
    let _bad = crate::ops_sequence_numeric::checked_image(p, 0x40000000, true);
}

#[test(should_fail_with="positive IEEE image")]
fn image_rejects_hidden_sign() {
    let p = parts(BoundedVec::<u8,1>::from_array("1".as_bytes()));
    let _bad = crate::ops_sequence_numeric::checked_image(p, 0xbf800000, true);
}

#[test(should_fail_with="decimal upper midpoint")]
fn wrong_decimal_candidate_below() {
    check_decimal_image(10000000596046448, 16, 0x3f800000, true);
}

#[test(should_fail_with="decimal lower midpoint")]
fn wrong_decimal_candidate_above() {
    check_decimal_image(10000000596046447, 16, 0x3f800001, true);
}
