//! The verifier's sum over public inputs. Registration prepares every
//! signed window of each input point, so a proof needs no doublings and
//! one bucket set serves all windows. Only public values enter here.
use super::sum::{pair, reduce, Pending};
use crate::{Error, Result};
use ark_bn254::{g1::Config, Fq, Fr, G1Affine, G1Projective};
use ark_ec::{short_weierstrass::Bucket, AffineRepr, CurveGroup};
use ark_ff::{AdditiveGroup, BigInteger, PrimeField, Zero};
use rayon::prelude::*;

// Scalars are below 2^254, so the top window never carries.
fn windows(width: usize) -> usize {
    255usize.div_ceil(width)
}

// Additions for the terms plus the running sum over the buckets.
fn width(inputs: usize) -> usize {
    (4..=11)
        .min_by_key(|&w| inputs * windows(w) + (1 << w))
        .expect("range")
}

// Proofs only add finite, already checked key points. Larger work splits.
const SPLIT: usize = 2048;

pub(crate) struct Table {
    width: usize,
    // Window j of input i is 2^(width j) times its point, at i * windows + j.
    points: Vec<G1Affine>,
    inputs: usize,
}

impl Table {
    pub(crate) fn new(points: &[G1Affine]) -> Self {
        let width = width(points.len());
        let w = windows(width);
        let projective: Vec<G1Projective> = points
            .par_iter()
            .flat_map_iter(|p| {
                let mut q = p.into_group();
                (0..w).map(move |_| {
                    let current = q;
                    for _ in 0..width {
                        q.double_in_place();
                    }
                    current
                })
            })
            .collect();
        Self {
            width,
            points: G1Projective::normalize_batch(&projective),
            inputs: points.len(),
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.points.capacity() * size_of::<G1Affine>()
    }

    pub(crate) fn sum(&self, inputs: &[Fr]) -> Result<G1Projective> {
        if inputs.len() != self.inputs {
            return Err(Error::Plan);
        }
        let w = windows(self.width);
        // Public values only. Padding contributes nothing.
        let terms: Vec<_> = inputs
            .iter()
            .enumerate()
            .filter(|(_, x)| !x.is_zero())
            .map(|(i, x)| {
                let limbs = x.into_bigint();
                let used = (limbs.num_bits() as usize + 1).div_ceil(self.width).min(w);
                (&self.points[i * w..i * w + used], limbs.0)
            })
            .collect();
        let work: usize = terms.iter().map(|(p, _)| p.len()).sum();
        let chunk = if work > SPLIT {
            terms.len().div_ceil(rayon::current_num_threads()).max(1)
        } else {
            terms.len().max(1)
        };
        terms
            .par_chunks(chunk)
            .map(|part| self.buckets(part))
            .try_reduce(G1Projective::zero, |a, b| Ok(a + b))
    }

    fn buckets(&self, terms: &[(&[G1Affine], [u64; 4])]) -> Result<G1Projective> {
        let size = 1 << (self.width - 1);
        let mut values = vec![G1Affine::zero(); size];
        let capacity = (size / 4).clamp(4, 256);
        let mut jobs: Vec<Pending<Fq>> = Vec::with_capacity(capacity);
        for (points, limbs) in terms {
            for (j, point) in points.iter().enumerate() {
                let d = super::sum::digit(limbs, j * self.width, self.width);
                if d == 0 || point.is_zero() {
                    continue;
                }
                let index = d.unsigned_abs() as usize - 1;
                let signed = if d > 0 { *point } else { -*point };
                if let Some(p) = pair::<Config>(&mut values, index, signed) {
                    jobs.push(p);
                    while jobs.len() >= capacity {
                        reduce(&mut values, &mut jobs)?;
                    }
                }
            }
        }
        while !jobs.is_empty() {
            reduce(&mut values, &mut jobs)?;
        }
        let mut running = Bucket::<Config>::ZERO;
        let mut sum = Bucket::<Config>::ZERO;
        for point in values.iter().rev() {
            running += point;
            sum += &running;
        }
        Ok(sum.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_ec::{PrimeGroup, VariableBaseMSM};
    use ark_ff::{Field, UniformRand};
    use rand::{rngs::StdRng, SeedableRng};

    fn edges(rng: &mut StdRng) -> Vec<Fr> {
        let mut s = vec![Fr::ZERO, Fr::ONE, -Fr::ONE, Fr::from(2), -Fr::from(2)];
        let mut bit = Fr::ONE;
        for _ in 0..Fr::MODULUS_BIT_SIZE {
            s.extend([bit, bit - Fr::ONE, -bit]);
            bit.double_in_place();
        }
        s.extend((0..64).map(|_| Fr::rand(rng)));
        s.extend((0..64).map(|_| Fr::from(u64::rand(rng))));
        s
    }

    #[test]
    fn input_sums_match_arkworks() {
        let mut rng = StdRng::seed_from_u64(1313);
        let g = G1Projective::generator();
        for n in [1, 2, 25, 43, 222, 257] {
            let mut points: Vec<_> = (0..n)
                .map(|_| G1Projective::rand(&mut rng).into_affine())
                .collect();
            // Repeated, opposite and infinite points exercise every bucket rule.
            if n > 3 {
                points[1] = points[0];
                points[2] = -points[0];
                points[3] = G1Affine::zero();
            }
            let table = Table::new(&points);
            assert_eq!(
                table.bytes(),
                n * windows(table.width) * size_of::<G1Affine>()
            );
            let pool = edges(&mut rng);
            for round in 0..8 {
                let x: Vec<Fr> = (0..n)
                    .map(|i| match round {
                        0 => Fr::ZERO,
                        1 => pool[i % pool.len()],
                        2 => pool[(i * 7 + 3) % pool.len()],
                        3 => -Fr::ONE,
                        4 => Fr::from((i % 3) as u64),
                        _ => Fr::rand(&mut rng),
                    })
                    .collect();
                let expected = G1Projective::msm(&points, &x).unwrap();
                assert_eq!(table.sum(&x).unwrap(), expected, "{n} {round}");
            }
            assert_eq!(table.sum(&vec![Fr::ONE; n + 1]), Err(Error::Plan));
            if n > 1 {
                assert_eq!(table.sum(&vec![Fr::ONE; n - 1]), Err(Error::Plan));
            }
        }
        // Equal points with equal digits double inside one bucket.
        let p = g.into_affine();
        let table = Table::new(&vec![p; 300]);
        let x = vec![Fr::from(5); 300];
        assert_eq!(table.sum(&x).unwrap(), g * Fr::from(1500));
        assert_eq!(Table::new(&[]).sum(&[]).unwrap(), G1Projective::zero());
    }

    #[test]
    fn widths_depend_only_on_the_count() {
        for n in [1, 25, 43, 222, 257] {
            let w = width(n);
            assert!((4..=11).contains(&w));
            assert!(w * windows(w) >= 255);
        }
        assert!(width(257) >= width(1));
    }
}
