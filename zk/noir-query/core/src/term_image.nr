//! Exact IEEE rounding of a decimal n * 10^e by one integer division.
//! With s the power of two of a quarter ulp of the candidate, the circuit
//! proves v = floor(n * 10^e / 2^s) and whether the division is exact, then
//! compares v with the midpoints. Clearing the negative powers leaves
//!     e <  0:  v * 5^-e * 2^B + r = n * 2^(B - s + e)
//!     e >= 0:  n * 5^e  * 2^B - r = v * 2^(B + s - e)
//! where r is below the divisor. Both sides are integers in 120-bit limbs.
//! B is a whole number of limbs that keeps every honest power nonnegative.
use crate::term_number::FIELD_DIGITS;

global RADIX: Field = 0x1000000000000000000000000000000;
global INVERSE: Field = 1 / RADIX;

// The low 120 bits of a value below 2^(120 + H), and the rest.
fn split<let H: u32>(value: Field) -> (Field, Field) {
    // Safety: both parts are range checked and their recomposition stays
    // below the field modulus, so the split is unique.
    let low = unsafe { low_limb(value) };
    low.assert_max_bit_size::<120>();
    let high = (value - low) * INVERSE;
    high.assert_max_bit_size::<H>();
    (low, high)
}

unconstrained fn low_limb(value: Field) -> Field {
    let bytes = value.to_le_bytes::<32>();
    let mut low: Field = 0;
    for i in 0..15 { low = low * 256 + bytes[14 - i] as Field; }
    low
}

// Successive powers of factor^2 as 120-bit limbs.
comptime fn power_table<let A: u32, let T: u32>(factor: u64) -> [[Field; T]; A] {
    let mut table = [[0; T]; A];
    let mut x = [0_u64; 2 * T];
    x[0] = 1;
    for a in 0..A {
        for t in 0..T {
            table[a][t] = x[2 * t] as Field + x[2 * t + 1] as Field * 0x1000000000000000;
        }
        for _ in 0..2 {
            let mut carry: u128 = 0;
            for i in 0..2 * T {
                let product = x[i] as u128 * factor as u128 + carry;
                x[i] = (product % 0x1000000000000000) as u64;
                carry = product / 0x1000000000000000;
            }
            assert((a + 1 == A) | (carry == 0));
        }
    }
    table
}

// The compiler shares a hint between two equal checks, unless the hint copies an
// array that it is given.
unconstrained fn normalize<let K: u32>(value: [Field; K]) -> [Field; K] {
    let mut out = [0; K];
    let mut carry: Field = 0;
    for i in 0..K {
        let sum = value[i] + carry;
        out[i] = low_limb(sum);
        carry = (sum - out[i]) * INVERSE;
    }
    out
}

unconstrained fn at_most<let K: u32>(a: [Field; K], b: [Field; K]) -> bool {
    let mut result = true;
    for i in 0..K {
        if a[i] != b[i] { result = a[i].lt(b[i]); }
    }
    result
}

unconstrained fn difference<let K: u32>(a: [Field; K], b: [Field; K]) -> [Field; K] {
    let mut out = [0; K];
    let mut borrow: Field = 0;
    for i in 0..K {
        let take = b[i] + borrow;
        let short = a[i].lt(take);
        out[i] = a[i] - take + if short { RADIX } else { 0 };
        borrow = short as Field;
    }
    out
}

// The product and whether it exceeds the capacity.
unconstrained fn times<let K: u32>(a: [Field; K], factor: Field) -> ([Field; K], bool) {
    let mut out = [0; K];
    let mut carry: Field = 0;
    for i in 0..K {
        let sum = a[i] * factor + carry;
        out[i] = low_limb(sum);
        carry = (sum - out[i]) * INVERSE;
    }
    (out, carry != 0)
}

// The quotient, searched upwards from a lower bound, with its remainder
// and the slack below the divisor.
unconstrained fn divide<let N: u32, let K: u32, let T: u32, let O: u32>(
    n: [Field; N], negative: bool, limbs: [Field; T], small: Field, place: [bool; K], part: Field,
    divisor: [Field; K], from: u64, bits: u32,
) -> (Field, [Field; K], [Field; K]) {
    let mut dividend = [0; K];
    for i in 0..K {
        for j in 0..N {
            if negative {
                if i >= j { dividend[i] += n[j] * place[i - j] as Field * part; }
            } else if (i >= j + O) & (i < T + j + O) {
                dividend[i] += low_limb(n[j] * small) * limbs[i - j - O];
                if i + 1 < K { dividend[i + 1] += (n[j] * small - low_limb(n[j] * small)) * INVERSE * limbs[i - j - O]; }
            }
        }
    }
    let dividend = normalize(dividend);
    let divisor = normalize(divisor);
    // Start a little lower, so a wrong candidate meets the midpoint check.
    let mut quotient = if from < 4 { 0 } else { (from - 4) as Field };
    for i in 0..bits {
        let next = quotient + (1_u64 << (bits - 1 - i) as u64) as Field;
        let (product, large) = times(divisor, next);
        if !large & at_most(product, dividend) { quotient = next; }
    }
    let rest = difference(dividend, times(divisor, quotient).0);
    let mut one = [0; K];
    one[0] = 1;
    (quotient, rest, difference(difference(divisor, rest), one))
}

