//! Signed Booth Pippenger. A bucket holds one unpaired point. Two matching
//! points form an independent job, so repeated hits never race an in-flight sum.
use crate::{Error, Result};
use ark_bn254::{Fq, Fq2, Fr};
use ark_ec::{
    short_weierstrass::{Affine, Projective, SWCurveConfig},
    AdditiveGroup, AffineRepr,
};
use ark_ff::{Field, PrimeField, Zero};
use rayon::prelude::*;

// A scalar as two signed halves, k = v[0] + LAMBDA v[1]. Every sum of one
// proof reads the same halves.
#[derive(Clone, Copy, Default)]
pub(super) struct Scalar([i128; 2]);
impl zeroize::DefaultIsZeroes for Scalar {}
impl Scalar {
    pub(super) fn from_fr(x: Fr) -> Result<Self> {
        glv::split(x.into_bigint().0).map(Self)
    }
    // Fill one buffer in place. A fallible collect would gather through
    // vectors that are freed without being cleared.
    pub(super) fn split_all(x: &[Fr]) -> Result<zeroize::Zeroizing<Vec<Self>>> {
        let mut out = zeroize::Zeroizing::new(vec![Self::default(); x.len()]);
        out.par_iter_mut()
            .zip(x)
            .with_min_len(512)
            .try_for_each(|(s, &x)| Self::from_fr(x).map(|v| *s = v))?;
        Ok(out)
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
const BATCH: usize = 1024;

// 1/x for nonzero x as x^(p-2). The exponent is public, so the sequence of
// operations is fixed. Five-bit windows over odd powers save products.
fn invert(x: Fq) -> Fq {
    const EXPONENT: [u64; 4] = {
        let mut p = Fq::MODULUS.0;
        p[0] -= 2;
        p
    };
    let bit = |i: usize| (EXPONENT[i / 64] >> (i % 64)) & 1 == 1;
    let square = x.square();
    let mut odd = [x; 16];
    for i in 1..16 {
        odd[i] = odd[i - 1] * square;
    }
    let mut out = Fq::ONE;
    let mut end = 256;
    while end > 0 {
        if !bit(end - 1) {
            out.square_in_place();
            end -= 1;
            continue;
        }
        let mut start = end.saturating_sub(5);
        while !bit(start) {
            start += 1;
        }
        let value = (start..end).rev().fold(0, |v, i| 2 * v + bit(i) as usize);
        for _ in start..end {
            out.square_in_place();
        }
        out *= odd[value / 2];
        end = start;
    }
    out
}

struct Buckets<P: SWCurveConfig> {
    values: Vec<Affine<P>>,
    work: Vec<Pair<P>>,
    next: Vec<Pair<P>>,
    prefix: Vec<(Fq, Fq, P::BaseField)>,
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
            prefix: Vec::with_capacity(BATCH),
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
        // Inverse pairs (including a vertical tangent) contribute zero.
        // A doubling uses the same batch inversion as a secant below.
        if left.x == right.x && (left.y != right.y || left.y.is_zero()) {
            *left = Affine::zero();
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
        self.prefix.clear();
        for t in &self.work {
            let denominator = if t.left.x == t.right.x {
                t.left.y.double()
            } else {
                t.right.x - t.left.x
            };
            let (norm, conjugate) = denominator.norm_and_conjugate();
            self.prefix.push((acc, norm, conjugate));
            acc *= norm;
        }
        acc = invert(acc);
        for (t, &(pre, norm, conjugate)) in self.work.iter().zip(&self.prefix).rev() {
            let inv = conjugate.scale(acc * pre);
            acc *= norm;
            let numerator = if t.left.x == t.right.x {
                let xx = t.left.x.square();
                xx.double() + xx + P::COEFF_A
            } else {
                t.right.y - t.left.y
            };
            let u = numerator * inv;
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
const WIDTHS: std::ops::RangeInclusive<usize> = 8..=16;

// Affine additions for this many half-size terms: one per term and one for
// each occupied bucket of `weighted` in every window, and its projective
// sums at their relative cost. A half has 127 bits, so the last window of
// width 14 mostly reads zero. Size from public counts only. Larger bucket
// sets leave the cache of one core.
fn width(terms: usize) -> usize {
    let cost = |w: usize| {
        let buckets = 1 << (w - 1);
        let sums = buckets * terms / (buckets + terms) + (8 << (w / 2));
        let windows = 128usize.div_ceil(w);
        windows * (terms + sums) - if w == 14 { terms / 2 } else { 0 }
    };
    (10..=14).min_by_key(|&w| cost(w)).expect("range")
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
fn window<P: SWCurveConfig>(
    terms: impl Iterator<Item = (Affine<P>, i128)>,
    w: usize,
    off: usize,
) -> Projective<P>
where
    P::BaseField: Denominator,
{
    let mut b = Buckets::<P>::new(1 << (w - 1));
    for (p, v) in terms {
        let d = glv::digit(v, off, w);
        if d == 0 {
            continue;
        }
        let q = if d < 0 { -p } else { p };
        Buckets::queue(&mut b.values, &mut b.work, d.unsigned_abs() as usize - 1, q);
        while b.work.len() >= BATCH {
            b.flush()
        }
    }
    b.weighted(w)
}
#[cfg(test)]
thread_local! {
    static LAST_WINDOW: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
}

fn msm<P: SWCurveConfig>(points: &[Affine<P>], s: &[i128], w: usize) -> Result<Projective<P>>
where
    P::BaseField: Denominator,
{
    if points.len() != s.len() || !WIDTHS.contains(&w) {
        return Err(Error::Plan);
    }
    #[cfg(test)]
    LAST_WINDOW.set(Some((points.len(), w)));
    let wins = (0..128usize.div_ceil(w))
        .into_par_iter()
        .map(|k| window(points.iter().copied().zip(s.iter().copied()), w, k * w))
        .collect::<Vec<_>>();
    Ok(combine(&wins, w))
}

// Public sparsity only. For each proof, group zero and signed unit scalars
// as arkworks does. All other scalars use signed windows over the point and
// its image under the endomorphism, omitting a zero half. No table
// keyed by private scalars, no probes for equality across witness entries.
pub(super) struct Query {
    indices: Box<[usize]>,
    len: usize,
    w: usize,
}

impl Query {
    pub(super) fn new<P: SWCurveConfig>(bases: &[Affine<P>]) -> Self {
        let indices: Box<[_]> = bases
            .iter()
            .enumerate()
            .filter_map(|(i, p)| (!p.is_zero()).then_some(i))
            .collect();
        // Size the buckets once from public bases, before wallet access.
        Self {
            // Many wires hold bits, so expect fewer than two full halves.
            w: width(indices.len() * 5 / 4),
            len: bases.len(),
            indices,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        std::mem::size_of_val(&*self.indices)
    }

    pub(super) fn run<P: glv::Endomorphism>(
        &self,
        bases: &[Affine<P>],
        scalars: &[Scalar],
    ) -> Result<Projective<P>>
    where
        P::BaseField: Denominator,
    {
        self.windows(bases, scalars, self.w)
    }

    /// The same sum for random scalars, which have two full halves.
    pub(super) fn dense<P: glv::Endomorphism>(
        &self,
        bases: &[Affine<P>],
        scalars: &[Scalar],
    ) -> Result<Projective<P>>
    where
        P::BaseField: Denominator,
    {
        self.windows(bases, scalars, width(2 * self.indices.len()))
    }

    fn windows<P: glv::Endomorphism>(
        &self,
        bases: &[Affine<P>],
        scalars: &[Scalar],
        w: usize,
    ) -> Result<Projective<P>>
    where
        P::BaseField: Denominator,
    {
        if bases.len() != self.len || scalars.len() != self.len {
            return Err(Error::Plan);
        }
        let mut units = Projective::<P>::zero();
        let mut points = Vec::with_capacity(2 * self.indices.len());
        let mut digits = zeroize::Zeroizing::new(Vec::with_capacity(2 * self.indices.len()));
        for &i in &self.indices {
            match scalars[i].0 {
                [0, 0] => {}
                [1, 0] => units += bases[i],
                [-1, 0] => units -= bases[i],
                [a, b] => {
                    if a != 0 {
                        points.push(bases[i]);
                        digits.push(a);
                    }
                    if b != 0 {
                        points.push(P::image(&bases[i]));
                        digits.push(b);
                    }
                }
            }
        }
        if points.is_empty() {
            return Ok(units);
        }
        Ok(units + msm(&points, &digits, w)?)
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
    fn inverse_with_a_public_exponent() {
        let mut rng = StdRng::seed_from_u64(9);
        for x in [Fq::ONE, -Fq::ONE, Fq::from(2), Fq::from(u128::MAX)]
            .into_iter()
            .chain((0..64).map(|_| Fq::rand(&mut rng)))
        {
            assert_eq!(Some(invert(x)), x.inverse());
        }
    }

    #[test]
    fn public_width_and_batched_doublings() {
        let g = G1Projective::generator().into_affine();
        // Wider windows only for more terms, across every size in use.
        let mut last = *WIDTHS.start();
        for k in 10..20 {
            let w = width(1 << k);
            assert!(w >= last && WIDTHS.contains(&w), "{k}");
            last = w;
        }
        assert!(width(1 << 10) < width(1 << 19));
        // Points at infinity do not count.
        let mut bases = vec![g; 1 << 13];
        assert_eq!(Query::new(&bases).w, width(bases.len() * 5 / 4));
        bases[1024..].fill(Affine::zero());
        assert_eq!(Query::new(&bases).w, width(1280));
        assert_ne!(width(1280), width((1 << 13) * 5 / 4));

        macro_rules! doubles {
            ($group:ty) => {{
                let g = <$group>::generator().into_affine();
                let points = vec![g; 3 * BATCH];
                let query = Query::new(&points);
                let mut b = Buckets::new(1);
                for _ in 0..2 * BATCH {
                    Buckets::queue(&mut b.values, &mut b.work, 0, g);
                }
                assert_eq!(b.work.len(), BATCH);
                b.flush();
                assert_eq!(b.finish(0), g * Fr::from((2 * BATCH) as u64));
                for count in [1400, 1401, points.len()] {
                    let mut digits = vec![Scalar([0; 2]); points.len()];
                    digits[..count].fill(Scalar::from_fr(Fr::from(512)).unwrap());
                    LAST_WINDOW.set(None);
                    assert_eq!(
                        query.run(&points, &digits).unwrap(),
                        g * Fr::from((count * 512) as u64)
                    );
                    // The width never follows the private count.
                    assert_eq!(LAST_WINDOW.take(), Some((count, query.w)));
                }
                let mut single = [g];
                let mut jobs = Vec::new();
                Buckets::queue(&mut single, &mut jobs, 0, -g);
                assert!(single[0].is_zero() && jobs.is_empty());
            }};
        }
        doubles!(G1Projective);
        doubles!(G2Projective);
    }

    #[test]
    fn signed_windows_cover_every_bit_and_carry() {
        use glv::digit;
        let mut samples = vec![0, 1, -1, i128::MAX, -i128::MAX];
        for k in 0..127 {
            let x = 1i128 << k;
            samples.extend([x, -x, x - 1, 1 - x, x + 1, -x - 1]);
        }
        for w in WIDTHS {
            for &x in &samples {
                let mut y = Fr::ZERO;
                for k in (0..128usize.div_ceil(w)).rev() {
                    let d = digit(x, k * w, w);
                    assert!(d.unsigned_abs() <= 1 << (w - 1));
                    y *= Fr::from(1u64 << w);
                    y += Fr::from(d);
                }
                assert_eq!(y, Fr::from(x), "{x} {w}");
            }
            // A set sign bit alone encodes the negative half-window. All
            // lower bits set (including the overlap) encode positive half.
            for k in 0..(127 / w) {
                let off = k * w;
                let sign = 1i128 << (off + w - 1);
                assert_eq!(digit(sign, off, w), -(1 << (w - 1)));
                if off != 0 {
                    assert_eq!(digit(sign - 1, off, w), 1 << (w - 1));
                }
            }
        }
    }

    #[test]
    fn both_images_multiply_by_the_same_root() {
        use ark_bn254::{g1, g2};
        fn check<P: glv::Endomorphism>() {
            let g = Affine::<P>::generator();
            for p in [g, -g, (g * Fr::from(77)).into_affine(), Affine::zero()] {
                let q = P::image(&p);
                assert!(q.is_on_curve());
                assert_eq!(
                    q,
                    p * <g1::Config as ark_ec::scalar_mul::glv::GLVConfig>::LAMBDA
                );
            }
        }
        check::<g1::Config>();
        check::<g2::Config>();
        // A unit keeps the short path, and a zero half adds no term.
        for (x, halves) in [
            (Fr::ZERO, [0, 0]),
            (Fr::ONE, [1, 0]),
            (-Fr::ONE, [-1, 0]),
            (Fr::from(u64::MAX), [u64::MAX as i128, 0]),
            (-Fr::from(u64::MAX), [-(u64::MAX as i128), 0]),
        ] {
            assert_eq!(Scalar::from_fr(x).unwrap().0, halves);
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
        let digits = x
            .iter()
            .map(|&v| Scalar::from_fr(v).unwrap())
            .collect::<Vec<_>>();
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
                assert_eq!(q.run(&bases, &digits).unwrap(), expected);
                assert_eq!(q.run(&bases, &digits[1..]), Err(Error::Plan));
                assert_eq!(q.run(&bases[1..], &digits[1..]), Err(Error::Plan));
                // Short terms directly, with every width.
                let short = (0..x.len() as i128)
                    .map(|i| (i - 900) << (i % 100))
                    .collect::<Vec<_>>();
                let sum = <$group>::msm(
                    &bases,
                    &short.iter().map(|&v| Fr::from(v)).collect::<Vec<_>>(),
                )
                .unwrap();
                assert_eq!(msm(&bases, &short[1..], 8), Err(Error::Plan));
                assert_eq!(msm(&bases, &short, 7), Err(Error::Plan));
                assert_eq!(msm(&bases, &short, 17), Err(Error::Plan));
                assert_eq!(
                    q.run(&bases, &vec![Scalar([0; 2]); x.len()]).unwrap(),
                    <$group>::ZERO
                );
                for w in WIDTHS {
                    assert_eq!(msm(&bases, &short, w).unwrap(), sum);
                    let mut query = Query::new(&bases);
                    query.w = w;
                    assert_eq!(query.run(&bases, &digits).unwrap(), expected);
                }
                bases
            }};
        }
        let g1 = check!(G1Projective);
        check!(G2Projective);
        assert_eq!(
            glv::Table::new(&g1).run(&g1, &x).unwrap(),
            G1Projective::msm(&g1, &x).unwrap()
        );
    }
}
