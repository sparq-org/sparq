// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit
// (`provekit-prover/src/whir_r1cs.rs`). Single-commitment path only: the witness
// (plus the opening-mask columns and the sumcheck blinding polynomial) is committed
// once with hiding WHIR, a Spartan-style zero-knowledge sumcheck reduces the row
// identities to linear openings at a random row point, and WHIR opens those together
// with the public-input binding and the blinding polynomial.
// Changes from upstream: the row identity is `a·b − c + d⁵ + q(e) = 0` (degree 6 per
// sumcheck variable when `D` or `E` is used, else upstream's degree 3), with `c`
// computed as `Cz`; the R1CS and witness are borrowed instead of moved/cloned; the
// transposed matrices come precomputed from the `Key`; all private randomness comes
// from the transcript's OS-seeded private RNG; the claims `Az(α), Bz(α), Cz(α)` (and
// `Dz(α)`, `Ez(α)`), read off the folded sumcheck tables, are sent as transcript
// messages and opened as one batched form `Σ βᵏ M_k` instead of hinted forms, with
// `β` drawn after the claims; each round omits its linear coefficient, which the
// verifier recovers from the running claim; and the blinding polynomial shares one
// constant term across rounds.

use ark_ff::{AdditiveGroup, Field, UniformRand, Zero};
use whir::{
    algebra::linear_form::LinearForm,
    buffer::Buffer,
    transcript::{ProverState, VerifierMessage},
};

use crate::{
    covector::{
        blinding_weights, build_row_covector, compute_public_eval, make_public_weight,
        OffsetCovector,
    },
    r1cs::{Gates, SALT_LEN},
    reduce::{digit_poly, pow5},
    sumcheck::{eq_evaluations, eval_poly, half, interpolate},
    Error, Fr, Key, TranscriptSponge,
};

/// Produce the raw `(narg_string, hints)` for the rewritten assignment `zr`
/// (already checked by the caller).
pub(crate) fn prove(
    key: &Key,
    zr: &[Fr],
    instance: &[u8; 32],
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let circuit = &*key.circuit;
    let gates = circuit.gates;
    let ds = key.domain_separator.instance(instance);
    let mut merlin = ProverState::<TranscriptSponge>::new(&ds);

    let w1_size = circuit.internal_variables();
    let target_len = key.whir.params().size;
    let blinding_len = gates.blinding_len(key.m_0);
    if w1_size + blinding_len + SALT_LEN > target_len {
        return Err(Error::Internal("witness does not fit the WHIR domain"));
    }

    // Full internal assignment: the rewritten z, then the random opening masks.
    let mut zext = Vec::with_capacity(w1_size);
    zext.extend_from_slice(zr);
    let first_mask = zext.len();
    for _ in 0..gates.num_claims() {
        zext.push(Fr::rand(&mut merlin.rng()));
    }
    if gates.d || gates.e {
        let mut w = Fr::zero();
        let mut next = first_mask + 3;
        if gates.d {
            w += pow5(zext[next]);
            next += 1;
        }
        if gates.e {
            w += digit_poly(zext[next]);
        }
        zext.push(w);
    }
    debug_assert_eq!(zext.len(), w1_size);

    // Committed vector: zext, the blinding polynomial coefficients, salt, zero padding.
    let blinding = Blinding::random(gates.degree(), key.m_0, &mut merlin);
    let mut padded = Vec::with_capacity(target_len);
    padded.extend_from_slice(&zext);
    padded.extend_from_slice(&blinding.coeffs);
    padded.extend((0..SALT_LEN).map(|_| Fr::rand(&mut merlin.rng())));
    padded.resize(target_len, Fr::zero());
    let committed = key.whir.commit(&mut merlin, Buffer::from(padded));

    let (alpha, evals, blinding_eval) = run_zk_sumcheck_prover(key, &zext, &mut merlin, &blinding);

    // Bind the claims before the batching challenge.
    merlin.prover_messages(&evals);
    let beta: Fr = merlin.verifier_message();
    let x: Fr = merlin.verifier_message();
    let row = key.batched_row(&alpha, beta);
    let row_eval = evals.iter().rev().fold(Fr::zero(), |s, &e| s * beta + e);
    let public_eval = compute_public_eval(x, circuit.num_public, &zext);
    drop(zext);

    let domain_size = 1usize << key.m;
    let public_weight = make_public_weight(x, circuit.num_public, domain_size);
    let row = build_row_covector(domain_size, circuit.hash, &alpha, beta, 0..w1_size, row);
    let blinding_covector = OffsetCovector::new(
        blinding_weights(&alpha, gates.degree()),
        w1_size,
        domain_size,
    );
    let forms: [&dyn LinearForm<Fr>; 3] = [&public_weight, &row, &blinding_covector];
    let evaluations = [public_eval, row_eval, blinding_eval];
    let _ = key.whir.prove(&mut merlin, committed, &forms, &evaluations);

    let proof = merlin.proof();
    Ok((proof.narg_string, proof.hints))
}

