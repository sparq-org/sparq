//! Radix-two DIF inverse / DIT forward. Coefficients stay bit-reversed between passes.
use super::map::Checked;
use crate::{Error, Result};
use ark_bn254::Fr;
use ark_ff::{AdditiveGroup, FftField, Field};
use rayon::prelude::*;
use zeroize::Zeroizing;

pub(super) struct Plan {
    forward: Vec<Fr>,
    inverse: Vec<Fr>,
    twist: Vec<Fr>,
    untwist: Vec<Fr>,
    scale: Fr,
}

#[test]
fn rejects_wrong_root_and_nonzero_top_coefficient() {
    let n = 8;
    assert!(matches!(Plan::new(n, Fr::ONE), Err(Error::Plan)));
    let plan = Plan::new(n, Fr::get_root_of_unity(n as u64).unwrap()).unwrap();
    let mut rows = Checked(vec![Fr::ZERO; n], vec![Fr::ZERO; n], vec![Fr::ZERO; n]);
    // Corrupt just one checked evaluation before the transform.
    rows.2[0] = Fr::ONE;
    assert_eq!(plan.quotient(rows), Err(Error::Proof));
}
#[test]
fn transforms_match_arkworks_at_every_small_size() {
    use ark_ff::UniformRand;
    use ark_poly::{EvaluationDomain, Radix2EvaluationDomain as Domain};
    let mut rng = rand::thread_rng();
    for k in 1..15 {
        let n = 1 << k;
        let domain = Domain::<Fr>::new(n).unwrap();
        let plan = Plan::new(n, domain.group_gen).unwrap();
        let coefficients: Vec<_> = (0..n).map(|_| Fr::rand(&mut rng)).collect();
        let expected = domain.fft(&coefficients);
        let mut x: Vec<_> = (0..n).map(|i| coefficients[rev(i, n)]).collect();
        butterfly::<false>(&mut x, &plan.forward);
        assert_eq!(x, expected, "{n}");
        butterfly::<true>(&mut x, &plan.inverse);
        let scale = Fr::from(n as u64);
        for (i, v) in x.into_iter().enumerate() {
            assert_eq!(v, coefficients[rev(i, n)] * scale, "{n}");
        }
    }
}
fn rev(i: usize, n: usize) -> usize {
    i.reverse_bits() >> (usize::BITS - n.trailing_zeros())
}
fn powers(n: usize, x: Fr, first: Fr) -> Vec<Fr> {
    let mut p = vec![first; n];
    p.par_chunks_mut(1024).enumerate().for_each(|(i, out)| {
        let mut v = first * x.pow([(i * 1024) as u64]);
        for y in out {
            *y = v;
            v *= x
        }
    });
    p
}
fn table(n: usize, w: Fr) -> Vec<Fr> {
    let mut p = vec![Fr::ONE; n];
    p[n / 2..].copy_from_slice(&powers(n / 2, w, Fr::ONE));
    for j in (1..n / 2).rev() {
        p[j] = p[2 * j]
    }
    p
}
fn twiddles(n: usize, w: Fr, scale: Fr) -> Vec<Fr> {
    let p = powers(n, w, scale);
    (0..n).into_par_iter().map(|i| p[rev(i, n)]).collect()
}
const BLOCK: usize = 2048;
#[inline]
fn layer<const INVERSE: bool>(a: &mut [Fr], b: &mut [Fr], w: &[Fr]) {
    for ((x, y), z) in a.iter_mut().zip(b).zip(w) {
        let a = *x;
        if INVERSE {
            *x = a + *y;
            *y = (a - *y) * z;
        } else {
            let t = *y * z;
            *x = a + t;
            *y = a - t;
        }
    }
}
// The two layers with the smallest blocks need only one root of unity i,
// at one of four positions. Run them in one pass.
fn quads<const INVERSE: bool>(x: &mut [Fr], i: Fr) {
    for row in x.chunks_exact_mut(4) {
        let [a, b, c, d] = [row[0], row[1], row[2], row[3]];
        let out = if INVERSE {
            let (p, q, r, s) = (a + c, b + d, a - c, (b - d) * i);
            [p + q, p - q, r + s, r - s]
        } else {
            let (p, q, r, s) = (a + b, a - b, c + d, (c - d) * i);
            [p + r, q + s, p - r, q - s]
        };
        row.copy_from_slice(&out);
    }
}
fn butterfly<const INVERSE: bool>(x: &mut [Fr], w: &[Fr]) {
    let n = x.len();
    if n <= BLOCK {
        let quad = n >= 4;
        if quad && !INVERSE {
            quads::<INVERSE>(x, w[3]);
        }
        let skip = if quad { 2 } else { 0 };
        for k in skip..n.trailing_zeros() {
            let size = if INVERSE { (n << skip) >> k } else { 2 << k };
            for row in x.chunks_exact_mut(size) {
                let (a, b) = row.split_at_mut(size / 2);
                layer::<INVERSE>(a, b, &w[size / 2..size])
            }
        }
        if quad && INVERSE {
            quads::<INVERSE>(x, w[3]);
        }
        return;
    }
    let (a, b) = x.split_at_mut(n / 2);
    let pass = |a: &mut [Fr], b: &mut [Fr]| {
        let w = &w[n / 2..n];
        if n > 8192 {
            a.par_chunks_mut(BLOCK)
                .zip(b.par_chunks_mut(BLOCK))
                .zip(w.par_chunks(BLOCK))
                .for_each(|((x, y), z)| layer::<INVERSE>(x, y, z))
        } else {
            layer::<INVERSE>(a, b, w)
        }
    };
    if INVERSE {
        pass(a, b)
    }
    rayon::join(|| butterfly::<INVERSE>(a, w), || butterfly::<INVERSE>(b, w));
    if !INVERSE {
        pass(a, b)
    }
}

