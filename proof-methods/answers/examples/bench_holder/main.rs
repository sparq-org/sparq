//! Runs the proof methods over per-holder credentials of standard SPARQL
//! benchmarks: the fixtures that `bench/vc-holder/credentialise.py` makes
//! from LUBM and WatDiv. Prints one `SPARQ-BENCH-RESULT ` line per (query,
//! credential set, method), followed by a JSON object.
//!
//! `cargo run --release -p sparq-zk-answers --example bench_holder -- FIXTURE.json...`
//!
//! Methods (`METHODS`, comma-separated; default all):
//! - `full`, `ecdsa-sd`, `bbs`, `zkrdf`: the answer protocol, as in the
//!   `measure_answers` example: `issuer`, `holder` ([`prove`] and encoding)
//!   and `verifier` ([`verify`]) times and the presentation size.
//! - `tee`: the TEE method's in-enclave evaluation, natively and without
//!   attestation: `sparq_vcq_disclosed::present`, which is the TEE branch's
//!   `protocol::evaluate`, over the same credentials signed under
//!   `eddsa-rdfc-2022`.
//! - `zkvm`: admission only. The zkVM guest proves the relation that `tee`
//!   evaluates, so a query is admitted when that evaluation succeeds; no
//!   receipt is made.
//! - `circuit`: admission by the circuit planner (`sparq_zk_query::lower`)
//!   at 64 statements per credential and 32 rows per table (its largest buckets); proofs are made
//!   by the circuit driver in `bench/vc-holder/`.
//! - `engine`: sparq's own engine without any proof: loading the union of
//!   the credentials' statements (`load`) and evaluating the query (`query`).
//!
//! `REPS` (default 21) repetitions per timed region; `REPS=0` checks
//! admission only (one proof and one verification). `QUERIES` restricts to
//! the listed query ids, `SETS` to the listed credential sets (`n1`, `n4`).
//! Every object carries `SPARQ_BENCH_LABEL` as `label` when it is set.
//!
//! A refusal by a method is reported with `admitted: false` and the reason;
//! `refusal: false` marks a failure that is not the method declining the
//! query (a fault in the data, keys or request).

#[path = "../measure_answers/fixtures.rs"]
#[allow(dead_code)]
mod fixtures;

use ed25519_dalek::Signer;
use fixtures::{Dataset, Issuers, Method, Store};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_proved_evaluator_model::authenticated_rdf::{
    self as auth, AuthorizedKey, Policy, SignedCredential,
};
use sparq_vcq_disclosed::fixtures as paper;
use sparq_zk_answers::*;
use std::collections::BTreeMap;
use std::time::Instant;

const RESULT_MARKER: &str = "SPARQ-BENCH-RESULT ";

#[derive(Deserialize)]
struct Fixture {
    benchmark: String,
    holders: BTreeMap<String, Holder>,
    queries: Vec<BenchQuery>,
}

#[derive(Deserialize)]
struct Holder {
    iri: String,
    credentials: Vec<Credential>,
}

#[derive(Deserialize)]
struct Credential {
    issuer: String,
    nquads: String,
}

#[derive(Deserialize)]
struct BenchQuery {
    id: String,
    form: String,
    holder: String,
    text: String,
    credentials: BTreeMap<String, Vec<usize>>,
}

fn stats(mut v: Vec<f64>) -> serde_json::Value {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    serde_json::json!({"median": at(0.5), "q1": at(0.25), "q3": at(0.75)})
}

/// Milliseconds of `f` per repetition; inputs are made outside the timed region.
fn time<I, T>(
    reps: usize,
    mut input: impl FnMut() -> I,
    mut f: impl FnMut(I) -> T,
) -> serde_json::Value {
    let samples = (0..reps)
        .map(|_| {
            let x = input();
            let start = Instant::now();
            let out = std::hint::black_box(f(std::hint::black_box(x)));
            let ms = start.elapsed().as_secs_f64() * 1e3;
            drop(out);
            ms
        })
        .collect();
    stats(samples)
}

fn is_refusal(e: &Rejection) -> bool {
    use sparq_zkrdf::Error as Z;
    matches!(
        e,
        Rejection::UnsupportedQuery
            | Rejection::RequiresCompleteDataset
            | Rejection::ResultForm
            | Rejection::ResultSize
            | Rejection::Capacity
            | Rejection::ZkRdf(
                Z::UnsupportedRdf
                    | Z::UnsupportedQuery
                    | Z::UnsupportedComparison
                    | Z::AbsenceDependent
                    | Z::Aggregate
                    | Z::FalseAsk
                    | Z::ResultNotProvable
                    | Z::NoSolutions
                    | Z::Capacity
            )
    )
}

fn list(var: &str) -> Option<Vec<String>> {
    std::env::var(var)
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| s.split(',').map(|x| x.trim().to_owned()).collect())
}

