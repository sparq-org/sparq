//! Exact comparison of ORDER BY numerics. The signed suite key supplies
//! candidate IEEE bits. A spelling must lie inside their rounding interval,
//! including the asymmetric interval at a power of two.
use crate::term_float::Parts;
use crate::suite_constants::{CLASS_DOUBLE, CLASS_NONE, CLASS_UNREPRESENTABLE};
use crate::ops_closed_numeric::PREFIX;

// Magnitudes in radix 10^18, least significant limb first. Scaling by
// 10^1080 represents every binary64 midpoint exactly (down to 2^-1075).
// Even 2^1025 * 10^1080 fits in 78 limbs. These are IEEE format constants,
// independent of the public number of lexical bytes.
type Magnitude = [u64; 78];
global BASE: u128 = 1000000000000000000;

pub(crate) struct Number {
    // NaN, -INF, negative finite, zero, positive finite, +INF.
    kind: u8,
    magnitude: Magnitude,
}

pub(crate) fn empty() -> Number {
    Number { kind: 3, magnitude: [0; 78] }
}

fn multiply(a: Magnitude, factor: u64) -> Magnitude {
    let mut carry: u128 = 0;
    let mut result = [0; 78];
    for i in 0..78 {
        let product = a[i] as u128 * factor as u128 + carry;
        carry = product / BASE;
        result[i] = (product - carry * BASE) as u64;
    }
    assert(carry == 0, "IEEE product");
    result
}

// 5^1080 = 10^1080 * 2^-1080. Store every 54th power of two, then
// select the remaining factor with a single bounded shift.
fn powers() -> [Magnitude; 38] {
    let mut table = [[0_u64; 78]; 38];
    let mut x = [0_u64; 78];
    x[0] = 1;
    for _ in 0..40 { x = multiply(x, 7450580596923828125); } // 5^27
    for i in 0..38 {
        if i > 0 { x = multiply(x, 1 << 54); }
        table[i] = x;
    }
    table
}

fn magnitude_cmp(a: Magnitude, b: Magnitude) -> (bool, bool) {
    let mut less = false;
    let mut equal = true;
    for i in 0..78 {
        less = less | (equal & (a[77-i] < b[77-i]));
        equal = equal & (a[77-i] == b[77-i]);
    }
    (less, equal)
}

pub(crate) fn compare(a: Number, b: Number) -> (bool, bool) {
    let (lt, eq) = magnitude_cmp(a.magnitude, b.magnitude);
    let finite_nonzero = (a.kind == 2) | (a.kind == 4);
    let smaller = if a.kind == 2 { !lt & !eq } else { lt };
    ((a.kind < b.kind) | ((a.kind == b.kind) & finite_nonzero & smaller),
        (a.kind == b.kind) & (!finite_nonzero | eq))
}

// Convert decimal spelling directly, without truncating after 18 places.
fn lexical<let L: u32>(p: Parts<L>, effective: i32) -> Magnitude {
    assert((effective >= -1080) & (effective <= 309));
    let shift = (1080 + effective) as u32;
    let mut limb = shift / 18;
    let mut place: u64 = 1;
    for i in 0..18 {
        if i < shift % 18 { place = place * 10; }
    }
    let mut out = [0_u64; 78];
    assert((p.significant <= p.count) & (p.count <= L), "numeric digit count");
    for i in 0..L {
        let active = i < p.significant;
        let index = if active { p.count - 1 - i } else { 0 };
        let target = if active { limb } else { 0 };
        assert((index < L) & (target < 78), "numeric digit index");
        let digit = if active { p.digits[index] } else { 0 };
        out[target] = out[target] + digit as u64 * place;
        let carry = place == 100000000000000000;
        place = if carry { 1 } else { place * 10 };
        limb = limb + carry as u32;
    }
    out
}

// Midpoints in quarter ulps for a nonnegative candidate. At the origin
// the upper midpoint is half the smallest subnormal. Overflow uses the
// virtual successor of the largest finite value with an even significand.
pub(crate) struct Interval {
    pub(crate) lower: u64, pub(crate) upper: u64, center: u64,
    pub(crate) shift: i32, pub(crate) even: bool, pub(crate) infinite: bool,
}