impl Plan {
    pub(super) fn bytes(&self) -> usize {
        (self.forward.capacity()
            + self.inverse.capacity()
            + self.twist.capacity()
            + self.untwist.capacity())
            * size_of::<Fr>()
    }

    pub(super) fn new(n: usize, root: Fr) -> Result<Self> {
        let psi = Fr::get_root_of_unity((2 * n) as u64).ok_or(Error::Plan)?;
        let w = psi.square();
        if w != root {
            return Err(Error::Plan);
        }
        let inv = Fr::from(n as u64).inverse().ok_or(Error::Plan)?;
        let scale = inv * Fr::from(2u64).inverse().ok_or(Error::Plan)?;
        let (forward, inverse) = rayon::join(|| table(n, w), || table(n, w.inverse().unwrap()));
        let (twist, untwist) = rayon::join(
            || twiddles(n, psi, inv),
            || twiddles(n, psi.inverse().unwrap(), scale),
        );
        Ok(Self {
            forward,
            inverse,
            twist,
            untwist,
            scale,
        })
    }

    // The checked rows imply C = A*B mod (X^n - 1). Write A*B = L + X^n H,
    // with deg L < n. Cyclic convolution gives L+H, negacyclic convolution
    // on psi <omega> gives L-H. Half the difference is the monomial H.
    pub(super) fn quotient(&self, mut rows: Checked) -> Result<Zeroizing<Vec<Fr>>> {
        let Checked(a, b, c) = &mut rows;
        let n = a.len();
        let inv = |p: &mut [Fr]| butterfly::<true>(p, &self.inverse);
        rayon::join(|| inv(c), || rayon::join(|| inv(a), || inv(b)));
        let odd = |x: &mut [Fr]| {
            x.par_iter_mut()
                .zip(&self.twist)
                .with_min_len(512)
                .for_each(|(v, w)| *v *= w);
            butterfly::<false>(x, &self.forward);
        };
        rayon::join(|| odd(a), || odd(b));
        a.par_iter_mut()
            .zip(b.par_iter())
            .with_min_len(512)
            .for_each(|(x, y)| *x *= y);
        inv(a);
        let mut h = Zeroizing::new(Vec::new());
        (0..n)
            .into_par_iter()
            .with_min_len(512)
            .map(|i| {
                let j = rev(i, n);
                c[j] * self.scale - a[j] * self.untwist[j]
            })
            .collect_into_vec(&mut h);
        // deg H <= n-2, exactly the length of the approved H query.
        // Retain even the invalid coefficient for wiping on error.
        if h.last() != Some(&Fr::ZERO) {
            return Err(Error::Proof);
        }
        h.pop();
        Ok(h)
    }

    /// One party's summand of [`Self::quotient`] for a product that three
    /// parties hold in replicated shares. `rows` lists this party's two
    /// components of A, both of B and one of C. The summand mixes its inputs,
    /// so it must not leave the party without a mask.
    pub(super) fn summand(&self, rows: [Zeroizing<Vec<Fr>>; 5]) -> Zeroizing<Vec<Fr>> {
        let mut rows = rows;
        let n = rows[0].len();
        rows.par_iter_mut().enumerate().for_each(|(i, x)| {
            butterfly::<true>(x, &self.inverse);
            if i < 4 {
                x.par_iter_mut()
                    .zip(&self.twist)
                    .with_min_len(512)
                    .for_each(|(v, w)| *v *= w);
                butterfly::<false>(x, &self.forward);
            }
        });
        let [mut a, a1, b, b1, c] = rows;
        (a.par_iter_mut(), a1.par_iter(), b.par_iter(), b1.par_iter())
            .into_par_iter()
            .with_min_len(512)
            .for_each(|(x, x1, y, y1)| *x = *x * (*y + y1) + *x1 * y);
        butterfly::<true>(&mut a, &self.inverse);
        // The last coefficients of the three summands cancel.
        let mut h = Zeroizing::new(Vec::new());
        (0..n - 1)
            .into_par_iter()
            .with_min_len(512)
            .map(|i| {
                let j = rev(i, n);
                c[j] * self.scale - a[j] * self.untwist[j]
            })
            .collect_into_vec(&mut h);
        h
    }
}