/// The sumcheck blinding polynomial `G(x) = g₀ + Σ_i g̃_i(x_i)` with each `g̃_i` of
/// degree `degree` and no constant term. Upstream gives every `g_i` its own constant,
/// but only their sum ever enters the transcript, so one shared constant suffices.
/// Layout: `[g₀, g̃_0[1..=degree], g̃_1[1..=degree], …]`.
pub(crate) struct Blinding {
    degree: usize,
    coeffs: Vec<Fr>,
}

impl Blinding {
    fn random(degree: usize, rounds: usize, merlin: &mut ProverState<TranscriptSponge>) -> Self {
        let coeffs = (0..1 + degree * rounds)
            .map(|_| Fr::rand(&mut merlin.rng()))
            .collect();
        Self { degree, coeffs }
    }

    fn rounds(&self) -> usize {
        (self.coeffs.len() - 1) / self.degree
    }

    /// Non-constant coefficients of `g̃_i` (for `X¹ … X^degree`).
    fn g(&self, i: usize) -> &[Fr] {
        &self.coeffs[1 + i * self.degree..1 + (i + 1) * self.degree]
    }

    /// `g̃_i(x)`.
    fn g_at(&self, i: usize, x: Fr) -> Fr {
        self.g(i)
            .iter()
            .rev()
            .fold(Fr::zero(), |acc, &c| acc * x + c)
            * x
    }

    /// `Σ_{x ∈ {0,1}ⁿ} G(x) = 2ⁿ g₀ + 2ⁿ⁻¹ Σ_i g̃_i(1)`.
    fn hypercube_sum(&self) -> Fr {
        let n = self.rounds();
        let ones: Fr = (0..n).map(|i| self.g(i).iter().sum::<Fr>()).sum();
        let pow = Fr::from(2u64).pow([n as u64]);
        pow * self.coeffs[0] + pow * half() * ones
    }

    /// `G(α)`.
    fn eval(&self, alpha: &[Fr]) -> Fr {
        self.coeffs[0]
            + alpha
                .iter()
                .enumerate()
                .map(|(i, &a)| self.g_at(i, a))
                .sum::<Fr>()
    }

    /// Coefficients of round `idx`: `Σ_{x > idx} G(α_<idx, X, x)`.
    fn round(&self, idx: usize, alpha: &[Fr]) -> Vec<Fr> {
        let n = self.rounds();
        let scale = Fr::from(2u64).pow([(n - 1 - idx) as u64]);
        let prefix: Fr = (0..idx).map(|i| self.g_at(i, alpha[i])).sum();
        let suffix: Fr = (idx + 1..n).map(|i| self.g(i).iter().sum::<Fr>()).sum();
        let mut out = Vec::with_capacity(self.degree + 1);
        out.push(scale * (self.coeffs[0] + prefix) + scale * half() * suffix);
        out.extend(self.g(idx).iter().map(|&c| scale * c));
        out
    }
}

