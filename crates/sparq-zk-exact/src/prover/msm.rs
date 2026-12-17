//! Signed Booth Pippenger. A bucket holds one unpaired point. Two matching
//! points form an independent job, so repeated hits never race an in-flight sum.
use ark_bn254::{Fq, Fq2, Fr};
use ark_ec::{
    short_weierstrass::{Affine, Projective, SWCurveConfig},
    AdditiveGroup, AffineRepr,
};
use ark_ff::{Field, PrimeField, Zero};
use rayon::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct Scalar([u64; 4]);
impl Scalar {
    #[inline]
    fn unit(self) -> i8 {
        const MINUS_ONE: [u64; 4] = {
            let mut limbs = Fr::MODULUS.0;
            limbs[0] -= 1;
            limbs
        };
        if self.0 == [1, 0, 0, 0] {
            1
        } else if self.0 == MINUS_ONE {
            -1
        } else {
            0
        }
    }
    pub(super) fn from_fr(x: Fr) -> Self {
        Self(x.into_bigint().0)
    }
    #[inline(always)]
    fn digit(&self, off: usize, w: usize) -> i32 {
        let n = off.saturating_sub(1);
        let i = n / 64;
        let mut word = self.0[i] >> (n % 64);
        if off == 0 {
            word <<= 1;
        } else if (n % 64) + w >= 64 && i < 3 {
            word |= self.0[i + 1] << (64 - n % 64)
        }
        let v = (word & ((2 << w) - 1)) as i32;
        ((v + 1) >> 1) - ((v >> w) << w)
    }
}
#[path = "glv.rs"]
pub(crate) mod glv;