pub(crate) fn interval(bits: u64, single: bool) -> Interval {
    let infinity: u64 = if single { 0x7f800000 } else { 0x7ff0000000000000 };
    assert(bits <= infinity, "positive IEEE image");
    let width: u64 = if single { 23 } else { 52 };
    let leading = 1_u64 << width;
    let max: u32 = if single { 255 } else { 2047 };
    let exponent = (bits >> width) as u32;
    let fraction = bits & (leading - 1);
    let infinite = exponent == max;
    let m = if infinite { 2 * leading }
        else if exponent == 0 { fraction } else { leading + fraction };
    let e = if infinite { max - 1 } else if exponent == 0 { 1 } else { exponent };
    let shift = e as i32 - if single { 152 } else { 1077 };
    let narrow = (fraction == 0) & (exponent > 1) & !infinite;
    let lower = if m == 0 { 0 } else { 4 * m - if narrow { 1 } else { 2 } };
    Interval { lower, center: 4 * m, upper: 4 * m + 2, shift, even: (m & 1) == 0, infinite }
}

fn rounded(x: Magnitude, bits: u64, single: bool) -> (Magnitude, bool) {
    let bounds = interval(bits, single);
    let shift = (bounds.shift + 1080) as u32;
    let table = comptime { powers() };
    assert(shift / 54 < 38);
    let unit = multiply(table[shift / 54], 1_u64 << (shift % 54) as u64);
    let lower = bounds.lower;
    let upper = bounds.upper;
    let infinite = bounds.infinite;
    let (below, at_lower) = magnitude_cmp(x, multiply(unit, lower));
    let (above, at_upper) = magnitude_cmp(multiply(unit, upper), x);
    let even = bounds.even;
    assert(!below & (!at_lower | even), "IEEE lower midpoint");
    assert(infinite | (!above & (!at_upper | even)), "IEEE upper midpoint");
    (multiply(unit, bounds.center), infinite)
}

// Verify a nonnegative candidate, including the side of its rounding
// interval needed by MIN and MAX when comparing exact and IEEE terms.
// The significant part has no leading zeros. At an ordinary exponent
// every digit is within the fixed decimal scale used by rounded().
pub(crate) fn checked_image<let L: u32>(p: Parts<L>, bits: u64, single: bool) -> u8 {
    let infinity: u64 = if single { 0x7f800000 } else { 0x7ff0000000000000 };
    let order = p.effective + p.significant as i32;
    if !p.valid | (p.significant == 0) {
        assert(bits == 0, "empty IEEE image");
        1
    } else if order < -325 {
        assert(bits == 0, "tiny IEEE image");
        2
    } else if order > 309 {
        assert(bits == infinity, "huge IEEE image");
        0
    } else {
        let x = lexical(p, p.effective);
        let (image, infinite) = rounded(x, bits, single);
        let (less, equal) = magnitude_cmp(x, image);
        if infinite | less { 0 } else if equal { 1 } else { 2 }
    }
}

fn finite(negative: bool, zero: bool, infinite: bool, magnitude: Magnitude) -> Number {
    let kind = if infinite { if negative { 1 } else { 5 } }
        else if zero { 3 } else if negative { 2 } else { 4 };
    Number { kind, magnitude }
}

// ABS has the arithmetic domain and refuses a valid operand outside it. Raw
// ordering also admits such decimal and integer values.
fn arithmetic<let L: u32>(p: Parts<L>) -> (bool, bool) {
    let mut mantissa: u128 = 0;
    let limit: u128 = (1_u128 << 127) - (!p.negative) as u128;
    let mut fits = true;
    for i in 0..L {
        if i < p.count {
            let digit = p.digits[i] as u128;
            fits = fits & (mantissa <= (limit - digit) / 10);
            if fits { mantissa = mantissa * 10 + digit; }
        }
    }
    (fits, fits & (mantissa == (1_u128 << 127)))
}

fn exact<let L: u32, let M: u32>(
    p: Parts<L>, magnitude: Magnitude, absolute: bool, minima: [u64; M],
) -> Number {
    let (fits, overflow) = if absolute { arithmetic(p) } else { (true, false) };
    assert(fits, "exact number range");
    let mut number = finite(p.negative & !absolute, p.significant == 0, false, magnitude);
    if overflow {
        // abs(i128::MIN) promotes to double. The last table entry
        // includes all remaining scales if they round to zero.
        assert(p.effective <= 0, "decimal scale");
        let scale = (-p.effective) as u32;
        let index = if scale < M { scale } else { M - 1 };
        assert(index < M, "decimal ABS index");
        let bits = minima[index];
        let (rounded_abs, infinite) = rounded(magnitude, bits, false);
        number = finite(false, bits == 0, infinite, rounded_abs);
    }
    number
}

