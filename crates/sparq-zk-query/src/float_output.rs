//! Exact public scale factors for the canonical serialization of IEEE values.
//!
//! Write the value as 4m * 2^(e-54) with m the 53-bit significand and
//! e the unbiased exponent. Its two midpoints have the same scale. For
//! binary32, left-align the significand and midpoint steps by 29 bits.
//! Choose a decimal grid fine enough to contain an integer in the rounding
//! interval. Only floors and integral tests of scaled products by integers
//! below 2^56 are needed (including twice the centre for tie breaking).
use num_bigint::BigUint;
use std::sync::OnceLock;

const MAX: u64 = 1 << 56;

// Continued fractions give adjacent bounding fractions of order MAX.
// If the exact denominator is larger than MAX, no k/m with m <= MAX can
// lie between the lower neighbour and the true value. Their products by m
// thus have the same floor, and the true product is never integral.
fn scale(exponent: i32) -> [u64; 3] {
    let grid = ((exponent * 78913) >> 18) - 17;
    let pow = |base: u32, e: i32| BigUint::from(base).pow(e.max(0) as u32);
    let n = pow(2, exponent - 54) * pow(10, -grid);
    let d = pow(2, 54 - exponent) * pow(10, grid);
    let mut x = n.clone();
    let mut y = d.clone();
    let ((mut a, mut b), (mut c, mut divisor)) = ((0u64, 1u64), (1u64, 0u64));
    let tag = (grid + 325) as u64 * 2;
    loop {
        let quotient = &x / &y;
        if divisor > 0 && quotient > BigUint::from((MAX - b) / divisor) {
            let t = (MAX - b) / divisor;
            let other = (a + t * c, b + t * divisor);
            let ((p, q), (r, s)) = if &d * c < &n * divisor {
                ((c, divisor), other)
            } else {
                (other, (c, divisor))
            };
            assert!(&d * p < &n * q && &n * s < &d * r);
            assert_eq!(
                u128::from(r) * u128::from(q),
                u128::from(p) * u128::from(s) + 1
            );
            assert!(q <= MAX && s <= MAX && q + s > MAX);
            return [p, q, tag];
        }
        let k = u64::try_from(quotient).unwrap();
        (a, c) = (c, a + k * c);
        (b, divisor) = (divisor, b + k * divisor);
        let remainder = x % &y;
        if remainder == BigUint::from(0u32) {
            assert_eq!(&d * c, &n * divisor);
            return [c, divisor, tag + 1];
        }
        (x, y) = (y, remainder);
    }
}

pub(crate) fn scales() -> &'static [[u64; 3]] {
    static TABLE: OnceLock<Vec<[u64; 3]>> = OnceLock::new();
    TABLE.get_or_init(|| (-1022..=1023).map(scale).collect())
}

/// The table of the circuit: the scales of two exponents in each field, with
/// 62 bits for a numerator, 57 for a denominator and one for an exact scale.
/// The circuit computes the decimal grid from the exponent.
pub(crate) fn packed() -> Vec<BigUint> {
    let one = |[p, q, tag]: [u64; 3]| {
        assert!(p < 1 << 62 && q < 1 << 57);
        BigUint::from(p) + ((BigUint::from(q) + (BigUint::from(tag & 1) << 57u32)) << 62u32)
    };
    let pairs = scales().chunks_exact(2);
    pairs
        .map(|pair| one(pair[0]) + (one(pair[1]) << 120u32))
        .collect()
}

