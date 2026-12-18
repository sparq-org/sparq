//! Variable-time multiscalar multiplication for checked, public setup points.
//! Only the validator's random coefficients and their field transforms enter
//! here. Keep the points borrowed and read signed windows on demand.
use super::fixed::window;
use crate::Error;
use ark_bn254::Fr;
<<<<<<< HEAD
use ark_ec::{
    short_weierstrass::{Affine, Bucket, Projective, SWCurveConfig},
    AffineRepr,
};
use ark_ff::{AdditiveGroup, BigInteger, Field, PrimeField, Zero};
=======
use ark_ec::{AffineRepr, CurveGroup};
use ark_ff::{BigInteger, PrimeField, Zero};
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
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

<<<<<<< HEAD
#[cfg(test)]
thread_local! {
    static BATCH_STATS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    pub(super) static LAST_BATCH_TERMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static L_BATCH_TERMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REINSERTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TANGENTS: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
    static CANCELLATIONS: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
}

#[cfg(test)]
fn record(counter: &'static std::thread::LocalKey<std::cell::Cell<[usize; 2]>>) {
    let mut counts = counter.get();
    counts[usize::from(REINSERTING.get())] += 1;
    counter.set(counts);
}

// Two finite points removed from one bucket. The pending additions
// are independent, including those destined for the same bucket.
struct Pending<F> {
    index: usize,
    x: F,
    y: F,
    x_sum: F,
    numerator: F,
    denominator: F,
    suffix: F,
}

fn pair<P: SWCurveConfig>(
    buckets: &mut [Affine<P>],
    index: usize,
    point: Affine<P>,
) -> Option<Pending<P::BaseField>> {
    debug_assert!(!point.is_zero());
    let bucket = &mut buckets[index];
    if bucket.is_zero() {
        *bucket = point;
        return None;
    }
    let left = std::mem::replace(bucket, Affine::zero());
    // Use the secant for distinct x. Opposites cancel, including
    // a point with y = 0 added to itself. Otherwise use the tangent.
    let (numerator, denominator) = if left.x != point.x {
        (point.y - left.y, point.x - left.x)
    } else if left.y != point.y || left.y.is_zero() {
        #[cfg(test)]
        record(&CANCELLATIONS);
        return None;
    } else {
        #[cfg(test)]
        record(&TANGENTS);
        let xx = left.x.square();
        (xx.double() + xx + P::COEFF_A, left.y.double())
    };
    Some(Pending {
        index,
        x: left.x,
        y: left.y,
        x_sum: left.x + point.x,
        numerator,
        denominator,
        suffix: P::BaseField::ONE,
    })
}

fn reduce<P: SWCurveConfig>(
    buckets: &mut [Affine<P>],
    jobs: &mut Vec<Pending<P::BaseField>>,
) -> crate::Result<()> {
    // At job i the inverse is 1 / (d_i ... d_last). Multiplying by
    // the saved suffix gives 1 / d_i, then remove d_i for the next job.
    let mut product = P::BaseField::ONE;
    for p in jobs.iter_mut().rev() {
        p.suffix = product;
        product *= p.denominator;
    }
    let mut inverse = product.inverse().ok_or(Error::Key)?;
    #[cfg(test)]
    REINSERTING.set(true);
    let mut next = 0;
    for i in 0..jobs.len() {
        let p = &jobs[i];
        let slope = p.numerator * (inverse * p.suffix);
        inverse *= p.denominator;
        let x = slope.square() - p.x_sum;
        let y = slope * (p.x - x) - p.y;
        // The checked points and nonzero denominator give the affine
        // group sum. Reinsert at the original index. At most one new
        // pair is produced, so writes only touch already consumed jobs.
        if let Some(new) = pair(buckets, p.index, Affine::<P>::new_unchecked(x, y)) {
            jobs[next] = new;
            next += 1;
        }
    }
    #[cfg(test)]
    REINSERTING.set(false);
    #[cfg(test)]
    BATCH_STATS.set((
        BATCH_STATS.get().0.max(jobs.len()),
        BATCH_STATS.get().1.max(next),
    ));
    jobs.truncate(next);
    Ok(())
}