/// Values of the line `v(t) = v0 + t·(v1 − v0)` at `0, −1, 2, −2`, by additions only.
#[inline(always)]
fn line(v0: Fr, v1: Fr) -> [Fr; 4] {
    let delta = v1 - v0;
    let m1 = v0 - delta;
    let p2 = v1 + delta;
    [v0, m1, p2, m1 - delta]
}

#[inline(always)]
fn both_zero(x: Fr, y: Fr) -> bool {
    x.is_zero() && y.is_zero()
}

/// The claimed tables in the order `A, B, C, [D], [E]`.
struct Tables<'a> {
    a: &'a [Fr],
    b: &'a [Fr],
    c: &'a [Fr],
    d: Option<&'a [Fr]>,
    e: Option<&'a [Fr]>,
}

impl<'a> Tables<'a> {
    fn new(gates: Gates, tables: &'a [Vec<Fr>]) -> Self {
        let mut rest = tables[3..].iter().map(Vec::as_slice);
        let d = if gates.d { rest.next() } else { None };
        let e = if gates.e { rest.next() } else { None };
        Self {
            a: &tables[0],
            b: &tables[1],
            c: &tables[2],
            d,
            e,
        }
    }

    /// `P = a·b − c + d⁵ + q(e)` at entry `j`.
    #[inline(always)]
    fn row(&self, j: usize) -> Fr {
        let mut p = self.a[j] * self.b[j] - self.c[j];
        if let Some(d) = self.d {
            p += pow5(d[j]);
        }
        if let Some(e) = self.e {
            p += digit_poly(e[j]);
        }
        p
    }
}

/// With the bound variable `X` split off as the top bit of the (current) tables and
/// `w = eq(r_{>idx}, ·)` over the rest, the round polynomial before the `eq(r_idx, X)`
/// factor is `Q(X) = Σ_j w_j·P(t_j + X·(t_{n+j} − t_j))`. Returns
/// `[Q(0), lead(Q), Q(−1), Q(2), Q(−2)]` (the last three only in degree-6 mode;
/// `lead` is the `X²` coefficient in plain mode and the `X⁵` coefficient otherwise).
fn round_sums(gates: Gates, tables: &[Vec<Fr>], w: &[Fr]) -> [Fr; 5] {
    use rayon::prelude::*;
    let t = Tables::new(gates, tables);
    let n = w.len();
    let extended = gates.d || gates.e;
    let add = |mut x: [Fr; 5], y: [Fr; 5]| {
        for (a, b) in x.iter_mut().zip(y) {
            *a += b;
        }
        x
    };
    (0..n)
        .into_par_iter()
        .with_min_len(1 << 10)
        .fold(
            || [Fr::ZERO; 5],
            |mut acc, j| {
                let wj = w[j];
                let (a0, a1, b0, b1) = (t.a[j], t.a[n + j], t.b[j], t.b[n + j]);
                let (c0, c1) = (t.c[j], t.c[n + j]);
                if !extended {
                    acc[0] += wj * (a0 * b0 - c0);
                    acc[1] += wj * ((a1 - a0) * (b1 - b0));
                    return acc;
                }
                let mut p = [Fr::ZERO; 4];
                let mut lead = Fr::ZERO;
                if !both_zero(a0, a1) && !both_zero(b0, b1) {
                    let (va, vb) = (line(a0, a1), line(b0, b1));
                    for k in 0..4 {
                        p[k] = va[k] * vb[k];
                    }
                }
                if !both_zero(c0, c1) {
                    for (x, v) in p.iter_mut().zip(line(c0, c1)) {
                        *x -= v;
                    }
                }
                if let Some(d) = t.d {
                    let (d0, d1) = (d[j], d[n + j]);
                    if !both_zero(d0, d1) {
                        for (x, v) in p.iter_mut().zip(line(d0, d1)) {
                            *x += pow5(v);
                        }
                        lead = pow5(d1 - d0);
                    }
                }
                if let Some(e) = t.e {
                    let (e0, e1) = (e[j], e[n + j]);
                    if !both_zero(e0, e1) {
                        for (x, v) in p.iter_mut().zip(line(e0, e1)) {
                            *x += digit_poly(v);
                        }
                    }
                }
                acc[0] += wj * p[0];
                acc[1] += wj * lead;
                acc[2] += wj * p[1];
                acc[3] += wj * p[2];
                acc[4] += wj * p[3];
                acc
            },
        )
        .reduce(|| [Fr::ZERO; 5], add)
}