fn verifier(store: &Store) -> Verifier<'_> {
    Verifier {
        audience: fixtures::AUDIENCE,
        now: &fixtures::now,
        challenges: store,
    }
}

/// The answer protocol under one of the four answer methods.
fn answer_method(
    reps: usize,
    method: Method,
    issuers: &Issuers,
    data: &Dataset,
    text: &str,
    line: &mut serde_json::Value,
) {
    let pm = method.proof_method();
    let declaration = pm.declaration();
    line["method"] = declaration.iri.into();
    line["suite"] = declaration.suite.into();
    let keys = issuers.keys(method);
    let wallet = issuers.issue(method, data);
    let req = fixtures::request(text, &keys, method);
    let first = match prove(pm, &req, &wallet, &fixtures::options()) {
        Ok(p) => p,
        Err(e) => {
            line["admitted"] = false.into();
            line["refusal"] = is_refusal(&e).into();
            line["reason"] = format!("{e:?}").into();
            return;
        }
    };
    let bytes = first.encode();
    let checked = match verify(pm, &req, &bytes, &verifier(&Store::default())) {
        Ok(c) => c,
        Err(e) => {
            line["admitted"] = false.into();
            line["refusal"] = false.into();
            line["reason"] = format!("verifier refuses: {e:?}").into();
            return;
        }
    };
    line["admitted"] = true.into();
    line["presentation_bytes"] = bytes.len().into();
    line["credentials_in_presentation"] = fixtures::credentials_in_proof(&first).into();
    line["result_kind"] = serde_json::to_value(checked.result_kind).expect("kind");
    line["result"] = serde_json::to_value(&checked.result).expect("result");
    if reps == 0 {
        return;
    }
    line["issuer"] = time(reps, || (), |()| issuers.issue(method, data));
    line["holder"] = time(
        reps,
        || (),
        |()| {
            prove(pm, &req, &wallet, &fixtures::options())
                .expect("proves")
                .encode()
        },
    );
    line["verifier"] = time(reps, Store::default, |store| {
        verify(pm, &req, &bytes, &verifier(&store)).expect("verifies")
    });
}

/// The credentials signed under `eddsa-rdfc-2022`, one key per issuer, and
/// the verifier's key table, as the TEE and zkVM methods take them.
fn eddsa(credentials: &[&Credential]) -> (Policy, Vec<SignedCredential>) {
    let mut keys = Vec::new();
    let signed = credentials
        .iter()
        .map(|c| {
            let key =
                ed25519_dalek::SigningKey::from_bytes(&Sha256::digest(c.issuer.as_bytes()).into());
            let method = format!("{}#eddsa-rdfc-2022", c.issuer);
            // The paper fixture's proof configuration with this issuer's method;
            // the line order of the canonical form does not change.
            let config = paper::proof_config().replace(paper::VERIFICATION_METHOD, &method);
            let mut message = Vec::with_capacity(64);
            message.extend_from_slice(&Sha256::digest(config.as_bytes()));
            message.extend_from_slice(&Sha256::digest(c.nquads.as_bytes()));
            keys.push(AuthorizedKey {
                issuer: c.issuer.clone(),
                verification_method: method,
                public_key: key.verifying_key().to_bytes().to_vec(),
            });
            SignedCredential {
                document: c.nquads.clone(),
                proof_config: config,
                signature: key.sign(&message).to_bytes().to_vec(),
            }
        })
        .collect();
    (Policy::new(keys), signed)
}

fn tee(reps: usize, credentials: &[&Credential], text: &str, line: &mut serde_json::Value) -> bool {
    line["method"] = sparq_vcq_tee::METHOD_ID.into();
    line["platform"] = "native, no attestation".into();
    let (policy, signed) = eddsa(credentials);
    let request = |nonce: [u8; 32]| auth::Request {
        version: auth::VERSION,
        query: text.to_owned(),
        authority: DatasetAuthority::HolderDeclared,
        policy: policy.clone(),
        nonce,
    };
    let salt = sparq_vcq_tee::protocol::draw_salt().expect("operating-system randomness");
    let mut counter = 0u64;
    let mut nonce = || {
        counter += 1;
        Sha256::digest(counter.to_le_bytes()).into()
    };
    match sparq_vcq_disclosed::present(&request(nonce()), signed.clone(), salt) {
        Ok((statement, _)) => {
            line["admitted"] = true.into();
            line["statement_bytes"] = serde_json::to_vec(&statement).map_or(0, |v| v.len()).into();
        }
        Err(rejected) => {
            line["admitted"] = false.into();
            line["refusal"] = true.into();
            line["reason"] = rejected.0.into();
            return false;
        }
    }
    if reps > 0 {
        line["evaluation"] = time(
            reps,
            || (request(nonce()), signed.clone()),
            |(r, c)| {
                sparq_vcq_disclosed::present(&r, c, salt)
                    .map(|(s, _)| s)
                    .expect("evaluates")
            },
        );
    }
    true
}