fn integer(value: i32) -> Field {
    value as u32 as Field - if value < 0 { 0x100000000 } else { 0 }
}

fn power5(exponent: u32) -> Field {
    let mut powers: [Field; 32] = [1; 32];
    for i in 1..32 { powers[i] = powers[i - 1] * 5; }
    powers[exponent]
}

// Midpoints in quarter ulps for a nonnegative candidate. At the origin
// the upper midpoint is half the smallest subnormal. Overflow uses the
// virtual successor of the largest finite value with an even significand.
struct Interval {
    lower: u64, upper: u64, center: u64,
    shift: i32, even: bool, infinite: bool,
}

fn interval(bits: u64, single: bool) -> Interval {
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

// n holds N limbs of 120 bits and is not zero. The caller bounds n * 10^e
// so that every honest product fits in K limbs. Any other candidate can
// only fail. Returns the side of the image: 0 below, 1 equal, 2 above.
fn position<let N: u32, let K: u32, let A: u32, let T: u32, let O: u32>(
    n: [Field; N], e: i32, bits: u64, single: bool, table: [[Field; T]; A],
) -> u8 {
    std::static_assert(K >= T + O, "power limbs");
    let bounds = interval(bits, single);
    let negative = e < 0;
    let e = integer(e);
    let k = (if negative { -e } else { e }) as u32;
    let row = k / 32;
    assert(row < A, "decimal exponent");
    let limbs = table[row];
    let small = power5(k % 32);
    let net = integer(bounds.shift) - e;
    // Either width excludes a negative shift. The limb index is checked below.
    let shift = (120 * O) as Field + if negative { -net } else { net };
    if K > 19 { shift.assert_max_bit_size::<12>(); } else { shift.assert_max_bit_size::<11>(); }
    let shift = shift as u32;
    let whole = shift / 120;
    assert(whole < K, "IEEE scale");
    let mut place = [false; K];
    for i in 0..K { place[i] = whole == i; }
    let part_bits = ((shift - whole * 120) as Field).to_le_bits::<7>();
    let mut part: Field = 1;
    let mut factor: Field = 2;
    for i in 0..7 {
        part = part * if part_bits[i] { factor } else { 1 };
        factor = factor * factor;
    }
    let mut divisor = [0; K];
    for i in 0..K {
        let power = if i < O { 0 } else if i - O < T { limbs[i - O] * small } else { 0 };
        divisor[i] = if negative { power } else { place[i] as Field * part };
    }
    // Safety: the division identity, the remainder's range and the slack
    // identity below determine all three results.
    let (quotient, rest, slack) = unsafe {
        divide::<N, K, T, O>(n, negative, limbs, small, place, part, divisor, bounds.lower, if bounds.infinite { 60 } else { 4 })
    };
    quotient.assert_max_bit_size::<60>();
    // Multiply the shorter operands first. Their limbs stay normalized.
    let mut left = [0; N + 1];
    let mut right = [0; N + 1];
    let mut carry_left: Field = 0;
    let mut carry_right: Field = 0;
    for j in 0..N {
        let v = if j == 0 { quotient } else { 0 };
        let (low, high) = split::<72>((if negative { v } else { n[j] }) * small + carry_left);
        left[j] = low;
        carry_left = high;
        let (low, high) = split::<120>((if negative { n[j] } else { v }) * part + carry_right);
        right[j] = low;
        carry_right = high;
    }
    left[N] = carry_left;
    right[N] = carry_right;
    let mut carry: Field = 0;
    let mut slack_carry: Field = 0;
    let mut total: Field = 0;
    let mut lost: Field = 0;
    for i in 0..K + N + 1 {
        let mut sum: Field = 0;
        let mut shifted: Field = 0;
        for j in 0..N + 1 {
            if (i >= j + O) & (i < T + j + O) { sum = sum + left[j] * limbs[i - j - O]; }
            if (i >= j) & (i < K + j) { shifted = shifted + right[j] * place[i - j] as Field; }
        }
        if i < K {
            rest[i].assert_max_bit_size::<120>();
            slack[i].assert_max_bit_size::<120>();
            // Below 2^245 in absolute value, so an exact multiple of the
            // radix in the field is one over the integers.
            carry = (sum - shifted + (if negative { rest[i] } else { -rest[i] }) + carry) * INVERSE;
            (carry + 0x20000000000000000000000000000000).assert_max_bit_size::<126>();
            slack_carry = (rest[i] + slack[i] + (i == 0) as Field - divisor[i] + slack_carry) * INVERSE;
            (slack_carry + 0x2000000000000000000).assert_max_bit_size::<74>();
            total = total + rest[i];
        } else {
            // Nonnegative limbs past the capacity.
            lost = lost + sum + shifted;
        }
    }
    assert(lost == 0, "IEEE product");
    assert(carry == 0, "IEEE quotient");
    assert(slack_carry == 0, "IEEE remainder");
    let exact = total == 0;
    let v = quotient as u64;
    let even = bounds.even;
    assert((v >= bounds.lower) & ((v != bounds.lower) | !exact | even), "IEEE lower midpoint");
    assert(bounds.infinite | (v < bounds.upper) | ((v == bounds.upper) & exact & even), "IEEE upper midpoint");
    if bounds.infinite | (v < bounds.center) { 0 }
    else if (v == bounds.center) & exact { 1 }
    else { 2 }
}

// At most 128 bits of magnitude at a scale of at most 364.
pub(crate) fn decimal_position(n: u128, scale: u32, bits: u64, single: bool) -> u8 {
    let table = comptime { power_table::<13, 8>(152587890625) };
    let (low, high) = split::<8>(n as Field);
    position::<2, 10, 13, 8, 2>([low, high], -(scale as i32), bits, single, table)
}

// The most decimal digits of a number whose IEEE image can be checked. The
// exact expansion of a finite binary64 value has fewer than 310 whole digits.
pub(crate) global MAX_DIGITS: u32 = 512;

// A nonzero mantissa of at most FIELD_DIGITS digits.
pub(crate) fn mantissa_position(mantissa: Field, e: i32, bits: u64, single: bool) -> u8 {
    let table = comptime { power_table::<13, 8>(152587890625) };
    let (low, high) = split::<120>(mantissa);
    position::<2, 10, 13, 8, 2>([low, high], e, bits, single, table)
}

// The mantissa of L decimal digits, with unused trailing digits zero.
// The value one replaces them where the caller decides the image directly.
pub(crate) fn digits_position<let L: u32>(
    digits: [u8; L], one: bool, e: i32, bits: u64, single: bool,
) -> u8 {
    std::static_assert((L > FIELD_DIGITS) & (L <= MAX_DIGITS), "decimal digits");
    if L <= 160 {
        let table = comptime { power_table::<16, 10>(152587890625) };
        let chunks = comptime { power_table::<8, 8>(1000000000000000000) };
        position::<5, 14, 16, 10, 4>(mantissa(digits, one, chunks), e, bits, single, table)
    } else if L <= 256 {
        let table = comptime { power_table::<19, 12>(152587890625) };
        let chunks = comptime { power_table::<8, 8>(1000000000000000000) };
        position::<8, 19, 19, 12, 7>(mantissa(digits, one, chunks), e, bits, single, table)
    } else {
        let table = comptime { power_table::<27, 17>(152587890625) };
        let chunks = comptime { power_table::<15, 15>(1000000000000000000) };
        position::<15, 27, 27, 17, 10>(mantissa(digits, one, chunks), e, bits, single, table)
    }
}

fn chunk<let L: u32>(digits: [u8; L], skip: u32, width: u32) -> Field {
    let mut value: Field = 0;
    for i in 0..L {
        if (i + skip < L) & (i + skip + width >= L) { value = value * 10 + digits[i] as Field; }
    }
    value
}

// powers[j] is 10^(36j) for the 36-digit chunks counted from the right.
fn mantissa<let L: u32, let N: u32, let J: u32>(
    digits: [u8; L], one: bool, powers: [[Field; J]; J],
) -> [Field; N] {
    std::static_assert(L <= 36 * J, "decimal chunks");
    let mut sums = [0; N];
    for j in 0..J {
        if j * 36 < L {
            let value = chunk(digits, j * 36, 36);
            for i in 0..J {
                if i < N { sums[i] = sums[i] + value * powers[j][i]; }
                else if j * 36 < L { assert(powers[j][i] == 0); }
            }
        }
    }
    let mut out = [0; N];
    let mut carry: Field = 0;
    for i in 0..N {
        let (low, high) = split::<124>(sums[i] + carry);
        out[i] = if one { (i == 0) as Field } else { low };
        carry = high;
    }
    assert(carry == 0, "decimal mantissa");
    out
}
