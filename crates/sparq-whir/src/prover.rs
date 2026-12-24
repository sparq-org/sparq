// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit
// (`provekit-prover/src/whir_r1cs.rs`). Single-commitment path only: the witness
// (plus the opening-mask columns and the sumcheck blinding polynomial) is committed
// once with hiding WHIR, a Spartan-style zero-knowledge sumcheck reduces
// `Az ∘ Bz − Cz = 0` to three linear openings at a random row point, and WHIR opens
// those together with the public-input binding and the blinding polynomial.
// Changes from upstream: the R1CS and witness are borrowed instead of moved/cloned;
// the transposed matrices come precomputed from the `Key`; all private randomness
// comes from the transcript's OS-seeded private RNG; and the three claims
// `Az(α)`, `Bz(α)`, `Cz(α)` (read off the folded sumcheck tables) are sent as
// transcript messages and opened as one batched form `A + βB + β²C` instead of
// three hinted forms, with `β` drawn after the claims.

use ark_ff::{AdditiveGroup, One, UniformRand, Zero};
use whir::{
    algebra::linear_form::LinearForm,
    buffer::Buffer,
    transcript::{ProverState, VerifierMessage},
};

use crate::{
    covector::{
        build_row_covector, compute_public_eval, expand_powers, make_public_weight, OffsetCovector,
    },
    r1cs::NUM_MASKS,
    sumcheck::{
        eq_evaluations, eval_cubic_poly, half, pad_to_pow2_len_min2, sumcheck_fold_map_reduce,
    },
    Error, Fr, Key, TranscriptSponge,
};

/// Produce the raw `(narg_string, hints)` for a satisfying assignment `z`
/// (already checked by the caller).
pub(crate) fn prove(key: &Key, z: &[Fr], instance: &[u8; 32]) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let circuit = &*key.circuit;
    let ds = key.domain_separator.instance(instance);
    let mut merlin = ProverState::<TranscriptSponge>::new(&ds);

    let w1_size = circuit.internal_variables();
    let target_len = key.whir.params().size;
    if w1_size + 4 * key.m_0 > target_len {
        return Err(Error::Internal("witness does not fit the WHIR domain"));
    }

    // Full internal assignment: caller z, then the random opening masks.
    let mut zext = Vec::with_capacity(w1_size);
    zext.extend_from_slice(z);
    for _ in 0..NUM_MASKS {
        zext.push(Fr::rand(&mut merlin.rng()));
    }

    // Committed vector: zext, the blinding polynomial coefficients, zero padding.
    let blinding: Vec<[Fr; 4]> = (0..key.m_0)
        .map(|_| std::array::from_fn(|_| Fr::rand(&mut merlin.rng())))
        .collect();
    let mut padded = Vec::with_capacity(target_len);
    padded.extend_from_slice(&zext);
    for coeffs in &blinding {
        padded.extend_from_slice(coeffs);
    }
    padded.resize(target_len, Fr::zero());
    let committed = key.whir.commit(&mut merlin, Buffer::from(padded));

    let (alpha, evals, blinding_eval) = run_zk_sumcheck_prover(key, &zext, &mut merlin, &blinding);

    // Bind the three claims before the batching challenge.
    merlin.prover_messages(&evals);
    let beta: Fr = merlin.verifier_message();
    let x: Fr = merlin.verifier_message();
    let row = key.batched_row(&alpha, beta);
    let row_eval = evals[0] + beta * (evals[1] + beta * evals[2]);
    let public_eval = compute_public_eval(x, circuit.num_public, &zext);
    drop(zext);

    let domain_size = 1usize << key.m;
    let public_weight = make_public_weight(x, circuit.num_public, domain_size);
    let row = build_row_covector(domain_size, circuit.hash, &alpha, beta, 0..w1_size, row);
    let blinding_covector = OffsetCovector::new(expand_powers::<4>(&alpha), w1_size, domain_size);
    let forms: [&dyn LinearForm<Fr>; 3] = [&public_weight, &row, &blinding_covector];
    let evaluations = [public_eval, row_eval, blinding_eval];
    let _ = key.whir.prove(&mut merlin, committed, &forms, &evaluations);

    let proof = merlin.proof();
    Ok((proof.narg_string, proof.hints))
}

