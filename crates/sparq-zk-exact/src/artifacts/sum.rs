//! Variable-time multiscalar multiplication for checked, public setup points.
//! Only the validator's random coefficients and their field transforms enter
//! here. Keep the points borrowed and read signed windows on demand.
use super::fixed::window;
use crate::Error;
use ark_bn254::Fr;
use ark_ec::{AffineRepr, CurveGroup};
use ark_ff::{BigInteger, PrimeField, Zero};
use rayon::prelude::*;

// Signed Booth digit. The high bit subtracts one radix here and adds one
// to the next window. Read that overlap directly, with a zero below bit 0.
fn digit(limbs: &[u64; 4], offset: usize, width: usize) -> i32 {
    let raw = if offset == 0 {
        window(limbs, 0, width) << 1
    } else {
        window(limbs, offset - 1, width + 1)
    } as i32;
    ((raw + 1) >> 1) - ((raw >> width) << width)
}

fn window_width(terms: usize) -> usize {
    (terms.ilog2() as usize).saturating_sub(3).clamp(4, 15)
}

pub(super) fn checked<G: CurveGroup<ScalarField = Fr>>(
    points: &[G::Affine],
    coefficients: &[Fr],
) -> crate::Result<G> {
    if points.len() != coefficients.len() {
        return Err(Error::Plan);
    }
    // The public-input equation uses only two terms even for large keys.
    let nonzero = coefficients.iter().filter(|s| !s.is_zero()).count();
    let mut terms = Vec::with_capacity(nonzero);
    let mut bits = 0;
    for (point, scalar) in points.iter().zip(coefficients) {
        if !point.is_zero() && !scalar.is_zero() {
            let k = scalar.into_bigint();
            bits = bits.max(k.num_bits() as usize);
            terms.push((point, k.0));
        }
    }
    if terms.is_empty() {
        return Ok(G::ZERO);
    }

    // Use actual canonical bit lengths (including full-width IFFT outputs)
    // and one extra bit for the carry when the last window is full.
    let width = window_width(terms.len());
    let windows = (bits + 1).div_ceil(width);
    let sums: Vec<_> = (0..windows)
        .into_par_iter()
        .map(|i| {
            let mut buckets = vec![G::ZERO_BUCKET; 1 << (width - 1)];
            for &(point, ref limbs) in &terms {
                let d = digit(limbs, i * width, width);
                if d > 0 {
                    buckets[d as usize - 1] += point;
                } else if d < 0 {
                    buckets[(-d) as usize - 1] -= point;
                }
            }
            // The bucket at index j contributes j + 1 times.
            let mut running = G::ZERO_BUCKET;
            let mut sum = G::ZERO_BUCKET;
            for bucket in buckets.iter().rev() {
                running += bucket;
                sum += &running;
            }
            sum
        })
        .collect();
    let mut result = G::ZERO;
    for sum in sums.iter().rev() {
        for _ in 0..width {
            result.double_in_place();
        }
        result += sum;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_bn254::{G1Projective as G1, G2Projective as G2};
    use ark_ff::{AdditiveGroup, Field, UniformRand};
    use rand::{rngs::StdRng, SeedableRng};

    #[test]
    fn signed_windows_reconstruct_across_limbs() {
        let mut bit = Fr::ONE;
        for _ in 0..Fr::MODULUS_BIT_SIZE {
            for k in [bit, bit - Fr::ONE, bit + Fr::ONE, -bit] {
                let n = k.into_bigint();
                for w in 4..=15 {
                    let radix = Fr::from(1u64 << w);
                    let mut got = Fr::ZERO;
                    for i in (0..=(n.num_bits() as usize / w)).rev() {
                        let d = digit(&n.0, i * w, w);
                        assert!(d.unsigned_abs() <= 1 << (w - 1));
                        got = got * radix + Fr::from(d);
                    }
                    assert_eq!(got, k);
                }
            }
            bit.double_in_place();
        }
    }

    fn compare<G: CurveGroup<ScalarField = Fr>>() {
        let g = G::generator();
        let p = g.into_affine();
        let max = Fr::from(u128::MAX);
        assert_eq!(checked::<G>(&[p], &[]), Err(Error::Plan));
        assert_eq!(checked::<G>(&[], &[max]), Err(Error::Plan));
        assert_eq!(checked::<G>(&[], &[]).unwrap(), G::ZERO);
        assert_eq!(checked::<G>(&[p], &[max]).unwrap(), g * max);
        assert_eq!(checked::<G>(&[p], &[Fr::ZERO]).unwrap(), G::ZERO);
        assert_eq!(checked::<G>(&[G::Affine::zero()], &[max]).unwrap(), G::ZERO);
        let neg = (-g).into_affine();
        assert_eq!(checked::<G>(&[p, p, neg], &[max; 3]).unwrap(), g * max);
        assert_eq!(checked::<G>(&[p, neg], &[max; 2]).unwrap(), G::ZERO);

        let mut rng = StdRng::seed_from_u64(7);
        let points: Vec<_> = (0..521).map(|_| G::rand(&mut rng).into_affine()).collect();
        let mut r: Vec<_> = points.iter().map(|_| Fr::rand(&mut rng)).collect();
        // Keep two nonzero positions, including the last, on the sparse pass.
        for sparse in [false, true] {
            if sparse {
                r[1..520].fill(Fr::ZERO);
            }
            assert_eq!(
                checked::<G>(&points, &r).unwrap(),
                G::msm(&points, &r).unwrap()
            );
        }
    }

    #[test]
    fn validation_sums_match_arkworks_in_both_groups() {
        compare::<G1>();
        compare::<G2>();
    }

    fn exceptional_buckets<G: CurveGroup<ScalarField = Fr>>() {
        let g = G::generator();
        let p = g.into_affine();
        let neg = (-g).into_affine();
        // At width four the running sum encounters P and then -P in
        // different buckets, so it must pass through the identity.
        let r = [Fr::from(5), Fr::from(3)];
        assert_eq!(checked::<G>(&[p, neg], &r).unwrap(), g.double());
        let mut rng = StdRng::seed_from_u64(292);
        let weights = [Fr::rand(&mut rng), Fr::rand(&mut rng)];
        assert_ne!(weights[0], weights[1]);
        for points in [[p, neg], [p, p]] {
            assert_eq!(
                checked::<G>(&points, &weights).unwrap(),
                G::msm(&points, &weights).unwrap()
            );
        }
        let mut points = Vec::new();
        for _ in 0..128 {
            let q = G::rand(&mut rng);
            points.extend([q, q, -q, -q].map(CurveGroup::into_affine));
        }
        let r: Vec<_> = points.iter().map(|_| Fr::rand(&mut rng)).collect();
        assert_eq!(
            checked::<G>(&points, &r).unwrap(),
            G::msm(&points, &r).unwrap()
        );
    }

    #[test]
    fn duplicate_and_opposite_buckets_match_arkworks() {
        exceptional_buckets::<G1>();
        exceptional_buckets::<G2>();
    }

    fn widths<G: CurveGroup<ScalarField = Fr>>() {
        let g = G::generator();
        let p = g.into_affine();
        for width in 4..=15 {
            // Exercise the real selector with exactly this many nonzero
            // terms. Keep most coefficients short to bound test cost.
            let n = 1 << (width + 3);
            assert_eq!(window_width(n - 1), (width - 1).max(4));
            assert_eq!(window_width(n), width);
            let mut bases: Vec<_> = [p, (-g).into_affine()]
                .into_iter()
                .cycle()
                .take(n)
                .collect();
            let mut r: Vec<_> = (0..n).map(|i| Fr::from((i % 251 + 1) as u64)).collect();
            // Hit the last bucket and force a carry above a full top window.
            r[0] = Fr::from(1u64 << (width - 1));
            r[1] = Fr::from(2).pow([(240 / width * width) as u64]) - Fr::ONE;
            r[n - 1] = Fr::from(u128::MAX);
            let net: Fr = r.chunks_exact(2).map(|pair| pair[0] - pair[1]).sum();
            bases.extend([p, G::Affine::zero()]);
            r.extend([Fr::ZERO, Fr::ONE]);
            let actual = checked::<G>(&bases, &r).unwrap();
            assert_eq!(actual, g * net, "signed sum at width {width}");
            assert_eq!(actual, G::msm(&bases, &r).unwrap(), "width {width}");
        }
    }

    #[test]
    fn every_validation_width_matches_arkworks() {
        widths::<G1>();
        widths::<G2>();
    }
}