/// `Q(1) = Σ_j w_j·P(t_{n+j})`, used only if it cannot be recovered from the claim.
fn sum_at_one(gates: Gates, tables: &[Vec<Fr>], w: &[Fr]) -> Fr {
    use rayon::prelude::*;
    let t = Tables::new(gates, tables);
    let n = w.len();
    (0..n)
        .into_par_iter()
        .with_min_len(1 << 10)
        .map(|j| w[j] * t.row(n + j))
        .sum()
}

/// `t[i] ← t[i] + α·(t[h + i] − t[i])` for the lower half, then drop the upper half.
fn fold(t: &mut Vec<Fr>, alpha: Fr) {
    use rayon::prelude::*;
    let h = t.len() / 2;
    let (lo, hi) = t.split_at_mut(h);
    lo.par_iter_mut()
        .with_min_len(1 << 11)
        .zip(hi.par_iter())
        .for_each(|(x, &y)| *x += alpha * (y - *x));
    t.truncate(h);
}

/// `w'[j] = w[j] + w[h + j]`: sum out the top variable of `eq(r_{>idx}, ·)`.
fn sum_out_top(w: &mut Vec<Fr>) {
    let h = w.len() / 2;
    let (lo, hi) = w.split_at_mut(h);
    for (x, &y) in lo.iter_mut().zip(hi.iter()) {
        *x += y;
    }
    w.truncate(h);
}