fn circuit(n: usize, text: &str, line: &mut serde_json::Value) {
    line["method"] = "urn:sparq:vcq:method:noir-query:v1".into();
    line["stage"] = "planner".into();
    let bounds = sparq_zk_query::capacity::Bounds {
        credentials: n as u32,
        quads_per_credential: 64,
        rows_per_table: 32,
    };
    match sparq_zk_query::lower::lower(text, bounds) {
        Ok(_) => line["admitted"] = true.into(),
        Err(e) => {
            line["admitted"] = false.into();
            line["refusal"] = true.into();
            line["reason"] = e.to_string().into();
        }
    }
}

fn engine(reps: usize, credentials: &[&Credential], text: &str, line: &mut serde_json::Value) {
    line["method"] = "engine:sparq".into();
    line["admitted"] = true.into();
    let union: String = credentials.iter().map(|c| c.nquads.as_str()).collect();
    let load = || sparq_core::Graph::load_str(&union, "ntriples").expect("loads");
    let graph = load();
    let ask = text.contains("ASK");
    // The effective boolean value rules that the proof methods use.
    let budget = sparq_engine::QueryBudget {
        ebv_semantics: Some(sparq_proved_evaluator_model::authenticated_rdf::EBV_SEMANTICS),
        ..Default::default()
    };
    let run = |g: &sparq_core::Graph| -> usize {
        if ask {
            usize::from(sparq_engine::ask_with_budget(g, text, &budget).expect("evaluates"))
        } else {
            sparq_engine::query_with_budget(g, text, &budget)
                .expect("evaluates")
                .rows
                .len()
        }
    };
    line["result_rows"] = run(&graph).into();
    line["statements"] = graph.len().into();
    if reps > 0 {
        line["load"] = time(reps, || (), |()| load());
        line["evaluation"] = time(reps, || (), |()| run(&graph));
    }
}

fn main() {
    let reps: usize = std::env::var("REPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(21);
    let methods = list("METHODS").unwrap_or_else(|| {
        [
            "full", "ecdsa-sd", "bbs", "zkrdf", "tee", "zkvm", "circuit", "engine",
        ]
        .map(String::from)
        .to_vec()
    });
    let only = list("QUERIES");
    let sets = list("SETS");
    let label = std::env::var("SPARQ_BENCH_LABEL").ok();
    for path in std::env::args().skip(1) {
        let fixture: Fixture =
            serde_json::from_slice(&std::fs::read(&path).expect("reads fixture"))
                .expect("fixture JSON");
        for q in &fixture.queries {
            if only.as_ref().is_some_and(|o| !o.contains(&q.id)) {
                continue;
            }
            let holder = &fixture.holders[&q.holder];
            for (set, indices) in &q.credentials {
                if sets.as_ref().is_some_and(|s| !s.contains(set)) {
                    continue;
                }
                let creds: Vec<&Credential> =
                    indices.iter().map(|&i| &holder.credentials[i]).collect();
                let base = serde_json::json!({
                    "benchmark": fixture.benchmark,
                    "query": q.id,
                    "form": q.form,
                    "subject": holder.iri,
                    "set": set,
                    "credentials": creds.len(),
                    "issuers": creds.iter().map(|c| c.issuer.as_str()).collect::<std::collections::BTreeSet<_>>().len(),
                    "statements": creds.iter().map(|c| c.nquads.lines().count()).sum::<usize>(),
                    "reps": reps,
                    "unit": "milliseconds",
                });
                let issuers = Issuers::for_iris(creds.iter().map(|c| c.issuer.clone()).collect());
                let data = Dataset::from_texts(creds.iter().map(|c| c.nquads.clone()).collect());
                for m in &methods {
                    let mut line = base.clone();
                    match m.as_str() {
                        "tee" => {
                            tee(reps, &creds, &q.text, &mut line);
                        }
                        "zkvm" => {
                            let mut relation = base.clone();
                            let admitted = tee(0, &creds, &q.text, &mut relation);
                            line["method"] =
                                "urn:sparq:vcq:method:risc0-authenticated-rdf:v6".into();
                            line["stage"] =
                                "native execution of the guest relation; no receipt".into();
                            line["admitted"] = admitted.into();
                            if let Some(reason) = relation.get("reason") {
                                line["reason"] = reason.clone();
                                line["refusal"] = true.into();
                            }
                        }
                        "circuit" => circuit(creds.len(), &q.text, &mut line),
                        "engine" => engine(reps, &creds, &q.text, &mut line),
                        name => {
                            let method = *Method::ALL
                                .iter()
                                .find(|x| x.name() == name)
                                .unwrap_or_else(|| panic!("unknown method {name}"));
                            answer_method(reps, method, &issuers, &data, &q.text, &mut line);
                        }
                    }
                    if let Some(label) = &label {
                        line["label"] = label.as_str().into();
                    }
                    println!("{RESULT_MARKER}{line}");
                }
            }
        }
    }
}