/// Coefficients of round `compute_for` of the blinding sumcheck over
/// `G(x) = Σ_i g_i(x_i)`.
fn compute_blinding_coefficients_for_round(
    g_univariates: &[[Fr; 4]],
    compute_for: usize,
    alphas: &[Fr],
) -> [Fr; 4] {
    let mut compute_for = compute_for;
    let n = g_univariates.len();
    assert!(compute_for <= n);
    assert_eq!(alphas.len(), compute_for);
    let mut all_fixed = false;
    if compute_for == n {
        all_fixed = true;
        compute_for = n - 1;
    }

    // p = Σ_{i<r} g_i(α_i)
    let mut prefix_sum = Fr::zero();
    for i in 0..compute_for {
        prefix_sum += eval_cubic_poly(g_univariates[i], alphas[i]);
    }

    // s = Σ_{i>r}(g_i(0) + g_i(1))
    let mut suffix_sum = Fr::zero();
    for g_coeffs in g_univariates.iter().skip(compute_for + 1) {
        suffix_sum +=
            eval_cubic_poly(*g_coeffs, Fr::zero()) + eval_cubic_poly(*g_coeffs, Fr::one());
    }

    let mut prefix_multiplier = Fr::one();
    for _ in 0..(n - 1 - compute_for) {
        prefix_multiplier = prefix_multiplier.double();
    }
    let suffix_multiplier = prefix_multiplier * half();

    let constant_term_from_other_items =
        prefix_multiplier * prefix_sum + suffix_multiplier * suffix_sum;

    let current = &g_univariates[compute_for];
    let coeffs = [
        prefix_multiplier * current[0] + constant_term_from_other_items,
        prefix_multiplier * current[1],
        prefix_multiplier * current[2],
        prefix_multiplier * current[3],
    ];
    if all_fixed {
        let value = eval_cubic_poly(coeffs, alphas[compute_for]);
        return [value, Fr::zero(), Fr::zero(), Fr::zero()];
    }
    coeffs
}

fn sum_over_hypercube(g_univariates: &[[Fr; 4]]) -> Fr {
    let p = compute_blinding_coefficients_for_round(g_univariates, 0, &[]);
    eval_cubic_poly(p, Fr::zero()) + eval_cubic_poly(p, Fr::one())
}

