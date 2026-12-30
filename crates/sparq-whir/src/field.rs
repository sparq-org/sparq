//! BN254 `Fr` arithmetic for the hot loops, on top of the arkworks representation.
//!
//! arkworks reduces after every operation and branches on the operands. The loops here
//! add up many products or multiply by one constant many times, so they can reduce
//! once per sum ([`Wide`]) or multiply with a precomputed quotient ([`Factor`]), and
//! [`plus`]/[`minus`] do not branch. Every function returns the same field element as
//! the arkworks operation it replaces, in canonical form unless it says otherwise.

use ark_ff::{BigInt, MontConfig, PrimeField};

use crate::Fr;

pub(crate) type Limbs = [u64; 4];

type Config = ark_bn254::FrConfig;

pub(crate) const P: Limbs = <Config as MontConfig<4>>::MODULUS.0;
pub(crate) const P2: Limbs = add(&P, &P);
const P4: Limbs = add(&P2, &P2);
/// `−p⁻¹ mod 2⁶⁴`.
const INV: u64 = <Config as MontConfig<4>>::INV;
/// `−p⁻¹ mod 2²⁵⁶`.
const NEG_P_INV: Limbs = neg_inverse();

#[inline(always)]
const fn mac(acc: u64, a: u64, b: u64, carry: u64) -> (u64, u64) {
    let t = acc as u128 + a as u128 * b as u128 + carry as u128;
    (t as u64, (t >> 64) as u64)
}

/// `a + b mod 2²⁵⁶`.
#[inline(always)]
pub(crate) const fn add(a: &Limbs, b: &Limbs) -> Limbs {
    let mut out = [0; 4];
    let mut carry = false;
    let mut i = 0;
    while i < 4 {
        let (s, c0) = a[i].overflowing_add(b[i]);
        let (s, c1) = s.overflowing_add(carry as u64);
        out[i] = s;
        carry = c0 | c1;
        i += 1;
    }
    out
}

/// `a − b mod 2²⁵⁶` and whether it borrowed.
#[inline(always)]
pub(crate) const fn sub(a: &Limbs, b: &Limbs) -> (Limbs, bool) {
    let mut out = [0; 4];
    let mut borrow = false;
    let mut i = 0;
    while i < 4 {
        let (s, b0) = a[i].overflowing_sub(b[i]);
        let (s, b1) = s.overflowing_sub(borrow as u64);
        out[i] = s;
        borrow = b0 | b1;
        i += 1;
    }
    (out, borrow)
}

/// `a − m` if `a ≥ m`, else `a`, without a branch.
#[inline(always)]
pub(crate) fn reduce_once(a: &Limbs, m: &Limbs) -> Limbs {
    let (r, borrow) = sub(a, m);
    let keep = (borrow as u64).wrapping_neg();
    std::array::from_fn(|i| (a[i] & keep) | (r[i] & !keep))
}

/// `a·b mod 2²⁵⁶`.
#[inline(always)]
const fn mul_low(a: &Limbs, b: &Limbs) -> Limbs {
    let (r0, c) = mac(0, a[0], b[0], 0);
    let (r1, c) = mac(0, a[1], b[0], c);
    let (r2, c) = mac(0, a[2], b[0], c);
    let r3 = a[3].wrapping_mul(b[0]).wrapping_add(c);
    let (r1, c) = mac(r1, a[0], b[1], 0);
    let (r2, c) = mac(r2, a[1], b[1], c);
    let r3 = a[2].wrapping_mul(b[1]).wrapping_add(c).wrapping_add(r3);
    let (r2, c) = mac(r2, a[0], b[2], 0);
    let r3 = a[1].wrapping_mul(b[2]).wrapping_add(c).wrapping_add(r3);
    let r3 = a[0].wrapping_mul(b[3]).wrapping_add(r3);
    [r0, r1, r2, r3]
}

/// `⌊a·b / 2²⁵⁶⌋` or one less: the low words of the partial products of weight up to
/// `2¹²⁸` are left out, which lowers the product by less than `5·2¹⁹²`.
#[inline(always)]
fn mul_high(a: &Limbs, b: &Limbs) -> Limbs {
    let high = |x: u64, y: u64| (x as u128 * y as u128) >> 64;
    let c = high(a[0], b[2]) + high(a[1], b[1]) + high(a[2], b[0]);
    // Weight 2¹⁹²: only the carries are kept.
    let (t, c0) = mac(c as u64, a[3], b[0], 0);
    let (t, c1) = mac(t, a[2], b[1], 0);
    let (t, c2) = mac(t, a[1], b[2], 0);
    let (_, c3) = mac(t, a[0], b[3], 0);
    let c = c0 as u128 + c1 as u128 + c2 as u128 + c3 as u128 + (c >> 64);
    let (r0, k) = mac(c as u64, a[3], b[1], 0);
    let (r1, k) = mac((c >> 64) as u64, a[3], b[2], k);
    let (r2, r3) = mac(0, a[3], b[3], k);
    let (r0, k) = mac(r0, a[2], b[2], 0);
    let (r1, k) = mac(r1, a[2], b[3], k);
    let (r2, k) = r2.overflowing_add(k);
    let r3 = r3 + k as u64;
    let (r0, k) = mac(r0, a[1], b[3], 0);
    let (r1, k) = r1.overflowing_add(k);
    let (r2, k) = r2.overflowing_add(k as u64);
    [r0, r1, r2, r3 + k as u64]
}

