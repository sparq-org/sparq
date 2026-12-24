// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit
// (`provekit-common/src/utils/{mod,sumcheck}.rs`). The `MaybeUninit`-based array
// unzip is replaced by a safe one so the crate can `forbid(unsafe_code)`.

use std::array;

use ark_ff::{AdditiveGroup, Field, One, Zero};

use crate::Fr;

/// Target single-thread workload size for `T` (about one L1 cache).
pub(crate) const fn workload_size<T: Sized>() -> usize {
    const CACHE_SIZE: usize = 1 << 15;
    CACHE_SIZE / size_of::<T>()
}

/// `ceil(log2(n))`, with `0` for `n <= 1`.
pub(crate) const fn log2_ceil(n: usize) -> usize {
    if n <= 1 {
        0
    } else {
        (usize::BITS - (n - 1).leading_zeros()) as usize
    }
}

/// Unzip `[(T, T); N]` into `([T; N], [T; N])` without `unsafe`.
fn unzip_array<T, const N: usize>(input: [(T, T); N]) -> ([T; N], [T; N]) {
    let mut left: [Option<T>; N] = array::from_fn(|_| None);
    let mut right: [Option<T>; N] = array::from_fn(|_| None);
    for (i, (l, r)) in input.into_iter().enumerate() {
        left[i] = Some(l);
        right[i] = Some(r);
    }
    // Every slot was filled above.
    (left.map(Option::unwrap), right.map(Option::unwrap))
}

/// Unzip `[[(T, T); N]; M]` into `([[T; N]; M], [[T; N]; M])`.
fn unzip_double_array<T, const N: usize, const M: usize>(
    input: [[(T, T); N]; M],
) -> ([[T; N]; M], [[T; N]; M]) {
    unzip_array(input.map(unzip_array))
}

/// Sum a vector-valued function over the boolean hypercube in the leading
/// variable, optionally folding the previous round's challenge in first.
pub(crate) fn sumcheck_fold_map_reduce<const N: usize, const M: usize>(
    mles: [&mut [Fr]; N],
    fold: Option<Fr>,
    map: impl Fn([(Fr, Fr); N]) -> [Fr; M] + Send + Sync + Copy,
) -> [Fr; M] {
    let size = mles[0].len();
    assert!(size.is_power_of_two());
    assert!(size >= 2);
    assert!(mles.iter().all(|mle| mle.len() == size));

    if let Some(fold) = fold {
        assert!(size >= 4);
        let slices = mles.map(|mle| {
            let (p0, tail) = mle.split_at_mut(size / 4);
            let (p1, tail) = tail.split_at_mut(size / 4);
            let (p2, p3) = tail.split_at_mut(size / 4);
            [p0, p1, p2, p3]
        });
        sumcheck_fold_map_reduce_inner::<N, M>(slices, fold, map)
    } else {
        let slices = mles.map(|mle| -> (&[Fr], &[Fr]) { mle.split_at(size / 2) });
        sumcheck_map_reduce_inner::<N, M>(slices, map)
    }
}

fn sumcheck_map_reduce_inner<const N: usize, const M: usize>(
    mles: [(&[Fr], &[Fr]); N],
    map: impl Fn([(Fr, Fr); N]) -> [Fr; M] + Send + Sync + Copy,
) -> [Fr; M] {
    let size = mles[0].0.len();
    if size * N * 2 > workload_size::<Fr>() {
        let pairs = mles.map(|(p0, p1)| (p0.split_at(size / 2), p1.split_at(size / 2)));
        let left = pairs.map(|((l0, _), (l1, _))| (l0, l1));
        let right = pairs.map(|((_, r0), (_, r1))| (r0, r1));
        let (l, r) = rayon::join(
            || sumcheck_map_reduce_inner(left, map),
            || sumcheck_map_reduce_inner(right, map),
        );
        array::from_fn(|i| l[i] + r[i])
    } else {
        let mut result = [Fr::zero(); M];
        for i in 0..size {
            let e = mles.map(|(p0, p1)| (p0[i], p1[i]));
            let local = map(e);
            result.iter_mut().zip(local).for_each(|(r, l)| *r += l);
        }
        result
    }
}