/// Zero-knowledge sumcheck for `Σ_x eq(r, x)·(a(x)·b(x) − c(x)) = 0`, blinded by
/// `ρ·G`. Returns the sumcheck point `α`, `[Az(α), Bz(α), Cz(α)]` and `G(α)`.
fn run_zk_sumcheck_prover(
    key: &Key,
    z: &[Fr],
    merlin: &mut ProverState<TranscriptSponge>,
    blinding_polynomial: &[[Fr; 4]],
) -> (Vec<Fr>, [Fr; 3], Fr) {
    let m_0 = key.m_0;
    let circuit = &*key.circuit;
    let r: Vec<Fr> = merlin.verifier_message_vec(m_0);
    let ((mut a, mut b), mut eq) = rayon::join(
        || {
            rayon::join(
                || circuit.a.mul_vec(&circuit.coeffs, z),
                || circuit.b.mul_vec(&circuit.coeffs, z),
            )
        },
        || eq_evaluations(&r, 1 << r.len()),
    );
    // c = a ∘ b, which equals Cz for a satisfying assignment.
    let mut c: Vec<Fr> = a.iter().zip(&b).map(|(x, y)| *x * *y).collect();
    for v in [&mut a, &mut b, &mut c] {
        v.resize(1 << m_0, Fr::zero());
    }
    pad_to_pow2_len_min2(&mut a);
    pad_to_pow2_len_min2(&mut b);
    pad_to_pow2_len_min2(&mut c);
    pad_to_pow2_len_min2(&mut eq);

    let mut alpha = Vec::<Fr>::with_capacity(m_0);
    let sum_g = sum_over_hypercube(blinding_polynomial);
    merlin.prover_message(&sum_g);
    let rho: Fr = merlin.verifier_message();

    // Prove Σ (F + ρ·G) over the hypercube equals ρ·Σ G.
    let mut claim = rho * sum_g;
    let mut fold = None;
    let half = half();
    for idx in 0..m_0 {
        let [h0, h_em1, h_inf] =
            sumcheck_fold_map_reduce([&mut a, &mut b, &mut c, &mut eq], fold, |[a, b, c, eq]| {
                let f0 = eq.0 * (a.0 * b.0 - c.0);
                let f_em1 = (eq.0 + eq.0 - eq.1)
                    * ((a.0 + a.0 - a.1) * (b.0 + b.0 - b.1) - (c.0 + c.0 - c.1));
                let f_inf = (eq.1 - eq.0) * (a.1 - a.0) * (b.1 - b.0);
                [f0, f_em1, f_inf]
            });
        if fold.is_some() {
            for v in [&mut a, &mut b, &mut c, &mut eq] {
                v.truncate(v.len() / 2);
            }
        }

        let g = compute_blinding_coefficients_for_round(blinding_polynomial, idx, &alpha);
        let mut h = [Fr::zero(); 4];
        h[0] = h0 + rho * g[0];
        let g_at_minus_one = g[0] - g[1] + g[2] - g[3];
        let combined_at_em1 = h_em1 + rho * g_at_minus_one;
        h[2] = half * (claim + combined_at_em1 - h[0] - h[0] - h[0]);
        h[3] = h_inf + rho * g[3];
        h[1] = claim - h[0] - h[0] - h[3] - h[2];
        debug_assert_eq!(claim, h[0] + h[0] + h[1] + h[2] + h[3]);

        for coeff in &h {
            merlin.prover_message(coeff);
        }
        let alpha_i: Fr = merlin.verifier_message();
        alpha.push(alpha_i);
        fold = Some(alpha_i);
        claim = eval_cubic_poly(h, alpha_i);
    }
    // The tables are folded through all but the last challenge: finish the fold to
    // read off the multilinear extensions at α. (c = a∘b agrees with Cz on the
    // hypercube, so its extension is that of Cz.)
    let last = alpha[m_0 - 1];
    let evals = [&a, &b, &c].map(|v| v[0] + last * (v[1] - v[0]));
    drop((a, b, c, eq));

    let blinding_eval: Fr = blinding_polynomial
        .iter()
        .zip(&alpha)
        .map(|(&coeffs, &a)| eval_cubic_poly(coeffs, a))
        .sum();
    merlin.prover_hint(&blinding_eval);
    (alpha, evals, blinding_eval)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blinding_rounds_are_consistent() {
        let g: Vec<[Fr; 4]> = (0..5u64)
            .map(|i| std::array::from_fn(|j| Fr::from(3 * i + j as u64 + 1)))
            .collect();
        let alphas: Vec<Fr> = (0..5u64).map(|i| Fr::from(11 + i)).collect();
        let mut claim = sum_over_hypercube(&g);
        for round in 0..5 {
            let p = compute_blinding_coefficients_for_round(&g, round, &alphas[..round]);
            assert_eq!(
                claim,
                eval_cubic_poly(p, Fr::zero()) + eval_cubic_poly(p, Fr::one())
            );
            claim = eval_cubic_poly(p, alphas[round]);
        }
        let direct: Fr = g
            .iter()
            .zip(&alphas)
            .map(|(&c, &a)| eval_cubic_poly(c, a))
            .sum();
        assert_eq!(claim, direct);
    }
}