/// Newton iteration from `p⁻¹ mod 2` up to `mod 2²⁵⁶`.
const fn neg_inverse() -> Limbs {
    let zero = [0; 4];
    let two = [2, 0, 0, 0];
    let mut x = [1, 0, 0, 0];
    let mut i = 0;
    while i < 8 {
        x = mul_low(&x, &sub(&two, &mul_low(&P, &x)).0);
        i += 1;
    }
    sub(&zero, &x).0
}

/// A constant factor `w` in ordinary (not Montgomery) form with `⌊w·2²⁵⁶ / p⌋`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Factor {
    w: Limbs,
    quotient: Limbs,
}

impl Factor {
    pub(crate) fn new(w: Fr) -> Self {
        // The Montgomery form is `m = w·2²⁵⁶ mod p`, so the quotient is
        // `(w·2²⁵⁶ − m)/p ≡ −m·p⁻¹ (mod 2²⁵⁶)`.
        Self {
            w: w.into_bigint().0,
            quotient: mul_low(&w.0 .0, &NEG_P_INV),
        }
    }

    /// A value `< 2p` congruent to `x·w`, for any `x < 5p`.
    ///
    /// With `q` the approximate quotient, `x·w/p − q < x/2²⁵⁶ + 1 + 5·2⁻⁶⁴` and
    /// `5p < 0.95·2²⁵⁶`, so `0 ≤ x·w − q·p < 2p` and the low 256 bits determine it.
    /// `x` keeps its representation: Montgomery form in, Montgomery form out.
    #[inline(always)]
    pub(crate) fn mul(&self, x: &Limbs) -> Limbs {
        let q = mul_high(x, &self.quotient);
        sub(&mul_low(x, &self.w), &mul_low(&q, &P)).0
    }

    /// `x·w`.
    #[inline(always)]
    pub(crate) fn times(&self, x: Fr) -> Fr {
        from_limbs(reduce_once(&self.mul(&x.0 .0), &P))
    }
}

/// `a + b` without a branch.
#[inline(always)]
pub(crate) fn plus(a: Fr, b: Fr) -> Fr {
    from_limbs(reduce_once(&add(&a.0 .0, &b.0 .0), &P))
}

/// `a − b` without a branch.
#[inline(always)]
pub(crate) fn minus(a: Fr, b: Fr) -> Fr {
    let (r, borrow) = sub(&a.0 .0, &b.0 .0);
    let mask = (borrow as u64).wrapping_neg();
    from_limbs(add(&r, &std::array::from_fn(|i| P[i] & mask)))
}

/// The element with Montgomery form `x`, which must be below `p`.
#[inline(always)]
pub(crate) fn from_limbs(x: Limbs) -> Fr {
    debug_assert!(sub(&x, &P).1);
    Fr::new_unchecked(BigInt(x))
}

/// A sum of products kept as one 576-bit integer and reduced once at the end.
///
/// Every term is below `2⁵¹²`, so `2⁶⁴` terms cannot overflow.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Wide([u64; 9]);

impl Wide {
    /// `self += a·b`.
    #[inline(always)]
    pub(crate) fn add_product(&mut self, a: &Fr, b: &Fr) {
        let (a, b) = (&a.0 .0, &b.0 .0);
        let mut t = [0u64; 8];
        let mut i = 0;
        while i < 4 {
            let (r0, c) = mac(t[i], a[0], b[i], 0);
            let (r1, c) = mac(t[i + 1], a[1], b[i], c);
            let (r2, c) = mac(t[i + 2], a[2], b[i], c);
            let (r3, c) = mac(t[i + 3], a[3], b[i], c);
            (t[i], t[i + 1], t[i + 2], t[i + 3], t[i + 4]) = (r0, r1, r2, r3, c);
            i += 1;
        }
        let mut carry = false;
        for (x, &y) in self.0.iter_mut().zip(&t) {
            let (s, c0) = x.overflowing_add(y);
            let (s, c1) = s.overflowing_add(carry as u64);
            *x = s;
            carry = c0 | c1;
        }
        self.0[8] += carry as u64;
    }

    /// `self += a`.
    #[inline(always)]
    pub(crate) fn add(&mut self, a: &Fr) {
        self.add_high(&a.0 .0);
    }

