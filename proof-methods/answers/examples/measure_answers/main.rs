//! Measures full disclosure, selective disclosure (`ecdsa-sd-2023`,
//! `bbs-2023`) and zkRDF through the answer protocol over Q1–Q5 and their
//! positive-ASK forms, for 1 and 4 credentials. Prints one line per
//! (method, query, n): `SPARQ-BENCH-RESULT ` followed by a JSON object.
//!
//! `cargo run --release -p sparq-zk-answers --example measure_answers -- [reps] [methods]`
//!
//! `reps` defaults to the `REPS` environment variable, else 21. `methods` is
//! a comma-separated subset of `full,ecdsa-sd,bbs,zkrdf` (default all, or the
//! `METHODS` environment variable). When `SPARQ_BENCH_LABEL` is set, each
//! object carries it as `label`.
//!
//! Timed regions, each repeated `reps` times:
//! - `issuer`: every issuer signs its one credential under the method's suite
//!   (n credentials in total).
//! - `holder`: [`prove`] and [`AnswerPresentation::encode`]. This is the
//!   request digest, admission, deriving each disclosed credential or the
//!   zkRDF view, the holder's own evaluation (which checks the derived proofs
//!   it is about to send) and encoding.
//! - `verifier`: [`verify`] on the encoded bytes with a fresh challenge store:
//!   decoding, the request digest, admission, every signature or proof check,
//!   re-evaluation of the query over what was disclosed, and challenge use.
//!
//! A query the method refuses is reported once per n with `admitted: false`
//! and the refusal; any other holder or verifier failure aborts the run.

mod fixtures;

use fixtures::{Amounts, Dataset, Issuers, Method, Store};
use sparq_zk_answers::*;
use std::time::Instant;

const RESULT_MARKER: &str = "SPARQ-BENCH-RESULT ";

fn median_iqr(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    (at(0.5), at(0.25), at(0.75))
}

fn stats(samples: Vec<f64>) -> serde_json::Value {
    let (median, q1, q3) = median_iqr(samples);
    serde_json::json!({"median": median, "q1": q1, "q3": q3})
}

/// Median and quartiles of `f` in milliseconds. Each repetition's input is
/// made by `input` and its output dropped outside the timed region.
fn time<I, T>(
    reps: usize,
    mut input: impl FnMut() -> I,
    mut f: impl FnMut(I) -> T,
) -> serde_json::Value {
    let mut samples = Vec::with_capacity(reps);
    for _ in 0..reps {
        let x = input();
        let start = Instant::now();
        let out = std::hint::black_box(f(std::hint::black_box(x)));
        samples.push(start.elapsed().as_secs_f64() * 1e3);
        drop(out);
    }
    stats(samples)
}

/// Whether `e` is the method declining the query or its answer, as opposed
/// to a fault in the bench data, keys or request, which must not be reported
/// as a refusal.
fn is_refusal(e: &Rejection) -> bool {
    use sparq_zkrdf::Error as Z;
    matches!(
        e,
        Rejection::UnsupportedQuery
            | Rejection::RequiresCompleteDataset
            | Rejection::ResultForm
            | Rejection::Capacity
            | Rejection::ZkRdf(
                Z::UnsupportedRdf
                    | Z::UnsupportedQuery
                    | Z::UnsupportedComparison
                    | Z::AbsenceDependent
                    | Z::Aggregate
                    | Z::FalseAsk
                    | Z::NoSolutions
                    | Z::Capacity
            )
    )
}

fn arg_or_env(index: usize, var: &str) -> Option<String> {
    std::env::args()
        .nth(index)
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var(var).ok().filter(|s| !s.is_empty()))
}

