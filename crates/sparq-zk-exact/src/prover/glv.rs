//! Fixed-key GLV for the BN254 H query. Only the x-coordinate changes
//! under the endomorphism, so retain a single Fq per base.
use super::{combine, Buckets, Scalar, BATCH};
use crate::{Error, Result};
use ark_bn254::{g1::Config, Fq, Fr, G1Affine, G1Projective};
use ark_ec::scalar_mul::glv::GLVConfig;
use rayon::prelude::*;

// Rows (A,-B), (B,C) are the negatives of ark-bn254's G1 GLV lattice.
// det = A*C + B² = r. Thus (k*C/r, k*B/r) selects (k,0).
const A: u128 = 147946756881789319000765030803803410728;
const B: u128 = 9931322734385697763;
const C: u128 = A + B;
// round(2^256 * C/r), round(2^256 * B/r), little endian.
const UC: [u64; 3] = [0x5398fd0300ff6565, 0x4ccef014a773d2d2, 2];
const UB: [u64; 2] = [0xd91d232ec7e0b3d7, 2];

#[inline(always)]
fn nearest<const N: usize>(x: [u64; 4], u: [u64; N]) -> Result<u128> {
    // The low half of a rounded high product can be discarded.
    let mut z = [0u64; 7];
    z[3] = 1 << 63;
    for i in 0..N {
        let mut carry = 0u128;
        for j in 0..4 {
            let v = x[j] as u128 * u[i] as u128 + z[i + j] as u128 + carry;
            z[i + j] = v as u64;
            carry = v >> 64;
        }
        z[i + 4] = carry as u64;
    }
    if z[6] != 0 {
        return Err(Error::Proof);
    }
    Ok(z[4] as u128 | ((z[5] as u128) << 64))
}

// Reciprocal rounding adds at most r/2^257 < 0.095 to the 0.5-unit
// rounding error. Both residuals are below 0.595*(B+C) < 2^127.
// This lets us recover the signed answers from their low 128 bits.
#[inline(always)]
fn split(k: Scalar) -> Result<[i128; 2]> {
    let a = nearest(k.0, UC)?;
    let b = nearest(k.0, UB)?;
    let lo = k.0[0] as u128 | ((k.0[1] as u128) << 64);
    Ok([
        lo.wrapping_sub(a.wrapping_mul(A))
            .wrapping_sub(b.wrapping_mul(B)) as i128,
        a.wrapping_mul(B).wrapping_sub(b.wrapping_mul(C)) as i128,
    ])
}

#[inline(always)]
fn digit(x: i128, off: usize, w: usize) -> i32 {
    let word = if off == 0 {
        (x as i32) << 1
    } else {
        (x >> (off - 1)) as i32
    };
    let v = word & ((2 << w) - 1);
    ((v + 1) >> 1) - ((v >> w) << w)
}