    /// `self −= a`.
    #[inline(always)]
    pub(crate) fn sub(&mut self, a: &Fr) {
        self.add_high(&sub(&P, &a.0 .0).0);
    }

    /// `self += x·2²⁵⁶`: a Montgomery form has one factor `2²⁵⁶` less than a product.
    #[inline(always)]
    fn add_high(&mut self, x: &Limbs) {
        let mut carry = false;
        for (y, &x) in self.0[4..].iter_mut().zip(x) {
            let (s, c0) = y.overflowing_add(x);
            let (s, c1) = s.overflowing_add(carry as u64);
            *y = s;
            carry = c0 | c1;
        }
        self.0[8] += carry as u64;
    }

    /// `self += other`.
    pub(crate) fn merge(&mut self, other: &Self) {
        let mut carry = false;
        for (x, &y) in self.0.iter_mut().zip(&other.0) {
            let (s, c0) = x.overflowing_add(y);
            let (s, c1) = s.overflowing_add(carry as u64);
            *x = s;
            carry = c0 | c1;
        }
        debug_assert!(!carry);
    }

    /// The sum as a field element.
    #[inline(always)]
    pub(crate) fn finish(&self) -> Fr {
        let v = &self.0;
        // Montgomery reduction of the low half: `(v[..4] + m·p) / 2²⁵⁶ ≤ p`.
        let mut r = [v[0], v[1], v[2], v[3]];
        for _ in 0..4 {
            let k = r[0].wrapping_mul(INV);
            let (_, c) = mac(r[0], k, P[0], 0);
            let (r0, c) = mac(r[1], k, P[1], c);
            let (r1, c) = mac(r[2], k, P[2], c);
            let (r2, c) = mac(r[3], k, P[3], c);
            r = [r0, r1, r2, c];
        }
        let mut high = v[8];
        let mut carry = false;
        for (x, &y) in r.iter_mut().zip(&v[4..8]) {
            let (s, c0) = x.overflowing_add(y);
            let (s, c1) = s.overflowing_add(carry as u64);
            *x = s;
            carry = c0 | c1;
        }
        high += carry as u64;
        // `2²⁵⁶ < 6p`.
        let r = reduce_once(&reduce_once(&reduce_once(&r, &P4), &P2), &P);
        let low = from_limbs(r);
        if high == 0 {
            return low;
        }
        // `high·2²⁵⁶` in Montgomery form is the Montgomery form of the integer `high`.
        low + Fr::from(high)
    }
}

#[cfg(test)]
mod tests {
    use ark_ff::{One, UniformRand, Zero};

    use super::*;

    fn samples() -> Vec<Fr> {
        let mut rng = ark_std::test_rng();
        let mut values = vec![Fr::zero(), Fr::one(), -Fr::one(), Fr::from(2u64)];
        // Montgomery forms at both ends of the range.
        values.push(from_limbs([1, 0, 0, 0]));
        values.push(from_limbs(sub(&P, &[1, 0, 0, 0]).0));
        values.extend((0..64).map(|_| Fr::rand(&mut rng)));
        values
    }

    #[test]
    fn plus_and_minus_match_the_field() {
        for a in samples() {
            for b in samples() {
                assert_eq!(plus(a, b), a + b);
                assert_eq!(minus(a, b), a - b);
            }
        }
    }

    #[test]
    fn wide_sums_match_the_field() {
        let values = samples();
        let mut all = Wide::default();
        let mut expected = Fr::zero();
        for &a in &values {
            for &b in &values {
                let mut one = Wide::default();
                one.add_product(&a, &b);
                assert_eq!(one.finish(), a * b);
                one.sub(&a);
                one.add(&b);
                assert_eq!(one.finish(), a * b - a + b);
                all.merge(&one);
                expected += a * b - a + b;
                assert_eq!(all.finish(), expected);
            }
        }
        // Long sums of the largest representation.
        let max = from_limbs(sub(&P, &[1, 0, 0, 0]).0);
        let mut sum = Wide::default();
        for i in 1..=200u64 {
            sum.add_product(&max, &max);
            assert_eq!(sum.finish(), max * max * Fr::from(i));
        }
        for _ in 0..20 {
            let copy = sum;
            sum.merge(&copy);
            expected = copy.finish() + copy.finish();
            assert_eq!(sum.finish(), expected);
        }
    }

    #[test]
    fn factor_products_match_the_field_on_extreme_values() {
        let values = samples();
        let field = |x: Limbs| from_limbs(reduce_once(&x, &P));
        for &w in &values {
            let t = Factor::new(w);
            for &x in &values {
                assert_eq!(t.times(x), x * w);
                // Every representative below 5p.
                let mut lazy = x.0 .0;
                for _ in 0..5 {
                    let got = t.mul(&lazy);
                    assert!(sub(&got, &P2).1, "not below 2p");
                    assert_eq!(field(got), x * w);
                    lazy = add(&lazy, &P);
                }
            }
        }
    }
}
