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
    field::{minus, plus, Factor, Wide},
    r1cs::{Gates, Tables, SALT_LEN},
    reduce::{digit_poly, pow5},
    sumcheck::{eq_evaluations, eval_poly, half},
    Error, Fr, Key, TranscriptSponge,
};

/// Produce the raw `(narg_string, hints)` for the rewritten assignment `zr`
/// (already checked by the caller) and [`crate::Circuit::tables`] of it.
pub(crate) fn prove(
    key: &Key,
    zr: &[Fr],
    mut tables: Vec<Vec<Fr>>,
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

    circuit.complete_tables(&mut tables, &zext, 1 << key.m_0);
    let (alpha, evals, blinding_eval) = run_zk_sumcheck_prover(key, tables, &mut merlin, &blinding);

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

/// Rows per parallel task of the sumcheck.
const MIN_ROWS: usize = 1 << 8;

/// With the bound variable `X` split off as the top bit of the (current) tables and
/// `w = eq(r_{>idx}, ·)` over the rest, the round polynomial before the `eq(r_idx, X)`
/// factor is `Q(X) = Σ_j w_j·P(t_j + X·(t_{n+j} − t_j))`. Returns its coefficients of
/// `X⁰, X², X³, X⁴, X⁵`; the one of `X` follows from the running claim.
fn round_sums(gates: Gates, tables: &[Vec<Fr>], w: &[Fr]) -> [Fr; 5] {
    use rayon::prelude::*;
    let t = Tables::new(gates, tables);
    let n = w.len();
    let two = Fr::from(2u64);
    let six = Fr::from(6u64);
    let eleven = Fr::from(11u64);
    let start = || ([Wide::default(); 5], [Wide::default(); 3]);
    // `sums` are the coefficients, except that `powers` holds the ones of `X²`, `X³`
    // and `X⁴` of the fifth powers without their binomials.
    let chunk = |(k, w): (usize, &[Fr])| {
        let (mut sums, mut powers) = start();
        for (j, &wj) in (k * MIN_ROWS..).zip(w) {
            // Value and slope of each table's line.
            let line = |t: &[Fr]| (t[j], minus(t[n + j], t[j]));
            let (a, a1) = line(t.a);
            let (b, b1) = line(t.b);
            let mut p0 = minus(a * b, t.c[j]);
            let mut p2 = a1 * b1;
            if let Some(e) = t.e {
                // q(e + sX) with q(e) = u(u + 2), u = e² − 3e:
                // u(u + 2) + (…)X + s²(6u + 11)X² + s³(4e − 6)X³ + s⁴X⁴.
                let (e, s) = line(e);
                let u = minus(e.square(), plus(plus(e, e), e));
                let s2 = s.square();
                p0 = plus(p0, u * plus(u, two));
                p2 = plus(p2, s2 * plus(six * u, eleven));
                let e2 = plus(e, e);
                sums[2].add_product(&wj, &(s * s2 * minus(plus(e2, e2), six)));
                sums[3].add_product(&wj, &s2.square());
            }
            sums[0].add_product(&wj, &p0);
            sums[1].add_product(&wj, &p2);
            if let Some(d) = t.d {
                let (d, s) = line(d);
                if !d.is_zero() || !s.is_zero() {
                    // (d + sX)⁵ = d⁵ + (…)X + 10d³s²X² + 10d²s³X³ + 5ds⁴X⁴ + s⁵X⁵.
                    let (d2, s2) = (d.square(), s.square());
                    let (d4, d2s2, s4) = (d2.square(), d2 * s2, s2.square());
                    let (wd, ws) = (wj * d, wj * s);
                    sums[0].add_product(&wd, &d4);
                    powers[0].add_product(&wd, &d2s2);
                    powers[1].add_product(&ws, &d2s2);
                    powers[2].add_product(&wd, &s4);
                    sums[4].add_product(&ws, &s4);
                }
            }
        }
        (sums, powers)
    };
    let (mut sums, powers) =
        w.par_chunks(MIN_ROWS)
            .enumerate()
            .map(chunk)
            .reduce(start, |mut x, y| {
                for (x, y) in x.0.iter_mut().zip(&y.0) {
                    x.merge(y);
                }
                for (x, y) in x.1.iter_mut().zip(&y.1) {
                    x.merge(y);
                }
                x
            });
    for ((sum, power), binomial) in sums[1..4].iter_mut().zip(&powers).zip([10u64, 10, 5]) {
        sum.add_product(&power.finish(), &Fr::from(binomial));
    }
    sums.map(|s| s.finish())
}

/// `Q(1) = Σ_j w_j·P(t_{n+j})`, used only if it cannot be recovered from the claim.
fn sum_at_one(gates: Gates, tables: &[Vec<Fr>], w: &[Fr]) -> Fr {
    use rayon::prelude::*;
    let t = Tables::new(gates, tables);
    let n = w.len();
    (0..n)
        .into_par_iter()
        .with_min_len(MIN_ROWS)
        .map(|j| w[j] * t.row(n + j))
        .sum()
}

/// `t[i] ← t[i] + α·(t[h + i] − t[i])` for the lower half, then drop the upper half.
fn fold(t: &mut Vec<Fr>, alpha: &Factor) {
    use rayon::prelude::*;
    let h = t.len() / 2;
    let (lo, hi) = t.split_at_mut(h);
    lo.par_iter_mut()
        .with_min_len(MIN_ROWS)
        .zip(hi.par_iter())
        .for_each(|(x, &y)| {
            // Long runs of rows leave a table empty.
            if !x.is_zero() || !y.is_zero() {
                *x = plus(*x, alpha.times(minus(y, *x)));
            }
        });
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
    mut tables: Vec<Vec<Fr>>,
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
    let mut w = eq_evaluations(&r[1..], 1 << (m_0 - 1));

    let mut alpha = Vec::<Fr>::with_capacity(m_0);
    let sum_g = blinding.hypercube_sum();
    merlin.prover_message(&sum_g);
    let rho: Fr = merlin.verifier_message();

    let one = Fr::from(1u64);
    // Prove Σ (F + ρ·G) over the hypercube equals ρ·Σ G.
    let mut claim = rho * sum_g;
    let mut prefix = one;
    for idx in 0..m_0 {
        if idx > 0 {
            let a = Factor::new(alpha[idx - 1]);
            tables.par_iter_mut().for_each(|t| fold(t, &a));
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
        let mut q = vec![sums[0], q1 - sums.iter().sum::<Fr>()];
        q.extend_from_slice(&sums[1..q_degree]);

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
