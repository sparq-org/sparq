//! Exact decimal-to-IEEE rounding for bounded lexical bytes. Integer numerator
//! and denominator arithmetic outside the circuit supplies a candidate image.
//! term_image proves that the decimal lies in its rounding interval.
use std::collections::bounded_vec::BoundedVec;
use crate::term_image::{digits_position, mantissa_position, MAX_DIGITS};
use crate::term_number::{decimal_digits, FIELD_DIGITS, Number};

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

unconstrained fn round<let W: u32>(r: [u32; W], d: [u32; W]) -> u64 {
    let q = quotient_hint(r, d);
    let twice = multiply(r, 2, 0);
    let halfway = multiply(d, 2 * q + 1, 0);
    let up = ge(twice, halfway) & ((twice != halfway) | ((q & 1) == 1));
    q + up as u64
}

unconstrained fn rounded_bits<let W: u32>(numerator: [u32; W], denominator: [u32; W], single: bool) -> u64 {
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
    let mut quotient = round(r, d);
    let implicit: u64 = 1_u64 << mantissa as u64;
    let mut final_exp = e;
    if quotient >= implicit * 2 { quotient = quotient >> 1; final_exp = final_exp + 1; }
    let infinity: u64 = if single { 0x7f800000 } else { 0x7ff0000000000000 };
    if (exponent > max_exp) | (final_exp > max_exp) { infinity }
    else if quotient < implicit { quotient }
    else { ((final_exp + bias) as u64 << mantissa as u64) | (quotient - implicit) }
}

unconstrained fn decimal_hint(n: u128, scale: u32, single: bool) -> u64 {
    let (numerator, denominator) = decimal_ratio(n, scale);
    rounded_bits(numerator, denominator, single)
}