fn sumcheck_fold_map_reduce_inner<const N: usize, const M: usize>(
    mut mles: [[&mut [Fr]; 4]; N],
    fold: Fr,
    map: impl Fn([(Fr, Fr); N]) -> [Fr; M] + Send + Sync + Copy,
) -> [Fr; M] {
    let size = mles[0][0].len();
    if size * N * 4 > workload_size::<Fr>() {
        let pairs = mles.map(|mles| mles.map(|p| p.split_at_mut(size / 2)));
        let (left, right) = unzip_double_array(pairs);
        let (l, r) = rayon::join(
            || sumcheck_fold_map_reduce_inner(left, fold, map),
            || sumcheck_fold_map_reduce_inner(right, fold, map),
        );
        array::from_fn(|i| l[i] + r[i])
    } else {
        let mut result = [Fr::zero(); M];
        for i in 0..size {
            let e = array::from_fn(|j| {
                let mle = &mut mles[j];
                mle[0][i] += fold * (mle[2][i] - mle[0][i]);
                mle[1][i] += fold * (mle[3][i] - mle[1][i]);
                (mle[0][i], mle[1][i])
            });
            let local = map(e);
            result.iter_mut().zip(local).for_each(|(r, l)| *r += l);
        }
        result
    }
}

/// Evaluations of `eq(r, x)` over the boolean hypercube (MSB-first), truncated
/// to `num_entries` elements.
pub(crate) fn eq_evaluations(r: &[Fr], num_entries: usize) -> Vec<Fr> {
    let full_size = 1usize << r.len();
    assert!(num_entries <= full_size);
    if num_entries == 0 {
        return Vec::new();
    }
    let mut result = vec![Fr::zero(); num_entries];
    eval_eq(r, &mut result, Fr::one(), full_size);
    result
}

fn eval_eq(eval: &[Fr], out: &mut [Fr], scalar: Fr, subtree_size: usize) {
    debug_assert!(out.len() <= subtree_size);
    if let Some((&x, tail)) = eval.split_first() {
        let half = subtree_size / 2;
        let left_len = out.len().min(half);
        let right_len = out.len().saturating_sub(half);
        let (o0, o1) = out.split_at_mut(left_len);
        let s1 = scalar * x;
        let s0 = scalar - s1;
        if right_len == 0 {
            eval_eq(tail, o0, s0, half);
        } else if subtree_size > workload_size::<Fr>() {
            rayon::join(
                || eval_eq(tail, o0, s0, half),
                || eval_eq(tail, o1, s1, half),
            );
        } else {
            eval_eq(tail, o0, s0, half);
            eval_eq(tail, o1, s1, half);
        }
    } else {
        out[0] += scalar;
    }
}

/// Evaluate the cubic `poly[0] + poly[1] x + poly[2] x² + poly[3] x³`.
pub(crate) fn eval_cubic_poly(poly: [Fr; 4], point: Fr) -> Fr {
    poly[0] + point * (poly[1] + point * (poly[2] + point * poly[3]))
}

/// `eq(r, alpha) = Π (r_i α_i + (1 − r_i)(1 − α_i))`.
pub(crate) fn calculate_eq(r: &[Fr], alpha: &[Fr]) -> Fr {
    r.iter().zip(alpha).fold(Fr::one(), |acc, (&r, &a)| {
        acc * (r * a + (Fr::one() - r) * (Fr::one() - a))
    })
}

/// `1/2` in the field.
pub(crate) fn half() -> Fr {
    Fr::from(2u64).inverse().unwrap_or(Fr::ZERO)
}

/// Pad with zeros to a power-of-two length of at least 2.
pub(crate) fn pad_to_pow2_len_min2(v: &mut Vec<Fr>) {
    let target = v.len().max(2).next_power_of_two();
    v.resize(target, Fr::zero());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_evaluations_match_calculate_eq() {
        let r: Vec<Fr> = (0..4u64).map(|i| Fr::from(3 + 7 * i)).collect();
        let evals = eq_evaluations(&r, 13);
        for (x, &e) in evals.iter().enumerate() {
            let bits: Vec<Fr> = (0..4)
                .rev()
                .map(|b| Fr::from(((x >> b) & 1) as u64))
                .collect();
            assert_eq!(e, calculate_eq(&r, &bits));
        }
    }

    #[test]
    fn unzip_preserves_order() {
        let (l, r) = unzip_double_array([[(1, 2), (3, 4)], [(5, 6), (7, 8)]]);
        assert_eq!(l, [[1, 3], [5, 7]]);
        assert_eq!(r, [[2, 4], [6, 8]]);
    }
}