// Invert the product of nonzero denominators with a public exponent.
// For G2, take the norm and accumulate in Fq, using 1/d = conj(d)/N(d).
pub(super) trait Denominator: Field {
    fn norm_and_conjugate(self) -> (Fq, Self);
    fn scale(self, k: Fq) -> Self;
}
impl Denominator for Fq {
    #[inline]
    fn norm_and_conjugate(self) -> (Fq, Self) {
        (self, Self::ONE)
    }
    #[inline]
    fn scale(self, k: Fq) -> Self {
        k
    }
}
impl Denominator for Fq2 {
    #[inline]
    fn norm_and_conjugate(self) -> (Fq, Self) {
        (self.norm(), Self::new(self.c0, -self.c1))
    }
    #[inline]
    fn scale(self, k: Fq) -> Self {
        Self::new(self.c0 * k, self.c1 * k)
    }
}
struct Pair<P: SWCurveConfig> {
    left: Affine<P>,
    right: Affine<P>,
    id: usize,
}
const BATCH: usize = 512;
struct Buckets<P: SWCurveConfig> {
    values: Vec<Affine<P>>,
    work: Vec<Pair<P>>,
    next: Vec<Pair<P>>,
}
impl<P: SWCurveConfig> Buckets<P>
where
    P::BaseField: Denominator,
{
    fn new(n: usize) -> Self {
        Self {
            values: vec![Affine::<P>::zero(); n],
            work: Vec::with_capacity(BATCH),
            next: Vec::with_capacity(BATCH),
        }
    }
    #[inline(always)]
    fn queue(values: &mut [Affine<P>], work: &mut Vec<Pair<P>>, id: usize, right: Affine<P>) {
        if right.is_zero() {
            return;
        }
        let left = &mut values[id];
        if left.is_zero() {
            *left = right;
            return;
        }
        if left.x == right.x {
            if left.y != right.y {
                *left = Affine::zero();
            } else {
                *left = left.into_group().double().into();
            }
            return;
        }
        work.push(Pair {
            left: *left,
            right,
            id,
        });
        *left = Affine::zero();
    }
    #[inline(never)]
    fn flush(&mut self) {
        let mut acc = Fq::ONE;
        let mut prefix = Vec::with_capacity(self.work.len());
        for t in &self.work {
            let (norm, conjugate) = (t.right.x - t.left.x).norm_and_conjugate();
            prefix.push((acc, norm, conjugate));
            acc *= norm;
        }
        const EXPONENT: [u64; 4] = {
            let mut p = Fq::MODULUS.0;
            p[0] -= 2;
            p
        };
        acc = acc.pow(EXPONENT);
        for (t, (pre, norm, conjugate)) in self.work.iter().zip(prefix).rev() {
            let inv = conjugate.scale(acc * pre);
            acc *= norm;
            let u = (t.right.y - t.left.y) * inv;
            let x = u.square() - t.left.x - t.right.x;
            let y = u * (t.left.x - x) - t.left.y;
            Self::queue(
                &mut self.values,
                &mut self.next,
                t.id,
                Affine::new_unchecked(x, y),
            );
        }
        self.work.clear();
        std::mem::swap(&mut self.work, &mut self.next);
    }
    fn weighted(mut self, w: usize) -> Projective<P> {
        // Split a bucket weight into high and low halves. Most work in the
        // two running sums now uses batched affine adds instead of projective.
        if w <= 9 {
            return self.finish(0);
        }
        let half = w / 2;
        let radix = 1 << half;
        let mut split = Self::new(radix - 1 + (self.values.len() >> half));
        let mut push = |i: usize, p: Affine<P>| {
            if p.is_zero() {
                return;
            }
            let lo = (i + 1) & (radix - 1);
            let hi = (i + 1) >> half;
            if lo != 0 {
                Self::queue(&mut split.values, &mut split.work, lo - 1, p)
            }
            if hi != 0 {
                Self::queue(&mut split.values, &mut split.work, radix - 2 + hi, p)
            }
            while split.work.len() >= BATCH {
                split.flush()
            }
        };
        while self.work.len() > 32 {
            self.flush()
        }
        for (i, p) in self.values.into_iter().enumerate() {
            push(i, p)
        }
        for t in self.work {
            push(t.id, t.left);
            push(t.id, t.right)
        }
        split.finish(half)
    }
    fn finish(mut self, half: usize) -> Projective<P> {
        while self.work.len() > 32 {
            self.flush()
        }
        let mut tails = vec![Projective::<P>::zero(); self.values.len()];
        for t in self.work {
            tails[t.id] += t.left;
            tails[t.id] += t.right
        }
        let mut run = Projective::<P>::zero();
        let mut sum = run;
        for (i, (x, y)) in self.values.iter().zip(tails).enumerate().rev() {
            if half != 0 && i + 2 == 1 << half {
                for _ in 0..half {
                    sum.double_in_place();
                }
                run = Projective::zero();
            }
            if !y.is_zero() {
                run += y
            }
            run += x;
            sum += run;
        }
        sum
    }
}
fn width(n: usize) -> usize {
    match n {
        0..=1400 => 8,
        1401..=6000 => 10,
        6001..=15000 => 11,
        15001..=36000 => 12,
        36001..=85000 => 13,
        _ => 14,
    }
}
fn combine<P: SWCurveConfig>(wins: &[Projective<P>], w: usize) -> Projective<P> {
    let mut total = Projective::<P>::zero();
    for part in wins.iter().rev() {
        for _ in 0..w {
            total.double_in_place();
        }
        total += part;
    }
    total
}
fn ordinary_window<P: SWCurveConfig>(
    points: &[Affine<P>],
    s: &[Scalar],
    w: usize,
    off: usize,
) -> Projective<P>
where
    P::BaseField: Denominator,
{
    let mut b = Buckets::<P>::new(1 << (w - 1));
    for (p, z) in points.iter().zip(s) {
        let d = z.digit(off, w);
        if d == 0 {
            continue;
        }
        let q = if d < 0 { -*p } else { *p };
        Buckets::queue(&mut b.values, &mut b.work, d.unsigned_abs() as usize - 1, q);
        while b.work.len() >= BATCH {
            b.flush()
        }
    }
    b.weighted(w)
}
fn msm<P: SWCurveConfig>(points: &[Affine<P>], s: &[Scalar], w: usize) -> Projective<P>
where
    P::BaseField: Denominator,
{
    assert_eq!(points.len(), s.len());
    let wins = (0..255usize.div_ceil(w))
        .into_par_iter()
        .map(|k| ordinary_window(points, s, w, k * w))
        .collect::<Vec<_>>();
    combine(&wins, w)
}