// At scale 365 even the largest u128 rounds to zero. The last
// chunk may saturate once only the sign relative to zero matters.
unconstrained fn decimal_ratio(n: u128, scale: u32) -> ([u32; 44], [u32; 44]) {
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

// Arithmetic results have no lexical opening and any scale. A u128 is
// below 10^39, so past scale 364 it rounds to zero in both formats.
pub(crate) fn from_decimal(n: u128, scale: u32, negative: bool, single: bool) -> u64 {
    // Safety: check_decimal accepts exactly one candidate.
    let bits = unsafe { decimal_hint(n, scale, single) };
    check_decimal(n, scale, bits, single);
    let sign: u64 = if single { 0x80000000 } else { 0x8000000000000000 };
    bits | (if negative { sign } else { 0 })
}

fn check_decimal(n: u128, scale: u32, bits: u64, single: bool) {
    let zero = (n == 0) | (scale > 364);
    if zero { assert(bits == 0, "decimal zero image"); }
    let _side = crate::term_image::decimal_position(
        if zero { 1 } else { n }, if zero { 0 } else { scale },
        if !zero { bits } else if single { 0x3f800000 } else { 0x3ff0000000000000 }, single,
    );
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
    // The digits as an integer for a text of at most FIELD_DIGITS bytes, and
    // one by one for a longer text. A leading sign counts as a zero digit.
    pub mantissa: Field,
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
    number_parts(text, crate::term_number::read(text))
}

pub(crate) fn number_parts<let L: u32>(text: BoundedVec<u8, L>, n: Number<L>) -> Parts<L> {
    let mut digits: [u8; L] = [0; L];
    if L > FIELD_DIGITS {
        // Only the point is removed.
        for i in 0..L {
            let next = if i + 1 < L { n.places[i + 1] } else { 0 };
            digits[i] = if n.pointed[i] { next } else { n.places[i] };
        }
    }
    let effective = (if n.exponent_negative { -n.power } else { n.power }) - n.fraction;
    let (inf, nan) = special_name(text);
    Parts {
        negative: n.negative, valid: n.valid, point: n.point, exponent: n.exponent,
        mantissa: n.mantissa, digits,
        count: (n.digits + n.signed as Field) as u32, significant: n.significant as u32,
        effective: signed_word(effective), inf, nan,
    }
}

// Whether the text names an infinity, and whether it is NaN.
fn special_name<let L: u32>(text: BoundedVec<u8, L>) -> (bool, bool) {
    // The first four bytes and the length fit in one field.
    let mut word = text.len() as Field;
    for i in 0..4 { word = word * 256 + if i < L { text.get_unchecked(i) as Field } else { 0 }; }
    let is = |name: [u8; 4], len: Field| {
        let mut wanted = len;
        for b in name { wanted = wanted * 256 + b as Field; }
        word == wanted
    };
    (is([73, 78, 70, 0], 3) | is("+INF".as_bytes(), 4) | is("-INF".as_bytes(), 4), is([78, 97, 78, 0], 3))
}

// The exponent and the fraction stay within 2 * L + 400 of zero.
fn signed_word(value: Field) -> i32 {
    (value + 1048576) as u32 as i32 - 1048576
}

pub(crate) fn parse_number<let L: u32>(text: BoundedVec<u8, L>, n: Number<L>, single: bool) -> (bool, bool, u64) {
    let (valid, nan, raw, _) = ranked_parts(number_parts(text, n), single);
    (valid, nan, if single { crate::expr_arith::widen_float(raw) } else { raw })
}

// Arithmetic on xsd:float needs the original binary32 bits. Comparison
// keys use the widened representation and normalize signed zero.
pub(crate) fn parse_native<let L: u32>(text: BoundedVec<u8, L>, single: bool) -> (bool, bool, u64) {
    let (valid, nan, bits, _) = ranked(text, single);
    (valid, nan, bits)
}

unconstrained fn image_hint<let L: u32>(p: Parts<L>, single: bool) -> u64 {
    if p.valid { rational_image(p, single) } else { 0 }
}

unconstrained fn rational_image<let L: u32>(parts: Parts<L>, single: bool) -> u64 {
    let valid = parts.valid;
    let nonzero = parts.significant > 0;
    let effective = parts.effective;
    let order = effective + parts.significant as i32;
    // At most L decimal digits, 325 decimal places of scale, and two
    // significand widths for the rounding. Consume 18 digits per limb.
    let mut n: [u32; (4 * L + 1280) / 32] = [0; (4 * L + 1280) / 32];
    let mut chunk: u64 = 0;
    let mut multiplier: u64 = 1;
    let digits = decimal_digits(parts.mantissa);
    for i in 0..L {
        if i < parts.count {
            let digit = if L > FIELD_DIGITS { parts.digits[i] } else { digits[parts.count - 1 - i] };
            chunk = chunk * 10 + digit as u64;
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
    if too_large & nonzero { if single { 0x7f800000 } else { 0x7ff0000000000000 } }
    else if too_small | !nonzero { 0 } else { rounded_bits(n, denominator, single) }
}

pub(crate) fn ranked<let L: u32>(text: BoundedVec<u8, L>, single: bool) -> (bool, bool, u64, u8) {
    ranked_parts(parts(text), single)
}

// Verify a nonnegative candidate, including the side of its rounding
// interval needed by MIN and MAX when comparing exact and IEEE terms.
pub(crate) fn checked_image<let L: u32>(p: Parts<L>, bits: u64, single: bool) -> u8 {
    let infinity: u64 = if single { 0x7f800000 } else { 0x7ff0000000000000 };
    let one: u64 = if single { 0x3f800000 } else { 0x3ff0000000000000 };
    // The value is below 10^order and at least a tenth of it.
    let order = p.effective + p.significant as i32;
    let empty = !p.valid | (p.significant == 0);
    let tiny = !empty & (order < if single { -45 } else { -325 });
    let huge = !empty & (order > if single { 39 } else { 309 });
    let direct = empty | tiny | huge;
    if direct { assert(bits == if huge { infinity } else { 0 }, "extreme IEEE image"); }
    let checked = if direct { one } else { bits };
    let side = if L <= FIELD_DIGITS {
        mantissa_position(if direct { 1 } else { p.mantissa }, if direct { 0 } else { p.effective }, checked, single)
    } else if L > MAX_DIGITS {
        // The holder refuses such a number.
        assert(direct | (p.count <= MAX_DIGITS), "decimal digits");
        let mut digits: [u8; MAX_DIGITS] = [0; MAX_DIGITS];
        for i in 0..MAX_DIGITS { if i < L { digits[i] = p.digits[i]; } }
        let e = if direct { 0 } else { p.effective - (MAX_DIGITS - p.count) as i32 };
        digits_position(digits, direct, e, checked, single)
    } else {
        // The digits after p.count are zero. Read all places as one mantissa. Its
        // significant digits are then at most their count, so 10^-order bounds e.
        let e = if direct { 0 } else { p.effective - (L - p.count) as i32 };
        digits_position(p.digits, direct, e, checked, single)
    };
    if empty { 1 } else if tiny { 2 } else if huge { 0 } else { side }
}

pub(crate) fn ranked_parts<let L: u32>(parts: Parts<L>, single: bool) -> (bool, bool, u64, u8) {
    let negative = parts.negative;
    let valid = parts.valid;
    // Safety: the constrained parser fixes the digits and decimal exponent.
    // checked_image accepts exactly one candidate for them, including at
    // zero, halfway points and overflow.
    let raw = unsafe { image_hint(parts, single) };
    let position = checked_image(parts, raw, single);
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
fn decimal_promotions_match_the_rational_rounding() {
    let check = |n: u128, scale: u32, single: bool| {
        // Safety: the test compares against the unconstrained rounding.
        let expected = unsafe { decimal_hint(n, scale, single) };
        assert_eq(from_decimal(n, scale, false, single), expected);
    };
    for i in 0..2 {
        let single = i == 1;
        check(0, 0, single);
        check(0, 0xffffffff, single);
        check(10000000596046448, 16, single);
        check(10000000596046447, 16, single);
        check(9007199254740993, 0, single);
        check(0x80000000000000000000000000000000, 0, single);
        check(0xffffffffffffffffffffffffffffffff, 0, single);
        check(0xffffffffffffffffffffffffffffffff, 364, single);
        check(0xffffffffffffffffffffffffffffffff, 365, single);
        check(1, 72, single);
        check(1, 45, single);
        check(1, 364, single);
        check(1, 0xffffffff, single);
        check(24703282292062327, 340, single);
        check(24703282292062328, 340, single);
        check(11754943508222875, 54, single);
    }
}

fn side<let N: u32>(text: str<N>, bits: u64, single: bool) -> u8 {
    checked_image(parts(BoundedVec::from_parts_unchecked(text.as_bytes(), N)), bits, single)
}

#[test]
fn image_positions_cover_ties_and_both_ends() {
    // 2^24 + 1 is halfway between two binary32 values. The even one wins.
    assert_eq(side("16777217", 0x4b800000, true), 2);
    assert_eq(side("16777219", 0x4b800002, true), 0);
    assert_eq(side("16777216", 0x4b800000, true), 1);
    assert_eq(side("16777216.0000000000000001", 0x4b800000, true), 2);
    assert_eq(side("16777215.9999999999999999", 0x4b800000, true), 0);
    // Half the smallest subnormal and the edge of the finite range.
    assert_eq(side("2.4703282292062327e-324", 0, false), 2);
    assert_eq(side("2.4703282292062328e-324", 1, false), 0);
    assert_eq(side("1.7976931348623158e308", 0x7fefffffffffffff, false), 2);
    assert_eq(side("1.7976931348623159e308", 0x7ff0000000000000, false), 0);
    assert_eq(side("3.4028235677973366e38", 0x7f7fffff, true), 2);
    assert_eq(side("3.4028235677973367e38", 0x7f800000, true), 0);
    assert_eq(side("7.0e-46", 0, true), 2);
    assert_eq(side("7.1e-46", 1, true), 0);
    // Values decided by their decimal order alone.
    assert_eq(side("9e39", 0x7f800000, true), 0);
    assert_eq(side("9e-47", 0, true), 2);
    assert_eq(side("0e99999", 0, false), 1);
    assert_eq(side("1e-99999", 0, false), 2);
    assert_eq(side("1e99999", 0x7ff0000000000000, false), 0);
}

// 1 followed by zeros and scaled back to one.
fn long_side<let L: u32>(bits: u64) -> u8 {
    let mut text: [u8; L] = [48; L];
    let zeros = L - 6;
    text[0] = 49;
    text[L - 5] = 101;
    text[L - 4] = 45;
    text[L - 3] = (zeros / 100) as u8 + 48;
    text[L - 2] = (zeros / 10 % 10) as u8 + 48;
    text[L - 1] = (zeros % 10) as u8 + 48;
    checked_image(parts(BoundedVec::from_parts_unchecked(text, L)), bits, false)
}

#[test]
fn long_mantissas_use_every_limb() {
    assert_eq(long_side::<72>(0x3ff0000000000000), 1);
    assert_eq(long_side::<73>(0x3ff0000000000000), 1);
    assert_eq(long_side::<137>(0x3ff0000000000000), 1);
    assert_eq(long_side::<160>(0x3ff0000000000000), 1);
    assert_eq(long_side::<256>(0x3ff0000000000000), 1);
    assert_eq(long_side::<257>(0x3ff0000000000000), 1);
    assert_eq(long_side::<512>(0x3ff0000000000000), 1);
    assert_eq(long_side::<513>(0x3ff0000000000000), 1);
}

fn padded<let L: u32, let N: u32>(text: str<N>, bits: u64, single: bool) -> u8 {
    let bytes = text.as_bytes();
    let mut out: [u8; L] = [0; L];
    for i in 0..N { out[i] = bytes[i]; }
    checked_image(parts(BoundedVec::from_parts_unchecked(out, N)), bits, single)
}

fn whole<let L: u32>(first: u8, zeros: u32, bits: u64) -> u8 {
    let mut text: [u8; L] = [0; L];
    text[0] = first;
    for i in 1..L { if i <= zeros { text[i] = 48; } }
    checked_image(parts(BoundedVec::from_parts_unchecked(text, zeros + 1)), bits, false)
}

// The smallest and largest finite values and the first beyond them.
#[test]
fn widest_images_cover_the_whole_range() {
    assert_eq(whole::<312>(49, 308, 0x7fe1ccf385ebc8a0), 0);
    assert_eq(whole::<600>(49, 308, 0x7fe1ccf385ebc8a0), 0);
    assert_eq(whole::<312>(50, 308, 0x7ff0000000000000), 0);
    assert_eq(whole::<600>(49, 599, 0x7ff0000000000000), 0);
    assert_eq(padded::<312, 23>("2.4703282292062327e-324", 0, false), 2);
    assert_eq(padded::<512, 23>("2.4703282292062328e-324", 1, false), 0);
    assert_eq(padded::<512, 22>("1.7976931348623158e308", 0x7fefffffffffffff, false), 2);
    assert_eq(padded::<512, 22>("1.7976931348623159e308", 0x7ff0000000000000, false), 0);
    assert_eq(padded::<512, 21>("3.4028235677973366e38", 0x7f7fffff, true), 2);
    assert_eq(padded::<2000, 21>("3.4028235677973367e38", 0x7f800000, true), 0);
    assert_eq(padded::<512, 8>("16777217", 0x4b800000, true), 2);
    assert_eq(padded::<512, 6>("5e-324", 1, false), 2);
}

#[test(should_fail_with="decimal digits")]
fn a_number_above_the_widest_limbs_is_refused() { let _bad = long_side::<600>(0x3ff0000000000000); }

// All nines before a final point round up to the next power of ten.
fn long_integer<let L: u32>(bits: u64) -> u8 {
    let mut text: [u8; L] = [57; L];
    text[L - 1] = 46;
    checked_image(parts(BoundedVec::from_parts_unchecked(text, L)), bits, false)
}

#[test]
fn long_integers_fit_the_scale() {
    let _side = long_integer::<72>(0x4eacfa698c95390c);
    let _side = long_integer::<73>(0x4ee21c81f7dd43a7);
    let _side = long_integer::<137>(0x5c2b843422e3a84d);
    let _side = long_integer::<160>(0x60f2357684599702);
    let _side = long_integer::<161>(0x6126c2d4256ffcc3);
    let _side = long_integer::<256>(0x74e10cb132c2ff63);
    let _side = long_integer::<309>(0x7fe1ccf385ebc8a0);
}

#[test(should_fail_with="IEEE upper midpoint")]
fn long_mantissa_rejects_the_value_below() { let _bad = long_side::<160>(0x3fefffffffffffff); }

#[test(should_fail_with="IEEE lower midpoint")]
fn long_mantissa_rejects_the_value_above() { let _bad = long_side::<256>(0x3ff0000000000001); }

#[test(should_fail_with="IEEE upper midpoint")]
fn widest_mantissa_rejects_the_value_below() { let _bad = long_side::<512>(0x3fefffffffffffff); }

#[test(should_fail_with="IEEE lower midpoint")]
fn widest_mantissa_rejects_the_value_above() { let _bad = long_side::<512>(0x3ff0000000000001); }

#[test(should_fail_with="IEEE upper midpoint")]
fn image_rejects_wrong_candidate() { let _bad = side("2.5", 0x401fffff, true); }

#[test(should_fail_with="IEEE upper midpoint")]
fn image_rejects_the_odd_neighbour_below() { let _bad = side("16777219", 0x4b800001, true); }

#[test(should_fail_with="IEEE lower midpoint")]
fn image_rejects_the_odd_neighbour_above() { let _bad = side("16777217", 0x4b800001, true); }

#[test(should_fail_with="IEEE upper midpoint")]
fn image_rejects_a_finite_value_for_infinity() {
    let _bad = side("1.7976931348623159e308", 0x7fefffffffffffff, false);
}

#[test(should_fail_with="assert_max_bit_size")]
fn image_rejects_a_distant_candidate() { let _bad = side("1e300", 1, false); }

#[test(should_fail_with="extreme IEEE image")]
fn image_rejects_infinity_for_a_vanishing_value() {
    let _bad = side("1e-400", 0x7ff0000000000000, false);
}

#[test(should_fail_with="extreme IEEE image")]
fn image_rejects_a_value_for_an_empty_mantissa() { let _bad = side("e5", 1, false); }

#[test(should_fail_with="positive IEEE image")]
fn image_rejects_hidden_sign() { let _bad = side("1", 0xbf800000, true); }

#[test(should_fail_with="decimal zero image")]
fn image_rejects_a_value_for_a_zero_decimal() { check_decimal(0, 7, 1, false); }

#[test(should_fail_with="IEEE upper midpoint")]
fn wrong_decimal_candidate_below() { check_decimal(10000000596046448, 16, 0x3f800000, true); }

#[test(should_fail_with="IEEE lower midpoint")]
fn wrong_decimal_candidate_above() { check_decimal(10000000596046447, 16, 0x3f800001, true); }

fn valid<let N: u32>(text: str<N>) -> bool {
    let mut raw: [u8; 16] = [0; 16];
    for i in 0..N { raw[i] = text.as_bytes()[i]; }
    parts(BoundedVec::from_parts_unchecked(raw, N)).valid
}

#[test]
fn numeric_grammar_accounts_for_every_byte() {
    assert(valid("+1") & valid("-0") & valid(".5") & valid("5.") & valid("1e5"));
    assert(valid("1E+5") & valid("1.e-5") & valid("-00.10e-007"));
    assert(!valid("") & !valid("+") & !valid(".") & !valid("+.") & !valid("e5"));
    assert(!valid("1e") & !valid("1e+") & !valid("1e+-5") & !valid("1e5.0"));
    assert(!valid("1.2.3") & !valid("1e5e5") & !valid("--1") & !valid("1+1"));
    assert(!valid("1-") & !valid(" 1") & !valid("1a") & !valid("0x1") & !valid("1e 5"));
}

#[test]
fn numeric_digits_skip_the_point() {
    let text = "-003.0405E-2".as_bytes();
    let p = parts(BoundedVec::<u8, 12>::from_array(text));
    assert(p.valid & p.negative & p.point & p.exponent);
    assert_eq((p.mantissa, p.count, p.significant, p.effective), (30405, 8, 5, -6));
    let p = parts(BoundedVec::<u8, 73>::from_array(text));
    assert(p.valid & p.negative & p.point & p.exponent);
    // The sign is a leading zero. Unused places are zero.
    let expected = [0, 0, 0, 3, 0, 4, 0, 5];
    for i in 0..73 { assert_eq(p.digits[i], if i < 8 { expected[i] } else { 0 }); }
    assert_eq((p.count, p.significant, p.effective), (8, 5, -6));
}

#[test]
fn names_of_the_infinities_and_nan() {
    let name = |text: BoundedVec<u8, 6>| special_name(text);
    assert_eq(name(BoundedVec::from_array("INF".as_bytes())), (true, false));
    assert_eq(name(BoundedVec::from_array("+INF".as_bytes())), (true, false));
    assert_eq(name(BoundedVec::from_array("-INF".as_bytes())), (true, false));
    assert_eq(name(BoundedVec::from_array("NaN".as_bytes())), (false, true));
    assert_eq(name(BoundedVec::from_array("INFx".as_bytes())), (false, false));
    assert_eq(name(BoundedVec::from_array("-INFx".as_bytes())), (false, false));
    assert_eq(name(BoundedVec::from_array([73, 78, 70, 0])), (false, false));
    assert_eq(name(BoundedVec::from_array("-NaN".as_bytes())), (false, false));
    assert_eq(name(BoundedVec::from_array("NAN".as_bytes())), (false, false));
    assert_eq(name(BoundedVec::new()), (false, false));
    assert_eq(special_name(BoundedVec::<u8, 3>::from_array("INF".as_bytes())), (true, false));
}