pub(in crate::prover) struct Table {
    beta_x: Vec<Fq>,
    w: usize,
}
impl Table {
    pub(in crate::prover) fn new(p: &[G1Affine]) -> Self {
        let w = super::width(2 * p.len());
        Self {
            beta_x: p.par_iter().map(|a| a.x * Config::ENDO_COEFFS[0]).collect(),
            w,
        }
    }
    pub(in crate::prover) fn bytes(&self) -> usize {
        self.beta_x.capacity() * size_of::<Fq>()
    }
    pub(in crate::prover) fn run(&self, p: &[G1Affine], x: &[Fr]) -> Result<G1Projective> {
        let w = self.w;
        if p.len() != self.beta_x.len() || p.len() != x.len() {
            return Err(Error::Plan);
        }
        let z = zeroize::Zeroizing::new(
            x.par_iter()
                .with_min_len(256)
                .map(|&t| split(Scalar::from_fr(t)))
                .collect::<Result<Vec<_>>>()?,
        );
        let wins = (0..128usize.div_ceil(w))
            .into_par_iter()
            .map(|k| {
                let mut b = Buckets::<Config>::new(1 << (w - 1));
                let mut insert = |pt: G1Affine, v: i128| {
                    let d = digit(v, k * w, w);
                    if d == 0 {
                        return;
                    }
                    let q = if d < 0 { -pt } else { pt };
                    Buckets::queue(&mut b.values, &mut b.work, d.unsigned_abs() as usize - 1, q);
                    while b.work.len() >= BATCH {
                        b.flush()
                    }
                };
                for ((&pt, &bx), &[a, c]) in p.iter().zip(&self.beta_x).zip(z.iter()) {
                    insert(pt, a);
                    // Copy the infinity flag as well as y.
                    let mut image = pt;
                    image.x = bx;
                    insert(image, c)
                }
                b.weighted(w)
            })
            .collect::<Vec<_>>();
        Ok(combine(&wins, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_ff::{AdditiveGroup, Field, UniformRand};
    use rand::rngs::OsRng;
    #[test]
    fn h_query_across_window_sizes() {
        use ark_ec::{AffineRepr, VariableBaseMSM};
        let g = G1Affine::generator();
        let points = [g, -g, G1Affine::identity(), g, g, -g];
        let s = [
            Fr::from(A),
            Fr::from(B),
            -Fr::ONE,
            Fr::ZERO,
            Fr::from(C),
            Config::LAMBDA,
        ];
        let mut table = Table::new(&points);
        let expected = G1Projective::msm(&points, &s).unwrap();
        for w in [8, 10, 11, 12, 13, 14] {
            table.w = w;
            assert_eq!(table.run(&points, &s).unwrap(), expected);
        }
        assert_eq!(table.run(&points, &s[..5]), Err(Error::Plan));
    }
    #[test]
    fn lattice_and_rounded_reciprocals_are_exact() {
        use ark_ff::{BigInt, BigInteger, PrimeField};
        let r = Fr::MODULUS;
        let wide = |x: u128| BigInt([x as u64, (x >> 64) as u64, 0, 0]);
        let (mut ac, high) = wide(A).mul(&wide(C));
        assert_eq!(high, wide(0));
        assert!(!ac.add_with_carry(&wide(B * B)));
        assert_eq!(ac, r);
        // u = round(2^256 * k / r) iff u*r + floor(r/2) has
        // high half k and low half strictly below r (odd modulus).
        for (k, u) in [
            (C, BigInt([UC[0], UC[1], UC[2], 0])),
            (B, BigInt([UB[0], UB[1], 0, 0])),
        ] {
            let (mut low, mut high) = u.mul(&r);
            if low.add_with_carry(&r.divide_by_2_round_down()) {
                assert!(!high.add_with_carry(&BigInt::from(1u8)));
            }
            assert_eq!(high, wide(k));
            assert!(low < r);
        }
        assert_eq!(nearest([u64::MAX; 4], UC), Err(Error::Proof));
    }
    #[test]
    fn signed_lattice_and_digits() {
        let from_signed = |x: i128| {
            let a = Fr::from(x.unsigned_abs());
            if x < 0 {
                -a
            } else {
                a
            }
        };
        assert_eq!(Fr::from(A) - Config::LAMBDA * Fr::from(B), Fr::ZERO);
        assert_eq!(Fr::from(B) + Config::LAMBDA * Fr::from(C), Fr::ZERO);
        for x in [
            Fr::ZERO,
            Fr::ONE,
            -Fr::ONE,
            Fr::from(A),
            Fr::from(B),
            Fr::from(C),
            Fr::from(1u128 << 127),
            -Fr::from(u128::MAX),
            Config::LAMBDA,
        ]
        .into_iter()
        .chain((0..4096).map(|_| Fr::rand(&mut OsRng)))
        {
            let pair = split(Scalar::from_fr(x)).unwrap();
            assert_eq!(
                from_signed(pair[0]) + Config::LAMBDA * from_signed(pair[1]),
                x
            );
            for v in pair {
                for w in 8..=16 {
                    let mut a = 0i128;
                    for j in (0..128usize.div_ceil(w)).rev() {
                        let d = digit(v, j * w, w);
                        assert!(d.unsigned_abs() <= 1 << (w - 1));
                        a = (a << w) + d as i128;
                    }
                    assert_eq!(a, v);
                }
            }
        }
    }
}