// Both exact order and the IEEE rounding proof consume the same decimal
// limbs. Extreme IEEE exponents are checked directly against zero/infinity.
pub(crate) fn parse<let L: u32, let M: u32>(
    p: Parts<L>, floating: bool, single: bool, absolute: bool, minima: [u64; M],
    class: u8, key: Field,
) -> (bool, Number) {
    let order = p.effective + p.significant as i32;
    let nonzero = p.significant != 0;
    let huge = p.inf | (nonzero & (order > 309));
    let tiny = !p.inf & (!nonzero | (order < -325));
    let skip = floating & (huge | tiny | !p.valid);
    let mut digits = p;
    if skip {
        digits.significant = 0;
        digits.effective = 0;
    }
    let x = lexical(digits, digits.effective);
    let mut result = empty();
    if !floating {
        (true, exact(p, x, absolute, minima))
    } else {
        if p.nan {
            assert(class == CLASS_UNREPRESENTABLE, "IEEE NaN");
            result.kind = 0;
        } else if p.inf | p.valid {
            assert(class == CLASS_DOUBLE, "IEEE key class");
            let wide = crate::expr_open::ieee_bits(key - CLASS_DOUBLE as Field * PREFIX);
            let magnitude = wide & 0x7fffffffffffffff;
            assert((wide >> 63) == (p.negative & (magnitude != 0)) as u64, "IEEE sign");
            let bits = if single { crate::expr_open::single_bits(magnitude) as u64 } else { magnitude };
            if huge | tiny {
                let inf: u64 = if single { 0x7f800000 } else { 0x7ff0000000000000 };
                assert(bits == if huge { inf } else { 0 }, "IEEE extreme");
                result = finite(p.negative & !absolute, tiny, huge, [0; 78]);
            } else {
                let (value, infinite) = rounded(x, bits, single);
                result = finite(p.negative & !absolute, bits == 0, infinite, value);
            }
        } else {
            assert(class == CLASS_NONE, "IEEE invalid");
        }
        (p.nan | p.inf | p.valid, result)
    }
}

fn check<let L: u32>(text: [u8; L], bits: u64, single: bool) -> Number {
    let p = crate::term_float::parts(std::collections::bounded_vec::BoundedVec::from_parts_unchecked(text, L));
    assert(p.valid);
    let (value, infinite) = rounded(lexical(p, p.effective), bits, single);
    finite(p.negative, bits == 0, infinite, value)
}

#[test]
fn order_profile_ieee_rounding() {
    let smallest = check("4.9406564584124654e-324".as_bytes(), 1, false);
    let zero = check("2.4e-324".as_bytes(), 0, false);
    assert(compare(zero, smallest).0);
    let tiny = check("1.401298464324817e-45".as_bytes(), 1, true);
    assert(compare(smallest, tiny).0);
    let max = check("1.7976931348623157e308".as_bytes(), 0x7fefffffffffffff, false);
    let overflow = check("1.7976931348623159e308".as_bytes(), 0x7ff0000000000000, false);
    assert(compare(max, overflow).0);
    let midpoint = check("1.000000059604644775390625".as_bytes(), 0x3f800000, true);
    let one = check("0.9999999701976776123046875".as_bytes(), 0x3f800000, true);
    assert(compare(midpoint, one).1);
    let above = check("1.000000059604644775390626".as_bytes(), 0x3f800001, true);
    assert(compare(one, above).0);
}

#[test(should_fail_with = "IEEE lower midpoint")]
fn order_profile_reject_odd_midpoint() {
    let _bad = check("1.000000059604644775390625".as_bytes(), 0x3f800001, true);
}

#[test(should_fail_with = "IEEE upper midpoint")]
fn order_profile_reject_double_rounding() {
    let _bad = check("4611686293305294849".as_bytes(), 0x5e800000, true);
}

// Even a well-shaped comparison key committed alongside the spelling must
// prove the rounding relation. Supply the suite key for 1.0 against 0.1.
#[test(should_fail_with = "IEEE lower midpoint")]
fn order_profile_reject_supplied_ieee_key() {
    let p = crate::term_float::parts(std::collections::bounded_vec::BoundedVec::from_parts_unchecked(
        "0.1".as_bytes(), 3,
    ));
    let payload: Field = 0xbff0000000000000 * 0x100000000000000000000000000000000000000000000;
    let _bad = parse(p, true, false, false, [0], CLASS_DOUBLE, CLASS_DOUBLE as Field * PREFIX + payload);
}