fn main() {
    let reps: usize = arg_or_env(1, "REPS")
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(21);
    let methods: Vec<Method> = match arg_or_env(2, "METHODS") {
        None => Method::ALL.to_vec(),
        Some(list) => list
            .split(',')
            .map(|name| {
                *Method::ALL
                    .iter()
                    .find(|m| m.name() == name.trim())
                    .unwrap_or_else(|| panic!("unknown method {name}"))
            })
            .collect(),
    };
    let label = std::env::var("SPARQ_BENCH_LABEL").ok();
    let emit = |mut line: serde_json::Value| {
        if let Some(label) = &label {
            line["label"] = label.as_str().into();
        }
        println!("{RESULT_MARKER}{line}");
    };
    let queries = fixtures::queries();
    for n in [1, 4] {
        let issuers = Issuers::generate(n);
        let data = [Amounts::Decimal, Amounts::Integer].map(|a| (a, Dataset::new(n, a)));
        for &method in &methods {
            let pm = method.proof_method();
            let declaration = pm.declaration();
            let keys = issuers.keys(method);
            let issued: Vec<_> = data
                .iter()
                .map(|(amounts, dataset)| {
                    let cost = time(reps, || (), |()| issuers.issue(method, dataset));
                    (*amounts, cost, issuers.issue(method, dataset))
                })
                .collect();
            for q in &queries {
                let (_, issuer, wallet) = issued
                    .iter()
                    .find(|(a, ..)| *a == q.amounts)
                    .expect("dataset for each amount typing");
                let mut line = serde_json::json!({
                    "method": declaration.iri,
                    "suite": declaration.suite,
                    "query": q.id,
                    "credentials": n,
                    "issuers": n,
                    "amounts": match q.amounts {
                        Amounts::Decimal => "xsd:decimal",
                        Amounts::Integer => "xsd:integer",
                    },
                });
                if let Some(of) = q.equivalent_of {
                    line["equivalent_of"] = of.into();
                }
                let req = fixtures::request(&q.text, &keys, method);
                let first = match prove(pm, &req, wallet, &fixtures::options()) {
                    Ok(p) => p,
                    Err(e) => {
                        assert!(
                            is_refusal(&e),
                            "{} {} n={n}: holder fails: {e:?}",
                            method.name(),
                            q.id
                        );
                        line["admitted"] = false.into();
                        line["reason"] = format!("{e:?}").into();
                        emit(line);
                        continue;
                    }
                };
                let bytes = first.encode();
                let checked = verify(
                    pm,
                    &req,
                    &bytes,
                    &Verifier {
                        audience: fixtures::AUDIENCE,
                        now: &fixtures::now,
                        challenges: &Store::default(),
                    },
                )
                .unwrap_or_else(|e| {
                    panic!("{} {} n={n}: verifier refuses: {e:?}", method.name(), q.id)
                });
                let holder = time(
                    reps,
                    || (),
                    |()| {
                        prove(pm, &req, wallet, &fixtures::options())
                            .expect("proves")
                            .encode()
                    },
                );
                let mut verifier = Vec::with_capacity(reps);
                for _ in 0..reps {
                    let store = Store::default();
                    let v = Verifier {
                        audience: fixtures::AUDIENCE,
                        now: &fixtures::now,
                        challenges: &store,
                    };
                    let start = Instant::now();
                    let out = std::hint::black_box(verify(pm, &req, &bytes, &v).expect("verifies"));
                    verifier.push(start.elapsed().as_secs_f64() * 1e3);
                    drop(out);
                }
                line["admitted"] = true.into();
                line["reps"] = reps.into();
                line["unit"] = "milliseconds".into();
                line["issuer"] = issuer.clone();
                line["holder"] = holder;
                line["verifier"] = stats(verifier);
                line["presentation_bytes"] = bytes.len().into();
                line["credentials_in_presentation"] = fixtures::credentials_in_proof(&first).into();
                line["result_kind"] = serde_json::to_value(checked.result_kind).expect("kind");
                line["result"] = serde_json::to_value(&checked.result).expect("result");
                emit(line);
            }
        }
    }
}