fn batched<P: SWCurveConfig>(
    terms: &[(&Affine<P>, [u64; 4])],
    width: usize,
    windows: usize,
) -> crate::Result<Vec<Bucket<P>>> {
    // Each task reuses the same affine buckets and bounded scratch
    // across consecutive windows. Input points have already passed the
    // decoder's individual curve and subgroup checks.
    #[cfg(test)]
    LAST_BATCH_TERMS.set(terms.len());
    let size = 1 << (width - 1);
    let capacity = (size / 4).min(256);
    let mut sums = vec![Bucket::<P>::ZERO; windows];
    let chunk = windows.div_ceil(rayon::current_num_threads());
    sums.par_chunks_mut(chunk)
        .enumerate()
        .try_for_each(|(block, out)| -> crate::Result<()> {
            let mut values = vec![Affine::<P>::zero(); size];
            let mut jobs = Vec::with_capacity(capacity);
            for (j, result) in out.iter_mut().enumerate() {
                let i = block * chunk + j;
                values.fill(Affine::zero());
                for &(point, ref limbs) in terms {
                    let d = digit(limbs, i * width, width);
                    if d == 0 {
                        continue;
                    }
                    let index = d.unsigned_abs() as usize - 1;
                    if let Some(p) = pair(&mut values, index, if d > 0 { *point } else { -*point })
                    {
                        jobs.push(p);
                        // Collisions can fill the buffer again. Each reduction
                        // decreases the total number of points in flight.
                        while jobs.len() >= capacity {
                            reduce(&mut values, &mut jobs)?;
                        }
                    }
                }
                while !jobs.is_empty() {
                    reduce(&mut values, &mut jobs)?;
                }
                let mut running = Bucket::<P>::ZERO;
                let mut sum = Bucket::<P>::ZERO;
                for point in values.iter().rev() {
                    running += point;
                    sum += &running;
                }
                *result = sum;
            }
            Ok(())
        })?;
    Ok(sums)
}

