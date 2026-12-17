//! Fixed-base multiplication for setup only. Keep arkworks' tables, addition
//! order and batch normalization, but read windows directly from canonical Fr
//! limbs instead of allocating a bit vector for each scalar. As in arkworks,
//! table lookups depend on secret scalars and require isolated setup.
use ark_bn254::Fr;
use ark_ec::scalar_mul::{BatchMulPreprocessing, ScalarMul};
use ark_ff::PrimeField;
use rayon::prelude::*;
use zeroize::Zeroizing;

// Read fewer than 64 bits, starting below the scalar bit
// length. A straddling final window is zero-extended above the top limb.
#[inline]
pub(super) fn window(limbs: &[u64; 4], start: usize, width: usize) -> usize {
    let (i, shift) = (start / 64, start % 64);
    let mut word = limbs[i] >> shift;
    if shift + width > 64 && i + 1 < limbs.len() {
        word |= limbs[i + 1] << (64 - shift);
    }
    (word & ((1u64 << width) - 1)) as usize
}

pub(super) struct FixedBase<G: ScalarMul<ScalarField = Fr>>(BatchMulPreprocessing<G>);

impl<G: ScalarMul<ScalarField = Fr>> FixedBase<G> {
    pub(super) fn new(base: G, n: usize) -> Self {
        Self(BatchMulPreprocessing::new(base, n))
    }

    pub(super) fn batch_mul(&self, scalars: &[Fr]) -> Vec<G::MulBase> {
        let width = self.0.window;
        let points: Vec<_> = scalars
            .par_iter()
            .map(|scalar| {
                let limbs = Zeroizing::new(scalar.into_bigint().0);
                let mut sum = G::zero();
                for (j, row) in self.0.table.iter().enumerate() {
                    sum += &row[window(&limbs, j * width, width)];
                }
                sum
            })
            .collect();
        G::batch_convert_to_mul_base(&points)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_bn254::{G1Projective, G2Projective};
    use ark_ec::{AdditiveGroup, PrimeGroup};
    use ark_ff::{BigInteger, Field, UniformRand};
    use rand::{rngs::StdRng, SeedableRng};

    fn compare<G: ScalarMul<ScalarField = Fr>>(base: G, n: usize) {
        let table = FixedBase::new(base, n);
        let mut scalars = vec![Fr::ZERO, Fr::ONE, -Fr::ONE];
        let mut bit = Fr::ONE;
        for _ in 0..Fr::MODULUS_BIT_SIZE {
            scalars.extend([bit - Fr::ONE, bit, bit + Fr::ONE]);
            bit.double_in_place();
        }
        let mut rng = StdRng::seed_from_u64(42);
        scalars.extend((0..64).map(|_| Fr::rand(&mut rng)));
        let actual = table.batch_mul(&scalars);
        let expected = table.0.batch_mul(&scalars);
        let width = table.0.window;
        assert_eq!(actual.len(), expected.len(), "width {width}");
        for (i, (a, b)) in actual.iter().zip(&expected).enumerate() {
            assert!(a == b, "width {width}, scalar {i}");
        }
    }

    #[test]
    fn windows_match_canonical_bits() {
        let mut rng = StdRng::seed_from_u64(42);
        for _ in 0..32 {
            let n = Fr::rand(&mut rng).into_bigint();
            let bits = n.to_bits_le();
            for width in 1..=16 {
                for start in 0..Fr::MODULUS_BIT_SIZE as usize {
                    let expected = bits[start..]
                        .iter()
                        .take(width)
                        .rev()
                        .fold(0, |v, &bit| (v << 1) | usize::from(bit));
                    assert_eq!(window(&n.0, start, width), expected, "{start} / {width}");
                }
            }
        }
    }

    #[test]
    fn g1_windows_match_arkworks() {
        compare(G1Projective::generator(), 16);
        compare(G1Projective::generator(), 32768);
        compare(G1Projective::generator(), 1 << 18);
        compare(G1Projective::generator(), 1 << 19);
    }

    #[test]
    fn g2_windows_match_arkworks() {
        compare(G2Projective::generator(), 256);
        compare(G2Projective::generator(), 65536);
        compare(G2Projective::generator(), 1 << 18);
        compare(G2Projective::generator(), 1 << 19);
    }
}
