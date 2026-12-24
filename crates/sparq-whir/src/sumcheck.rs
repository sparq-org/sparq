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

/// Coefficients of the degree-`degree` polynomial with constant term `h0`, leading
/// coefficient `lead` and the given values at `points` (`degree − 1` distinct
/// non-zero points).
pub(crate) fn interpolate(
    h0: Fr,
    lead: Fr,
    points: &[Fr],
    values: &[Fr],
    degree: usize,
) -> Vec<Fr> {
    let n = degree - 1; // unknowns h_1 … h_{degree-1}
    debug_assert!(points.len() == n && values.len() == n);
    // Row for point t: Σ h_k tᵏ = h(t) − h0 − lead·t^degree.
    let mut rows: Vec<Vec<Fr>> = points
        .iter()
        .zip(values)
        .map(|(&t, &v)| {
            let mut row = Vec::with_capacity(n + 1);
            let mut pow = t;
            for _ in 0..n {
                row.push(pow);
                pow *= t;
            }
            row.push(v - h0 - lead * pow);
            row
        })
        .collect();
    // Gauss–Jordan elimination on a scaled Vandermonde system.
    for col in 0..n {
        let pivot = (col..n)
            .find(|&r| !rows[r][col].is_zero())
            .expect("distinct non-zero points");
        rows.swap(col, pivot);
        let inv = rows[col][col].inverse().expect("non-zero pivot");
        for x in rows[col].iter_mut() {
            *x *= inv;
        }
        let pivot_row = rows[col].clone();
        for (r, row) in rows.iter_mut().enumerate() {
            if r != col && !row[col].is_zero() {
                let f = row[col];
                for (x, &p) in row.iter_mut().zip(&pivot_row) {
                    *x -= f * p;
                }
            }
        }
    }
    let mut out = Vec::with_capacity(degree + 1);
    out.push(h0);
    out.extend(rows.iter().map(|r| r[n]));
    out.push(lead);
    out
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

    #[test]
    fn interpolation_recovers_coefficients() {
        let points = [Fr::one(), -Fr::one(), Fr::from(2u64), -Fr::from(2u64)];
        for degree in [2usize, 3, 5] {
            let h: Vec<Fr> = (0..=degree as u64)
                .map(|i| Fr::from(7 * i * i + 3))
                .collect();
            let pts = &points[..degree - 1];
            let values: Vec<Fr> = pts.iter().map(|&t| eval_poly(&h, t)).collect();
            assert_eq!(interpolate(h[0], h[degree], pts, &values, degree), h);
        }
    }
}
