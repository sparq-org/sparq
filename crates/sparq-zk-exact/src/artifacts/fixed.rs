//! Fixed-base multiplication for setup only. Keep arkworks' tables, addition
//! order and batch normalization, but read windows directly from canonical Fr
//! limbs instead of allocating a bit vector for each scalar. As in arkworks,
//! table lookups depend on secret scalars and require isolated setup.
use ark_bn254::Fr;
use ark_ec::scalar_mul::{BatchMulPreprocessing, ScalarMul};
use ark_ff::PrimeField;
use rayon::prelude::*;
use zeroize::Zeroizing;

pub(super) struct FixedBase<G: ScalarMul<ScalarField = Fr>>(BatchMulPreprocessing<G>);

impl<G: ScalarMul<ScalarField = Fr>> FixedBase<G> {
    pub(super) fn new(base: G, n: usize) -> Self {
        Self(BatchMulPreprocessing::new(base, n))
    }

    pub(super) fn batch_mul(&self, scalars: &[Fr]) -> Vec<G::MulBase> {
        let width = self.0.window;
        let mask = (1u64 << width) - 1;
        let points: Vec<_> = scalars
            .par_iter()
            .map(|scalar| {
                let limbs = Zeroizing::new(scalar.into_bigint().0);
                let mut sum = G::zero();
                for (j, row) in self.0.table.iter().enumerate() {
                    let start = j * width;
                    let (i, shift) = (start / 64, start % 64);
                    let mut word = limbs[i] >> shift;
                    // A window can straddle two limbs. Missing bits in the
                    // final window are zero because the scalar is canonical.
                    if shift + width > 64 && i + 1 < limbs.len() {
                        word |= limbs[i + 1] << (64 - shift);
                    }
                    sum += &row[(word & mask) as usize];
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
    use ark_ff::{Field, UniformRand};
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
        assert!(table.batch_mul(&scalars) == table.0.batch_mul(&scalars));
    }

    #[test]
    fn g1_windows_match_arkworks() {
        compare(G1Projective::generator(), 16);
        compare(G1Projective::generator(), 32768);
    }

    #[test]
    fn g2_windows_match_arkworks() {
        compare(G2Projective::generator(), 256);
        compare(G2Projective::generator(), 65536);
    }
}
