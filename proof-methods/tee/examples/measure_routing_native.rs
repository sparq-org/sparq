//! The TEE attestation method on the routing set
//! (`sparq_vcq_disclosed::fixtures::licence`), run natively on an ordinary
//! machine: the relation the Confidential Space workload and the Nitro
//! enclave run ([`protocol::evaluate`]), then a `gcp-confidential-space`
//! token for the statement digest and request nonce, then the verifier's
//! check ([`cs::verify_attested`]).
//!
//! No attestation service is involved. The token is signed locally with the
//! RS256 test key in `tests/fixtures/` and carries the claims of a
//! Confidential Space token, so the verifier does the work it does on a real
//! token; the token request to the launcher, which dominates the holder's time
//! on a Confidential VM, is not measured here. Use this driver for the
//! evaluation and verification costs and for the methods' admission, not for
//! end-to-end TEE latency.
//!
//! `cargo run --release -p sparq-vcq-tee --example measure_routing_native -- [reps]`
//!
//! Prints one `SPARQ-BENCH-RESULT ` line per query: `evaluation` (the
//! relation), `token_sign` (the local stand-in for the token request),
//! `holder` (their sum per repetition), `verifier` (token and statement
//! checks) in milliseconds, and `presentation_bytes` (statement and proof as
//! JSON) and `attestation_bytes`. A query the relation rejects is reported
//! with `admitted: false` and the reason. `REPS` (default 21) and
//! `SPARQ_BENCH_LABEL` as in the other drivers.

#[path = "support/local.rs"]
mod local;
#[path = "../../routing_output.rs"]
mod routing_output;

use local::now_ms;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_vcq_disclosed::fixtures::licence::{self, Variant};
use sparq_vcq_tee::confidential_space as cs;
use sparq_vcq_tee::protocol;
use std::time::Instant;

const RESULT_MARKER: &str = "SPARQ-BENCH-RESULT ";
fn stats(mut v: Vec<f64>) -> Value {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    json!({"median": at(0.5), "q1": at(0.25), "q3": at(0.75)})
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

fn main() {
    let reps: usize = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("REPS").ok())
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(21);
    let label = std::env::var("SPARQ_BENCH_LABEL").ok();
    let (policy, mut attester) = local::setup();
    let mut counter = 0u64;
    for q in &licence::QUERIES {
        let credentials = vec![licence::credential(q.variant)];
        let mut line = json!({
            "set": "routing",
            "method": sparq_vcq_tee::METHOD_ID,
            "method_name": "tee-native",
            "platform": cs::PLATFORM,
            "attestation": "local RS256 test key (no attestation service)",
            "suite": "eddsa-rdfc-2022",
            "query": q.query.id,
            "question": q.question,
            "variant": match q.variant {
                Variant::Base => "base",
                Variant::AgeFlag => "age-flag",
            },
            "query_text": q.query.text,
            "credentials": 1,
            "issuers": 1,
        });
        let probe = licence::request(q.query.text, DatasetAuthority::HolderDeclared, [7; 32]);
        let salt = protocol::draw_salt().expect("draws a salt");
        match protocol::evaluate(&probe, credentials.clone(), salt) {
            Err(e) => {
                line["admitted"] = false.into();
                line["reason"] = e.0.into();
            }
            Ok(statement) => {
                let (mut evaluation, mut token_sign, mut holder, mut verifier) =
                    (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                let mut sizes = (0, 0);
                for _ in 0..reps {
                    counter += 1;
                    let nonce: [u8; 32] = Sha256::digest(counter.to_le_bytes()).into();
                    let request =
                        licence::request(q.query.text, DatasetAuthority::HolderDeclared, nonce);
                    let credentials = credentials.clone();
                    let salt = protocol::draw_salt().expect("draws a salt");
                    let start = Instant::now();
                    let statement =
                        protocol::evaluate(&request, credentials, salt).expect("evaluates");
                    let evaluated = ms(start);
                    let start = Instant::now();
                    let proof = protocol::attest(cs::PLATFORM, &request, &statement, &mut attester)
                        .expect("attests");
                    let signed = ms(start);
                    evaluation.push(evaluated);
                    token_sign.push(signed);
                    holder.push(evaluated + signed);
                    let statement_json = serde_json::to_vec(&statement).expect("JSON").len();
                    let proof_json = serde_json::to_vec(&proof).expect("JSON").len();
                    sizes = (statement_json + proof_json, proof.attestation.len());
                    let start = Instant::now();
                    let checked = std::hint::black_box(
                        cs::verify_attested(&request, &statement, &proof, &policy, now_ms())
                            .expect("verifies"),
                    );
                    verifier.push(ms(start));
                    drop(checked);
                }
                line["admitted"] = true.into();
                line["reps"] = reps.into();
                line["unit"] = "milliseconds".into();
                line["evaluation"] = stats(evaluation);
                line["token_sign"] = stats(token_sign);
                line["holder"] = stats(holder);
                line["verifier"] = stats(verifier);
                line["presentation_bytes"] = sizes.0.into();
                line["attestation_bytes"] = sizes.1.into();
                line["result"] = serde_json::to_value(&statement.result).expect("result");
            }
        }
        if let Some(label) = &label {
            line["label"] = label.as_str().into();
        }
        routing_output::emit(&line);
    }
}