// Public sparsity only. For each proof, group zero and signed unit scalars
// as arkworks does. All other scalars use ordinary signed windows. No table
// keyed by private scalars, no probes for equality across witness entries.
pub(super) struct Query(Vec<usize>);

impl Query {
    pub(super) fn new<P: SWCurveConfig>(bases: &[Affine<P>]) -> Self {
        Self(
            bases
                .iter()
                .enumerate()
                .filter_map(|(i, p)| (!p.is_zero()).then_some(i))
                .collect(),
        )
    }

    pub(super) fn run<P: SWCurveConfig>(
        &self,
        bases: &[Affine<P>],
        scalars: &[Scalar],
    ) -> Projective<P>
    where
        P::BaseField: Denominator,
    {
        assert_eq!(bases.len(), scalars.len());
        let mut units = Projective::<P>::zero();
        let mut points = Vec::with_capacity(self.0.len());
        let mut digits = Vec::with_capacity(self.0.len());
        for &i in &self.0 {
            let z = scalars[i];
            if z.0 == [0; 4] {
                continue;
            }
            match z.unit() {
                1 => units += bases[i],
                -1 => units -= bases[i],
                _ => {
                    points.push(bases[i]);
                    digits.push(z);
                }
            }
        }
        if points.is_empty() {
            return units;
        }
        units + msm(&points, &digits, width(points.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_bn254::{G1Projective, G2Projective};
    use ark_ec::{CurveGroup, PrimeGroup, VariableBaseMSM};
    use ark_ff::UniformRand;
    use rand::{rngs::StdRng, SeedableRng};

    #[test]
    fn signed_windows_cover_every_limb_and_carry() {
        let mut rng = StdRng::seed_from_u64(170);
        let samples = [Fr::ZERO, Fr::ONE, -Fr::ONE, Fr::from(u128::MAX)];
        for x in samples
            .into_iter()
            .chain((0..128).map(|_| Fr::rand(&mut rng)))
        {
            for w in 8..=14 {
                let mut y = Fr::ZERO;
                for k in (0..255usize.div_ceil(w)).rev() {
                    let d = Scalar::from_fr(x).digit(k * w, w);
                    assert!(d.unsigned_abs() <= 1 << (w - 1));
                    y *= Fr::from(1u64 << w);
                    y += Fr::from(d);
                }
                assert_eq!(x, y);
            }
        }
    }

    #[test]
    fn repeated_points_cancellation_and_sparse_queries() {
        let mut rng = StdRng::seed_from_u64(85);
        let x = (0..2048)
            .map(|i| match i % 32 {
                0 => Fr::ZERO,
                1 => Fr::ONE,
                2 => -Fr::ONE,
                3..=6 => Fr::from(512),
                _ => Fr::rand(&mut rng),
            })
            .collect::<Vec<_>>();
        let digits = x.iter().copied().map(Scalar::from_fr).collect::<Vec<_>>();
        macro_rules! check {
            ($group:ty) => {{
                let g = <$group>::generator();
                let mut p = g;
                let bases = <$group>::normalize_batch(
                    &(0..x.len())
                        .map(|i| {
                            p += g;
                            match i % 32 {
                                3 | 4 => g,
                                5 => -g,
                                6 => <$group>::ZERO,
                                _ => p,
                            }
                        })
                        .collect::<Vec<_>>(),
                );
                let q = Query::new(&bases);
                let expected = <$group>::msm(&bases, &x).unwrap();
                assert_eq!(q.run(&bases, &digits), expected);
                assert_eq!(
                    q.run(&bases, &vec![Scalar([0; 4]); x.len()]),
                    <$group>::ZERO
                );
                for w in [8, 10, 11, 12, 13, 14] {
                    assert_eq!(msm(&bases, &digits, w), expected);
                }
                bases
            }};
        }
        let g1 = check!(G1Projective);
        check!(G2Projective);
        assert_eq!(
            glv::Table::new(&g1).run(&g1, &x),
            G1Projective::msm(&g1, &x).unwrap()
        );
    }
}