/// Zero-knowledge sumcheck for `Σ_x eq(r, x)·(a·b − c + d⁵ + q(e))(x) = 0`, blinded
/// by `ρ·G`. Returns the sumcheck point `α`, the claims (`Az(α), Bz(α), Cz(α)`, then
/// `Dz(α)`, `Ez(α)` when used) and `G(α)`.
///
/// `eq(r, ·)` is never tabulated in full: it factors as
/// `prefix · eq(r_idx, X) · eq(r_{>idx}, ·)`, so each round evaluates the degree
/// `degree − 1` polynomial `Q` (see [`round_sums`]) and multiplies by the linear
/// factor; `Q(1)` follows from the running claim.
fn run_zk_sumcheck_prover(
    key: &Key,
    z: &[Fr],
    merlin: &mut ProverState<TranscriptSponge>,
    blinding: &Blinding,
) -> (Vec<Fr>, Vec<Fr>, Fr) {
    use rayon::prelude::*;
    let m_0 = key.m_0;
    let circuit = &*key.circuit;
    let gates = circuit.gates;
    let degree = gates.degree();
    let q_degree = degree - 1;
    let r: Vec<Fr> = merlin.verifier_message_vec(m_0);
    let matrices = circuit.claimed_matrices();
    let (mut tables, mut w): (Vec<Vec<Fr>>, Vec<Fr>) = rayon::join(
        || {
            matrices
                .par_iter()
                .map(|m| {
                    let mut v = m.mul_vec(&circuit.coeffs, z);
                    v.resize(1 << m_0, Fr::zero());
                    v
                })
                .collect()
        },
        || eq_evaluations(&r[1..], 1 << (m_0 - 1)),
    );

    let mut alpha = Vec::<Fr>::with_capacity(m_0);
    let sum_g = blinding.hypercube_sum();
    merlin.prover_message(&sum_g);
    let rho: Fr = merlin.verifier_message();

    let one = Fr::from(1u64);
    let two = Fr::from(2u64);
    let points = [one, -one, two, -two];
    // Prove Σ (F + ρ·G) over the hypercube equals ρ·Σ G.
    let mut claim = rho * sum_g;
    let mut prefix = one;
    for idx in 0..m_0 {
        if idx > 0 {
            let a = alpha[idx - 1];
            tables.par_iter_mut().for_each(|t| fold(t, a));
            sum_out_top(&mut w);
        }
        let sums = round_sums(gates, &tables, &w);
        let g = blinding.round(idx, &alpha);
        let ri = r[idx];

        // Q(1) from claim = prefix·((1 − r)·Q(0) + r·Q(1)) + ρ·(g(0) + g(1)).
        let g01 = g[0] + eval_poly(&g, one);
        let q1 = (prefix * ri)
            .inverse()
            .map(|inv| ((claim - rho * g01) - prefix * (one - ri) * sums[0]) * inv)
            .unwrap_or_else(|| sum_at_one(gates, &tables, &w));
        let mut values = vec![q1];
        values.extend_from_slice(&sums[2..2 + q_degree - 2]);
        let q = interpolate(sums[0], sums[1], &points[..q_degree - 1], &values, q_degree);

        // h = prefix·((1 − r) + (2r − 1)X)·Q + ρ·g.
        let (l0, l1) = (prefix * (one - ri), prefix * (ri.double() - one));
        let mut h: Vec<Fr> = g.iter().map(|&c| rho * c).collect();
        for (k, &qk) in q.iter().enumerate() {
            h[k] += l0 * qk;
            h[k + 1] += l1 * qk;
        }
        debug_assert_eq!(claim, h[0] + eval_poly(&h, one));

        // The linear coefficient is implied by h(0) + h(1) = claim.
        merlin.prover_message(&h[0]);
        for coeff in &h[2..] {
            merlin.prover_message(coeff);
        }
        let alpha_i: Fr = merlin.verifier_message();
        alpha.push(alpha_i);
        claim = eval_poly(&h, alpha_i);
        prefix *= (one - ri) * (one - alpha_i) + ri * alpha_i;
    }
    // The tables are folded through all but the last challenge: finish the fold to
    // read off the multilinear extensions at α.
    let last = alpha[m_0 - 1];
    let evals = tables.iter().map(|v| v[0] + last * (v[1] - v[0])).collect();
    drop(tables);

    let blinding_eval = blinding.eval(&alpha);
    merlin.prover_hint(&blinding_eval);
    (alpha, evals, blinding_eval)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blinding(degree: usize, rounds: usize) -> Blinding {
        Blinding {
            degree,
            coeffs: (0..1 + degree * rounds)
                .map(|i| Fr::from(3 * i as u64 + 1))
                .collect(),
        }
    }

    #[test]
    fn blinding_rounds_are_consistent() {
        for degree in [3, 6] {
            let g = blinding(degree, 5);
            let alphas: Vec<Fr> = (0..5u64).map(|i| Fr::from(11 + i)).collect();
            let mut claim = g.hypercube_sum();
            // Brute-force hypercube sum.
            let mut brute = Fr::zero();
            for x in 0..32u64 {
                let point: Vec<Fr> = (0..5).map(|b| Fr::from((x >> b) & 1)).collect();
                brute += g.eval(&point);
            }
            assert_eq!(claim, brute);
            for round in 0..5 {
                let p = g.round(round, &alphas[..round]);
                assert_eq!(p.len(), degree + 1);
                assert_eq!(
                    claim,
                    eval_poly(&p, Fr::zero()) + eval_poly(&p, Fr::from(1u64))
                );
                claim = eval_poly(&p, alphas[round]);
            }
            assert_eq!(claim, g.eval(&alphas));
        }
    }
}