pub(crate) fn digest() -> [u8; 32] {
    static HASH: OnceLock<[u8; 32]> = OnceLock::new();
    *HASH.get_or_init(|| {
        let mut hash = blake3::Hasher::new();
        for word in scales().iter().flatten() {
            hash.update(&word.to_le_bytes());
        }
        hash.finalize().into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_substrate::numeric::Num;

    fn canonical(bits: u64, single: bool) -> (String, i32) {
        let (precision, bias, shift) = if single { (23, 127, 29) } else { (52, 1023, 0) };
        let exp = (bits >> precision) as i32;
        let fraction = bits & ((1 << precision) - 1);
        let mantissa = fraction + (u64::from(exp != 0) << precision);
        let [p, q, tag] = scales()[(exp.max(1) - bias + 1022) as usize];
        let mul = |m: u64| {
            let product = u128::from(m << shift) * u128::from(p);
            let divisor = u128::from(q);
            (product / divisor, tag & 1 != 0 && product % divisor == 0)
        };
        let (a, exact_a) = mul(4 * mantissa - if exp > 1 && fraction == 0 { 1 } else { 2 });
        let (b, exact_b) = mul(4 * mantissa + 2);
        let lo = a + u128::from(!exact_a || mantissa & 1 == 1);
        let hi = b - u128::from(exact_b && mantissa & 1 == 1);
        let centre = mul(8 * mantissa).0;
        for digits in (0..=19).rev() {
            let unit = 10u128.pow(digits);
            let near = (centre / unit).div_ceil(2);
            if (lo.div_ceil(unit)..=hi / unit).contains(&near) {
                let n = near.to_string();
                let e = (tag / 2) as i32 - 325 + digits as i32 + n.len() as i32 - 1;
                return (n.trim_end_matches('0').to_owned(), e);
            }
        }
        panic!("no integer in the rounding interval");
    }

    // The circuit checks that the last grid step succeeds and that the next
    // one fails. This decides the fewest digits if the successful steps are
    // the first ones, which only the uneven interval of a power of two could break.
    #[test]
    fn the_successful_steps_of_a_power_of_two_come_first() {
        for (first, single) in [(2, false), (2 + 896, true)] {
            let last = if single { 254 + 896 } else { 2046 };
            for biased in first..=last {
                let [p, q, tag] = scales()[biased - 1];
                let step = if single { 1u64 << 29 } else { 1 };
                let mul = |m: u64| {
                    let product = u128::from(m) * u128::from(p);
                    let divisor = u128::from(q);
                    (product / divisor, tag & 1 != 0 && product % divisor == 0)
                };
                let (a, exact) = mul((1 << 54) - step);
                let low = a + u128::from(!exact);
                let high = mul((1 << 54) + 2 * step).0;
                let twice = mul(1 << 55).0;
                let works: Vec<bool> = (0..20)
                    .map(|digits| {
                        let unit = 10u128.pow(digits);
                        let near = (twice / unit).div_ceil(2) * unit;
                        (low..=high).contains(&near)
                    })
                    .collect();
                assert!(works[0] && !works[19]);
                assert!(works.is_sorted_by(|a, b| a >= b), "exponent {biased}");
            }
        }
    }

    #[test]
    fn the_circuit_computes_the_grid_of_every_exponent() {
        for (i, [_, _, tag]) in scales().iter().enumerate() {
            let biased = i as u64 + 1;
            assert_eq!((biased * 78913 + 12353) >> 18, tag / 2);
        }
        assert_eq!(packed().len(), 1023);
    }

    #[test]
    fn midpoint_intervals_recover_the_canonical_digits() {
        for single in [false, true] {
            let (end, precision) = if single { (255u64, 23) } else { (2047u64, 52) };
            let mask = (1 << precision) - 1;
            let mut sample = 0x22db79ab44561234u64;
            for e in 0..end {
                sample = sample.wrapping_mul(0x5851f42d4c957f2d).wrapping_add(1);
                for m in [0, 1, 2, mask / 2, mask - 1, mask, sample & mask] {
                    let bits = (e << precision) | m;
                    if bits == 0 {
                        continue;
                    }
                    let value = if single {
                        Num::Float(f32::from_bits(bits as u32))
                    } else {
                        Num::Double(f64::from_bits(bits))
                    };
                    let expected = crate::numeric::significant(value);
                    assert_eq!(canonical(bits, single), expected, "bits={bits:x}");
                }
            }
        }
    }
}
