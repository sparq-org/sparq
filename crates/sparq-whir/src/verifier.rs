// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit
// (`provekit-verifier/src/whir_r1cs.rs`). Single-commitment path only. Changes from
// upstream: the circuit hash and the transposed matrices are precomputed in the
// `Key` (upstream recomputes both on every verify); the claims `Az(α)`, `Bz(α)`,
// `Cz(α)` are transcript messages opened as one batched form `A + βB + β²C`; the
// public evaluation is computed rather than received; and every failure is an
// `Error` rather than a panic or an `anyhow` string.

use ark_ff::{One, Zero};
use whir::{
    algebra::linear_form::LinearForm,
    transcript::{Proof, VerifierMessage, VerifierState},
};

use crate::{
    covector::{build_row_covector, expand_powers, make_public_weight, OffsetCovector},
    sumcheck::{calculate_eq, eval_cubic_poly},
    Error, Fr, Key, Timer, TranscriptSponge,
};

struct SumcheckOutput {
    r: Vec<Fr>,
    alpha: Vec<Fr>,
    blinding_eval: Fr,
    f_at_alpha: Fr,
}

const REJECT: Error = Error::Rejected;

pub(crate) fn verify(
    key: &Key,
    public: &[Fr],
    instance: &[u8; 32],
    proof: &Proof,
    timer: &mut Timer,
) -> Result<(), Error> {
    let circuit = &*key.circuit;
    let ds = key.domain_separator.instance(instance);
    let mut arthur = VerifierState::<TranscriptSponge>::new(&ds, proof);

    let commitment = key
        .whir
        .receive_commitment(&mut arthur)
        .map_err(|_| REJECT)?;
    let sumcheck = run_sumcheck_verifier(&mut arthur, key.m_0)?;
    let evals: [Fr; 3] = [
        arthur.prover_message().map_err(|_| REJECT)?,
        arthur.prover_message().map_err(|_| REJECT)?,
        arthur.prover_message().map_err(|_| REJECT)?,
    ];
    let beta: Fr = arthur.verifier_message();
    let x: Fr = arthur.verifier_message();
    timer.lap("sumcheck");

    let row = key.batched_row(&sumcheck.alpha, beta);
    timer.lap("batched row");

    let w1_size = circuit.internal_variables();
    let domain_size = 1usize << key.m;
    let public_weight = make_public_weight(x, circuit.num_public, domain_size);
    let row = build_row_covector(
        domain_size,
        circuit.hash,
        &sumcheck.alpha,
        beta,
        0..w1_size,
        row,
    );
    let blinding_covector =
        OffsetCovector::new(expand_powers::<4>(&sumcheck.alpha), w1_size, domain_size);
    let forms: [&dyn LinearForm<Fr>; 3] = [&public_weight, &row, &blinding_covector];
    let evaluations = [
        expected_public_eval(x, public),
        evals[0] + beta * (evals[1] + beta * evals[2]),
        sumcheck.blinding_eval,
    ];
    key.whir
        .verify(&mut arthur, commitment, &forms, &evaluations)
        .map_err(|_| REJECT)?;
    timer.lap("whir");

    let [az, bz, cz] = evals;
    if sumcheck.f_at_alpha != (az * bz - cz) * calculate_eq(&sumcheck.r, &sumcheck.alpha) {
        return Err(REJECT);
    }
    arthur.check_eof().map_err(|_| REJECT)
}

fn run_sumcheck_verifier(
    arthur: &mut VerifierState<'_, TranscriptSponge>,
    m_0: usize,
) -> Result<SumcheckOutput, Error> {
    let r: Vec<Fr> = arthur.verifier_message_vec(m_0);
    let sum_g: Fr = arthur.prover_message().map_err(|_| REJECT)?;
    let rho: Fr = arthur.verifier_message();
    let mut claim = rho * sum_g;
    let mut alpha = vec![Fr::zero(); m_0];
    for item in &mut alpha {
        let h: [Fr; 4] = [
            arthur.prover_message().map_err(|_| REJECT)?,
            arthur.prover_message().map_err(|_| REJECT)?,
            arthur.prover_message().map_err(|_| REJECT)?,
            arthur.prover_message().map_err(|_| REJECT)?,
        ];
        let alpha_i: Fr = arthur.verifier_message();
        *item = alpha_i;
        // h(0) + h(1) = 2·h0 + h1 + h2 + h3.
        if claim != h[0] + h[0] + h[1] + h[2] + h[3] {
            return Err(REJECT);
        }
        claim = eval_cubic_poly(h, alpha_i);
    }
    let blinding_eval: Fr = arthur.prover_hint().map_err(|_| REJECT)?;
    Ok(SumcheckOutput {
        r,
        alpha,
        blinding_eval,
        f_at_alpha: claim - rho * blinding_eval,
    })
}

/// `1 + Σ x^{i+1} · public[i]`: the public weight applied to `(1, public…)`.
fn expected_public_eval(x: Fr, public: &[Fr]) -> Fr {
    let mut expected = Fr::one();
    let mut pow = x;
    for &p in public {
        expected += pow * p;
        pow *= x;
    }
    expected
}