pub(super) fn checked<P: SWCurveConfig<ScalarField = Fr>>(
    points: &[Affine<P>],
    coefficients: &[Fr],
) -> crate::Result<Projective<P>> {
=======
pub(super) fn checked<G: CurveGroup<ScalarField = Fr>>(
    points: &[G::Affine],
    coefficients: &[Fr],
) -> crate::Result<G> {
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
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
<<<<<<< HEAD
        return Ok(Projective::<P>::ZERO);
=======
        return Ok(G::ZERO);
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
    }

    // Use actual canonical bit lengths (including full-width IFFT outputs)
    // and one extra bit for the carry when the last window is full.
    let width = window_width(terms.len());
    let windows = (bits + 1).div_ceil(width);
<<<<<<< HEAD
    // For small windows keep the original projective additions.
    let sums: Vec<_> = if width >= 10 {
        batched(&terms, width, windows)?
    } else {
        (0..windows)
            .into_par_iter()
            .map(|i| {
                let mut buckets = vec![Bucket::<P>::ZERO; 1 << (width - 1)];
                for &(point, ref limbs) in &terms {
                    let d = digit(limbs, i * width, width);
                    if d > 0 {
                        buckets[d as usize - 1] += point;
                    } else if d < 0 {
                        buckets[(-d) as usize - 1] -= point;
                    }
                }
                // The bucket at index j contributes j + 1 times.
                let mut running = Bucket::<P>::ZERO;
                let mut sum = Bucket::<P>::ZERO;
                for bucket in buckets.iter().rev() {
                    running += bucket;
                    sum += &running;
                }
                sum
            })
            .collect()
    };
    let mut result = Projective::<P>::ZERO;
=======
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
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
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
<<<<<<< HEAD
    use ark_bn254::{g1, g2};
    use ark_ec::{CurveGroup, PrimeGroup, VariableBaseMSM};
    use ark_ff::UniformRand;
=======
    use ark_bn254::{G1Projective as G1, G2Projective as G2};
    use ark_ff::{AdditiveGroup, Field, UniformRand};
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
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

<<<<<<< HEAD
    fn compare<P: SWCurveConfig<ScalarField = Fr>>() {
        let g = Projective::<P>::generator();
        let p = g.into_affine();
        let max = Fr::from(u128::MAX);
        assert_eq!(checked::<P>(&[p], &[]), Err(Error::Plan));
        assert_eq!(checked::<P>(&[], &[max]), Err(Error::Plan));
        assert_eq!(checked::<P>(&[], &[]).unwrap(), Projective::<P>::ZERO);
        assert_eq!(checked::<P>(&[p], &[max]).unwrap(), g * max);
        assert_eq!(
            checked::<P>(&[p], &[Fr::ZERO]).unwrap(),
            Projective::<P>::ZERO
        );
        assert_eq!(
            checked::<P>(&[Affine::<P>::zero()], &[max]).unwrap(),
            Projective::<P>::ZERO
        );
        let neg = (-g).into_affine();
        assert_eq!(checked::<P>(&[p, p, neg], &[max; 3]).unwrap(), g * max);
        assert_eq!(
            checked::<P>(&[p, neg], &[max; 2]).unwrap(),
            Projective::<P>::ZERO
        );

        let mut rng = StdRng::seed_from_u64(7);
        let points: Vec<_> = (0..521)
            .map(|_| Projective::<P>::rand(&mut rng).into_affine())
            .collect();
=======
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
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
        let mut r: Vec<_> = points.iter().map(|_| Fr::rand(&mut rng)).collect();
        // Keep two nonzero positions, including the last, on the sparse pass.
        for sparse in [false, true] {
            if sparse {
                r[1..520].fill(Fr::ZERO);
            }
            assert_eq!(
<<<<<<< HEAD
                checked::<P>(&points, &r).unwrap(),
                Projective::<P>::msm(&points, &r).unwrap()
=======
                checked::<G>(&points, &r).unwrap(),
                G::msm(&points, &r).unwrap()
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
            );
        }
    }

    #[test]
    fn validation_sums_match_arkworks_in_both_groups() {
<<<<<<< HEAD
        compare::<g1::Config>();
        compare::<g2::Config>();
    }

    fn exceptional_buckets<P: SWCurveConfig<ScalarField = Fr>>() {
        let g = Projective::<P>::generator();
=======
        compare::<G1>();
        compare::<G2>();
    }

    fn exceptional_buckets<G: CurveGroup<ScalarField = Fr>>() {
        let g = G::generator();
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
        let p = g.into_affine();
        let neg = (-g).into_affine();
        // At width four the running sum encounters P and then -P in
        // different buckets, so it must pass through the identity.
        let r = [Fr::from(5), Fr::from(3)];
<<<<<<< HEAD
        assert_eq!(checked::<P>(&[p, neg], &r).unwrap(), g.double());
=======
        assert_eq!(checked::<G>(&[p, neg], &r).unwrap(), g.double());
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
        let mut rng = StdRng::seed_from_u64(292);
        let weights = [Fr::rand(&mut rng), Fr::rand(&mut rng)];
        assert_ne!(weights[0], weights[1]);
        for points in [[p, neg], [p, p]] {
            assert_eq!(
<<<<<<< HEAD
                checked::<P>(&points, &weights).unwrap(),
                Projective::<P>::msm(&points, &weights).unwrap()
=======
                checked::<G>(&points, &weights).unwrap(),
                G::msm(&points, &weights).unwrap()
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
            );
        }
        let mut points = Vec::new();
        for _ in 0..128 {
<<<<<<< HEAD
            let q = Projective::<P>::rand(&mut rng);
=======
            let q = G::rand(&mut rng);
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
            points.extend([q, q, -q, -q].map(CurveGroup::into_affine));
        }
        let r: Vec<_> = points.iter().map(|_| Fr::rand(&mut rng)).collect();
        assert_eq!(
<<<<<<< HEAD
            checked::<P>(&points, &r).unwrap(),
            Projective::<P>::msm(&points, &r).unwrap()
=======
            checked::<G>(&points, &r).unwrap(),
            G::msm(&points, &r).unwrap()
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
        );
    }

    #[test]
    fn duplicate_and_opposite_buckets_match_arkworks() {
<<<<<<< HEAD
        exceptional_buckets::<g1::Config>();
        exceptional_buckets::<g2::Config>();
    }

    fn widths<P: SWCurveConfig<ScalarField = Fr>>() {
        let g = Projective::<P>::generator();
=======
        exceptional_buckets::<G1>();
        exceptional_buckets::<G2>();
    }

    fn widths<G: CurveGroup<ScalarField = Fr>>() {
        let g = G::generator();
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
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
<<<<<<< HEAD
            bases.extend([p, Affine::<P>::zero()]);
            r.extend([Fr::ZERO, Fr::ONE]);
            let actual = checked::<P>(&bases, &r).unwrap();
            assert_eq!(actual, g * net, "signed sum at width {width}");
            assert_eq!(
                actual,
                Projective::<P>::msm(&bases, &r).unwrap(),
                "width {width}"
            );
=======
            bases.extend([p, G::Affine::zero()]);
            r.extend([Fr::ZERO, Fr::ONE]);
            let actual = checked::<G>(&bases, &r).unwrap();
            assert_eq!(actual, g * net, "signed sum at width {width}");
            assert_eq!(actual, G::msm(&bases, &r).unwrap(), "width {width}");
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
        }
    }

    #[test]
    fn every_validation_width_matches_arkworks() {
<<<<<<< HEAD
        widths::<g1::Config>();
        widths::<g2::Config>();
    }

    fn exercise_batches<P: SWCurveConfig<ScalarField = Fr>>() {
        // Each scenario starts with fresh counters on this single worker.
        // Index zero is insertion, index one is reinsertion during reduction.
        fn check_branches(tangents: [bool; 2], cancellations: [bool; 2]) {
            assert_eq!(TANGENTS.replace([0; 2]).map(|n| n > 0), tangents);
            assert_eq!(CANCELLATIONS.replace([0; 2]).map(|n| n > 0), cancellations);
        }

        let g = Projective::<P>::generator();
        let p = g.into_affine();
        let q = g.double().into_affine();
        let n = 1 << 13;
        // Force a single bucket to spill repeatedly. Pairs collide again
        // during reduction, sometimes giving the identity or a double.
        let mut bases = vec![p; n];
        let mut r = vec![Fr::ONE; n];
        BATCH_STATS.set((0, 0));
        TANGENTS.set([0; 2]);
        CANCELLATIONS.set([0; 2]);
        let short = checked(&bases[..n - 1], &r[..n - 1]).unwrap();
        assert_eq!(short, g * Fr::from((n - 1) as u64));
        assert_eq!(BATCH_STATS.get(), (0, 0));
        check_branches([false; 2], [false; 2]);
        let dense = checked(&bases, &r).unwrap();
        assert_eq!(dense, g * Fr::from(n as u64));
        assert_eq!(dense, Projective::<P>::msm(&bases, &r).unwrap());
        assert_eq!(BATCH_STATS.get().0, 128);
        assert!(BATCH_STATS.get().1 > 0);
        check_branches([true; 2], [false; 2]);

        // Cross the larger scratch cap and drain a final odd term.
        BATCH_STATS.set((0, 0));
        let wide = 32_769;
        assert_eq!(
            checked(&vec![p; wide], &vec![Fr::ONE; wide]).unwrap(),
            g * Fr::from(wide as u64)
        );
        assert_eq!(BATCH_STATS.get().0, 256);
        assert!(BATCH_STATS.get().1 > 0);
        check_branches([true; 2], [false; 2]);

        // Opposite runs straddle full batches. Every positive run
        // cancels its negative counterpart, leaving the short tail.
        for run in bases.chunks_exact_mut(600) {
            run[300..].fill(-p);
        }
        let tail = g * Fr::from((n % 600) as u64);
        assert_eq!(checked(&bases, &r).unwrap(), tail);
        check_branches([true; 2], [false, true]);

        // Cancel on input, then collide doubled points of both signs.
        for run in bases.chunks_exact_mut(8) {
            run.copy_from_slice(&[p, -p, p, p, -p, -p, p, p]);
        }
        assert_eq!(checked(&bases, &r).unwrap(), g * Fr::from((n / 4) as u64));
        check_branches([true; 2], [true; 2]);

        let mut rng = StdRng::seed_from_u64(148);
        for (i, (base, scalar)) in bases.iter_mut().zip(&mut r).enumerate() {
            *base = [p, -p, p, q, -q, p, q, q][i % 8];
            if i >= n / 2 {
                *scalar = Fr::rand(&mut rng);
            }
        }
        // Add an uneven tail and inactive inputs. The random
        // coefficients also force multiple signed windows per worker.
        bases.extend([q, Affine::zero(), p]);
        r.extend([Fr::ONE, Fr::ONE, Fr::ZERO]);
        let expected = Projective::<P>::msm(&bases, &r).unwrap();
        assert_eq!(checked(&bases, &r).unwrap(), expected);
        rayon::ThreadPoolBuilder::new()
            .num_threads(3)
            .build()
            .unwrap()
            .install(|| assert_eq!(checked(&bases, &r).unwrap(), expected));

        // A cancelling pair never contributes a zero denominator.
        let mut bucket = [p];
        assert!(pair(&mut bucket, 0, -p).is_none());
        assert!(bucket[0].is_zero());
        bucket[0] = p;
        let mut jobs = vec![pair(&mut bucket, 0, q).unwrap()];
        jobs[0].denominator = P::BaseField::ZERO;
        assert_eq!(reduce(&mut bucket, &mut jobs), Err(Error::Key));
    }

    fn random_batches<P: SWCurveConfig<ScalarField = Fr>>() {
        let mut rng = StdRng::seed_from_u64(318);
        let mut bases = Vec::new();
        for i in 0..(1 << 13) {
            let p = Projective::<P>::rand(&mut rng).into_affine();
            bases.push(p);
            if i % 30 == 0 {
                bases.extend([p, -p, Affine::zero()]);
            }
        }
        let scalars: Vec<_> = bases.iter().map(|_| Fr::rand(&mut rng)).collect();
        assert_eq!(
            window_width(
                bases
                    .iter()
                    .zip(&scalars)
                    .filter(|(p, s)| !p.is_zero() && !s.is_zero())
                    .count()
            ),
            10
        );
        assert_eq!(
            checked(&bases, &scalars).unwrap(),
            Projective::<P>::msm(&bases, &scalars).unwrap()
        );
    }

    #[test]
    fn independent_bases_with_repeats_match_arkworks() {
        random_batches::<g1::Config>();
        random_batches::<g2::Config>();
    }

    #[test]
    fn dense_validation_batches_match_in_both_groups() {
        rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| {
                exercise_batches::<g1::Config>();
                exercise_batches::<g2::Config>();
            });
=======
        widths::<G1>();
        widths::<G2>();
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
    }
}
