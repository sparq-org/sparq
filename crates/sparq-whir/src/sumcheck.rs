// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit
// (`provekit-common/src/utils/{mod,sumcheck}.rs`). The fold/map/reduce helper and
// its `MaybeUninit`-based array unzip are gone: the prover now factors `eq` out of
// each round (see `prover::run_zk_sumcheck_prover`).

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

/// Evaluate `Σ poly[k]·xᵏ` (Horner).
pub(crate) fn eval_poly(poly: &[Fr], point: Fr) -> Fr {
    poly.iter()
        .rev()
        .fold(Fr::zero(), |acc, &c| acc * point + c)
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
}
