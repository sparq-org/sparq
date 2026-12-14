//! Measures issuer, holder and verifier cost of disclosed re-evaluation over
//! Q1–Q5 for n credentials, and prints one line per (query, n):
//! `SPARQ-BENCH-RESULT ` followed by a JSON object.
//!
//! `cargo run --release --example measure --features fixtures -- [reps]`
//!
//! `reps` defaults to the `REPS` environment variable, else 21. When
//! `SPARQ_BENCH_LABEL` is set, each object carries it as `label`.
//!
//! Timed regions, each repeated `reps` times:
//! - `issuer`: signing all n credentials ([`fixtures::credentials`]).
//! - `holder`: [`present`], which evaluates the request over the credentials
//!   (signature checks, dataset commitment, query) and builds the proof.
//! - `verifier`: [`verify`], which repeats that evaluation and compares the
//!   statement.
//!
//! `presentation_bytes` is the JSON length of the statement plus the JSON
//! length of the proof member.

use std::time::Instant;

use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_vcq_disclosed::fixtures::{self, QUERIES};
use sparq_vcq_disclosed::{present, verify};

const RESULT_MARKER: &str = "SPARQ-BENCH-RESULT ";

fn median_iqr(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    (at(0.5), at(0.25), at(0.75))
}

/// Median and quartiles in milliseconds.
fn time<T>(reps: usize, mut f: impl FnMut() -> T) -> serde_json::Value {
    let mut samples = Vec::with_capacity(reps);
    for _ in 0..reps {
        let start = Instant::now();
        std::hint::black_box(f());
        samples.push(start.elapsed().as_secs_f64() * 1e3);
    }
    let (median, q1, q3) = median_iqr(samples);
    serde_json::json!({"median": median, "q1": q1, "q3": q3})
}

fn reps() -> usize {
    std::env::args()
        .nth(1)
        .or_else(|| std::env::var("REPS").ok())
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(21)
}

fn main() {
    let reps = reps();
    let label = std::env::var("SPARQ_BENCH_LABEL").ok();
    let salt = [0xa5; 32];
    for n in [1, 4] {
        let issuer = time(reps, || fixtures::credentials(n));
        let credentials = fixtures::credentials(n);
        let raw_bytes: usize = credentials
            .iter()
            .map(|c| c.document.len() + c.proof_config.len() + c.signature.len())
            .sum();
        let triples: usize = credentials.iter().map(|c| c.document.lines().count()).sum();
        for q in QUERIES {
            let request = fixtures::request(q.text, DatasetAuthority::HolderDeclared, [7; 32]);
            let holder = time(reps, || {
                present(&request, credentials.clone(), salt).expect("presents")
            });
            let (statement, proof) =
                present(&request, credentials.clone(), salt).expect("presents");
            let verifier = time(reps, || {
                verify(&request, &statement, &proof).expect("verifies")
            });
            let proof_json = serde_json::to_vec(&proof).expect("serializes").len();
            let statement_json = serde_json::to_vec(&statement).expect("serializes").len();
            let mut line = serde_json::json!({
                "method": sparq_vcq_disclosed::METHOD_ID,
                "suite": "eddsa-rdfc-2022",
                "query": q.id,
                "credentials": n,
                "issuers": 1,
                "triples": triples,
                "reps": reps,
                "unit": "milliseconds",
                "admitted": true,
                "issuer": issuer,
                "holder": holder,
                "verifier": verifier,
                "presentation_bytes": statement_json + proof_json,
                "proof_raw_bytes": raw_bytes,
                "proof_json_bytes": proof_json,
            });
            if let Some(label) = &label {
                line["label"] = label.as_str().into();
            }
            println!("{RESULT_MARKER}{line}");
        }
    }
}
