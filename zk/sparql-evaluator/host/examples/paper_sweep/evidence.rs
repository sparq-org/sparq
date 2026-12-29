use super::*;
use measured_prover::{Failure, RSS_SCOPE};
use sparq_proved_evaluator::Presentation;
use sparq_proved_evaluator_model::v3::CanonicalResult;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::time::Duration;

#[path = "coverage.rs"]
mod coverage;
#[path = "roles.rs"]
mod roles;

const VERIFY_SCOPE: &str = "native in-process answer verification; excludes process startup, decoding and the native oracle";
const SUITES: [(&str, Cryptosuite); 2] = [
    ("eddsa", Cryptosuite::EddsaRdfc2022),
    ("merkle", Cryptosuite::EddsaSha256Merkle2026),
];
const COUNTS: [usize; 3] = [1, 2, 4];
const ISSUER_SIZES: [usize; 3] = [32, 48, 64];

struct MatchedCase {
    id: &'static str,
    fixture: &'static str,
    circuit_source_id: &'static str,
    query: &'static str,
}

const MATCHED: [MatchedCase; 3] = [
    MatchedCase {
        id: "q1u",
        fixture: "q1-ask-payment-returned",
        circuit_source_id: "q1-false",
        query: include_str!("../../../fixtures/paper/q1-ask-payment-returned.rq"),
    },
    MatchedCase {
        id: "q2",
        fixture: "q2-select-bag-amounts",
        circuit_source_id: "q2",
        query: include_str!("../../../fixtures/paper/q2-select-bag-amounts.rq"),
    },
    MatchedCase {
        id: "q4",
        fixture: "q4-numeric-filter",
        circuit_source_id: "q4",
        query: include_str!("../../../fixtures/paper/q4-numeric-filter.rq"),
    },
];

fn record(kind: &str) -> Value {
    let build_dirty = match option_env!("SPARQ_BENCH_BUILD_DIRTY") {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    };
    let image_id: String = embedded_authrdf_pin()
        .image_id
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    json!({
        "schema": "sparq.zk-paper-evidence.v2",
        "schema_revision": 2,
        "record_type": kind,
        "build_commit": option_env!("SPARQ_BENCH_BUILD_COMMIT"),
        "build_dirty": build_dirty,
        "image_id": image_id,
        "method": METHOD,
        "relation_version": RELATION_VERSION,
        "wire_version": auth::VERSION,
        "dev_mode": false,
    })
}

fn machine() -> Value {
    let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let os = fs::read_to_string("/etc/os-release").unwrap_or_default();
    json!({
        "provider": std::env::var("SPARQ_BENCH_PROVIDER").ok(),
        "vm_size": std::env::var("SPARQ_BENCH_VM_SIZE").ok(),
        "machine_note": std::env::var("SPARQ_BENCH_MACHINE_NOTE").ok(),
        "processor": cpuinfo.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == "model name").then(|| value.trim())
        }),
        "available_logical_cpus": std::thread::available_parallelism().ok().map(usize::from),
        "memory_kib": meminfo.lines().find_map(|line| {
            line.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<u64>().ok()
        }),
        "os": os.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"'))),
    })
}

fn deadline(args: &Args) -> Option<Instant> {
    args.timeout_seconds
        .map(|seconds| Instant::now() + Duration::from_secs(seconds))
}

fn report_failure(record: &mut Value, failure: &Failure, attempted: &str) {
    record["record_type"] = json!("attempted_not_proved");
    record["status"] = json!("attempted_not_proved");
    record["attempted_not_proved"] = json!({
        "attempted": attempted,
        "stage": failure.stage,
        "reason": failure.reason,
        "detail": failure.detail,
        "peak_rss_kib": failure.peak_rss_kib,
        "peak_rss_scope": RSS_SCOPE,
    });
}

fn signed_payment(n: usize, suite: Cryptosuite) -> Vec<SignedCredential> {
    let config = proof_config(PAYMENT_VM, suite);
    (0..n)
        .map(|i| issue(&payment_document(i), &config, suite, [0x40 + i as u8; 32]).0)
        .collect()
}

fn witness(
    query: &str,
    credentials: Vec<SignedCredential>,
    suite: Cryptosuite,
    mode: SignatureMode,
    nonce: [u8; 32],
    (issuer, method): (&str, &str),
) -> Witness {
    let policy = Policy::new(vec![AuthorizedKey {
        issuer: issuer.into(),
        verification_method: method.into(),
        public_key: key().verifying_key().to_bytes().to_vec(),
    }])
    .with_cryptosuite(suite)
    .with_signature_mode(mode);
    Witness {
        request: Request {
            version: auth::VERSION,
            query: query.into(),
            authority: DatasetAuthority::HolderDeclared,
            policy,
            nonce,
        },
        dataset: PrivateCredentials {
            credentials,
            salt: [0x5a; 32],
        },
    }
}

fn nonce(
    id: &str,
    suite: Cryptosuite,
    mode: SignatureMode,
    n: usize,
    repetition: usize,
) -> [u8; 32] {
    Sha256::digest(format!(
        "paper-evidence:{id}:{}:{}:{n}:{repetition}",
        suite.name(),
        mode.as_str()
    ))
    .into()
}

fn payment_witness(
    case: &MatchedCase,
    credentials: &[SignedCredential],
    mode: SignatureMode,
    repetition: usize,
) -> Witness {
    let suite = Cryptosuite::EddsaRdfc2022;
    witness(
        case.query,
        credentials.to_vec(),
        suite,
        mode,
        nonce(case.id, suite, mode, credentials.len(), repetition),
        (PAYMENT_ISSUER, PAYMENT_VM),
    )
}

fn expected(case: &MatchedCase, n: usize) -> Value {
    match case.id {
        "q1u" => json!({"boolean": false}),
        "q2" => {
            let mut rows = (0..n)
                .flat_map(|_| {
                    ["1250.00", "1250.00", "1310.50"]
                        .map(|amount| [format!("\"{amount}\"^^<{XSD}decimal>")])
                })
                .collect::<Vec<_>>();
            rows.sort();
            json!({"variables": ["amount"], "rows": rows})
        }
        "q4" => {
            let mut rows = (0..n)
                .map(|i| {
                    let segment = if i == 0 {
                        String::new()
                    } else {
                        format!("{i}/")
                    };
                    [format!("<https://bank.example/payments/{segment}2026-08>")]
                })
                .collect::<Vec<_>>();
            rows.sort();
            json!({"variables": ["p"], "rows": rows})
        }
        _ => unreachable!("matched payment case"),
    }
}

pub(super) fn expected_answer(set: &str, id: &str, input: &Witness) -> Option<Value> {
    if set == "main" {
        Some(expected_payment(id, input.dataset.credentials.len()))
    } else {
        coverage::expected(id, input)
    }
}

fn expected_payment(id: &str, n: usize) -> Value {
    if let Some(case) = MATCHED.iter().find(|case| case.fixture == id) {
        return expected(case, n);
    }
    match id {
        "q3-construct-amounts" => {
            let mut lines = Vec::new();
            for index in 0..n {
                let segment = if index == 0 {
                    String::new()
                } else {
                    format!("{index}/")
                };
                for (month, amount) in [("06", "1250.00"), ("07", "1250.00"), ("08", "1310.50")] {
                    lines.push(format!("<https://bank.example/payments/{segment}2026-{month}> <https://bank.example/vocab#amount> \"{amount}\"^^<{XSD}decimal> .\n"));
                }
            }
            lines.sort();
            json!({"ntriples": lines.concat()})
        }
        "q5-string-filter" => {
            json!({"variables": ["p"], "rows": [["<https://bank.example/payments/2026-07>"]]})
        }
        #[cfg(test)]
        "native-fixture" => json!({"boolean": true}),
        _ => panic!("unknown payment fixture: {id}"),
    }
}

pub(super) fn comparable_result(result: &CanonicalResult) -> Value {
    match result {
        CanonicalResult::Ask(value) => json!({"boolean": value}),
        CanonicalResult::Select {
            variables,
            rows,
            order,
        } => {
            let mut rows = rows.clone();
            // The canonicalizer can number the result's blank nodes in any
            // order. Compare distinct identities independently of those labels.
            let mut labels = std::collections::BTreeMap::new();
            for term in rows.iter_mut().flatten().flatten() {
                if term.starts_with("_:") {
                    let next = labels.len();
                    let index = labels.entry(term.clone()).or_insert(next);
                    *term = format!("_:blank{index}");
                }
            }
            if *order == sparq_proved_evaluator_model::RowOrder::Bag {
                rows.sort();
            }
            json!({"variables": variables, "rows": rows})
        }
        CanonicalResult::Graph { ntriples } => json!({"ntriples": ntriples}),
    }
}

fn verify(
    answer: &AnswerPresentation,
    request: &Request,
    guest: &AcceptedGuest,
) -> Result<(auth::Journal, Value), Failure> {
    let mut nonces = CountingNonces::default();
    let inputs = black_box((answer, request, &mut nonces, guest));
    let start = Instant::now();
    let (journal, times) = black_box(verify_answer_with_artifact_timed(
        inputs.0, inputs.1, inputs.2, inputs.3,
    ))
    .map_err(|error| Failure::new("verify", "presentation_verification", error.0))?;
    let verify_ns = start.elapsed().as_nanos();
    Ok((
        journal,
        json!({
            "verify_ns": verify_ns,
            "verify_scope": VERIFY_SCOPE,
            "verifier_receipt_ns": times.receipt.as_nanos(),
            "verifier_signature_ns": times.signatures.map(|time| time.as_nanos()),
            "verifier_request_ns": times.request.as_nanos(),
        }),
    ))
}

fn preparation_error(detail: impl ToString) -> Failure {
    Failure::new("prepare", "witness_preparation", detail)
}

fn prove_answer(
    case: &MatchedCase,
    credentials: &[SignedCredential],
    mode: SignatureMode,
    repetition: usize,
    deadline: Option<Instant>,
) -> Result<(AnswerPresentation, Request, Value), Failure> {
    measured_prover::genuine_mode()?;
    let start = Instant::now();
    let mut witness = payment_witness(case, credentials, mode, repetition);
    let mut detached = Vec::new();
    if mode == SignatureMode::Revealed {
        for credential in &mut witness.dataset.credentials {
            detached.push(credential.signature.drain(..).collect::<Vec<_>>());
        }
    }
    check_query_profile(&witness.request)
        .map_err(|error| Failure::new("prepare", "entry_point_rejection", error.0))?;
    auth::validate_request(&witness.request).map_err(|error| preparation_error(error.0))?;
    auth::dataset_commitment(&witness.dataset, &witness.request.policy)
        .map_err(|error| preparation_error(error.0))?;
    let mut builder = ExecutorEnv::builder();
    builder
        .session_limit(Some(SESSION_LIMIT))
        .segment_limit_po2(SEGMENT_LIMIT_PO2);
    builder.write(&witness).map_err(preparation_error)?;
    let env = builder.build().map_err(preparation_error)?;
    let witness_preparation_ns = start.elapsed().as_nanos();

    let (info, prove_ns, peak_rss_kib) = measured_prover::prove(&env, deadline)?;
    let presentation = Presentation {
        receipt: info.receipt,
    };
    let signatures = if mode == SignatureMode::Revealed {
        // Put the detached signatures in journal order. The independent
        // verifier checks them again, inside its own timing boundary.
        let journal: auth::Journal = presentation
            .receipt
            .journal
            .decode()
            .map_err(preparation_error)?;
        let key = key().verifying_key();
        let signatures = journal
            .signed_messages
            .iter()
            .map(|entry| {
                detached
                    .iter()
                    .find(|signature| {
                        ed25519_dalek::Signature::from_slice(signature).is_ok_and(|signature| {
                            key.verify_strict(&entry.message, &signature).is_ok()
                        })
                    })
                    .cloned()
                    .ok_or_else(|| preparation_error("unmatched revealed signature"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Some(signatures)
    } else {
        None
    };
    let answer = AnswerPresentation {
        presentation,
        signatures,
    };
    let receipt_bytes = serde_json::to_vec(&answer.presentation.receipt)
        .map_err(preparation_error)?
        .len();
    let encoded = serde_json::to_vec(&answer).map_err(preparation_error)?;
    let answer = serde_json::from_slice(&encoded).map_err(preparation_error)?;
    Ok((
        answer,
        witness.request,
        json!({
            "repetition": repetition,
            "witness_preparation_ns": witness_preparation_ns,
            "prove_ns": prove_ns,
            "setup": "fresh_r0vm_process",
            "user_cycles": info.stats.user_cycles,
            "total_cycles": info.stats.total_cycles,
            "segments": info.stats.segments,
            "segment_limit_po2": SEGMENT_LIMIT_PO2,
            "session_limit_cycles": SESSION_LIMIT,
            "peak_rss_kib": peak_rss_kib,
            "peak_rss_scope": RSS_SCOPE,
            "receipt_kind": "succinct",
            "receipt_bytes": receipt_bytes,
            "receipt_encoding": "serde-json-risc0-receipt",
            "presentation_bytes": encoded.len(),
            "presentation_encoding": "serde-json-answer-presentation-v1",
        }),
    ))
}

fn retain(
    dir: &Path,
    answer: &AnswerPresentation,
    request: &Request,
    n: usize,
) -> Result<(), Failure> {
    let io_error = |error: std::io::Error| Failure::new("retain", "artifact_write", error);
    fs::create_dir(dir).map_err(io_error)?;
    for (name, value) in [
        ("answer.json", json!(answer)),
        ("request.json", json!(request)),
        ("credential-count.json", json!(n)),
    ] {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(name))
            .map_err(io_error)?;
        serde_json::to_writer(&mut file, &value)
            .map_err(|error| Failure::new("retain", "artifact_write", error))?;
        file.write_all(b"\n").map_err(io_error)?;
    }
    Ok(())
}

fn quantiles(samples: &[Value], key: &str) -> Value {
    let mut values: Vec<u64> = samples
        .iter()
        .filter_map(|sample| sample[key].as_u64())
        .collect();
    if values.is_empty() {
        return Value::Null;
    }
    values.sort_unstable();
    let percentile = |p: f64| {
        let position = (values.len() - 1) as f64 * p;
        let low = values[position.floor() as usize] as f64;
        let high = values[position.ceil() as usize] as f64;
        low + (high - low) * position.fract()
    };
    let q1 = percentile(0.25);
    let q3 = percentile(0.75);
    json!({"n": values.len(), "median": percentile(0.5), "q1": q1, "q3": q3, "iqr": q3 - q1})
}

fn summarize(samples: &[Value], fields: &[&str]) -> Value {
    Value::Object(
        fields
            .iter()
            .map(|&field| (field.to_owned(), quantiles(samples, field)))
            .collect(),
    )
}

fn matched_configuration(
    args: &Args,
    case: &MatchedCase,
    n: usize,
    guest: &AcceptedGuest,
) -> (Value, bool) {
    let deadline = deadline(args);
    let suite = Cryptosuite::EddsaRdfc2022;
    let mode = SignatureMode::Hidden;
    let id = format!("{}-n{n}", case.id);
    let expected = expected(case, n);
    let credentials = signed_payment(n, suite);
    let disclosed_bytes: Vec<_> = credentials.iter().map(credential_encoded_len).collect();
    let baseline_witness = payment_witness(case, &credentials, mode, 0);
    let baseline_reps = args
        .reps
        .unwrap_or(if args.prove > 0 { args.prove } else { 5 });
    let (baseline, native) = native_baseline_repeated(&baseline_witness, baseline_reps, &[], &[]);
    let mut record = record("matched_cost");
    record.as_object_mut().unwrap().extend(json!({
        "set": "matched",
        "id": id,
        "matched_configuration": id,
        "circuit_query_id": case.id,
        "circuit_source_query_id": if case.id == "q1u" { "q1" } else { case.id },
        "circuit_source_case": format!("{}-n{n}", case.circuit_source_id),
        "zkvm_query_id": case.fixture,
        "query": case.query,
        "n": n,
        "statements_per_credential": credentials.first().map(|credential| credential.document.lines().count()),
        "suite": suite.name(),
        "mode": mode.as_str(),
        "match_notes": "The signed claims agree as quad sets. Both proof configurations use a blank proof node, DataIntegrityProof type, typed cryptosuite, assertionMethod purpose and the same creation time. The circuit uses schnorr-poseidon2-merkle-2026 with the bank #key-1 method. The zkVM uses eddsa-rdfc-2022 with an Ed25519 did:key. These queries read the default graph and never read the verified issuer graph.",
        "signed_claims_nquads": credentials.iter().map(|credential| &credential.document).collect::<Vec<_>>(),
        "credential_proof_config_nquads": credentials.first().map(|credential| &credential.proof_config),
        "expected_result": expected,
        "credential_encoded_bytes": disclosed_bytes,
        "disclosed_credential_bytes": disclosed_bytes.iter().sum::<usize>(),
        "credential_encoding": "serde-json-signed-credential-v1",
        "poseidon2_merkle_disclosed_baseline_exists": false,
        "poseidon2_merkle_disclosed_baseline_scope": "The zkVM native baseline authenticates the two EdDSA suites. It has no schnorr-poseidon2-merkle-2026 credential path.",
        "native_evaluate_runs": baseline,
        "native_evaluate_summary_ns": summarize(&baseline, &["total_ns"]),
        "requested_repetitions": args.prove,
        "configured_timeout_seconds": args.timeout_seconds,
        "machine": machine(),
        "proving_configuration": proving_configuration(),
        "segment_limit_po2": SEGMENT_LIMIT_PO2,
        "session_limit_cycles": SESSION_LIMIT,
    }).as_object().unwrap().clone());

    let result = native
        .as_ref()
        .map(|journal| comparable_result(&journal.result));
    let mut samples = Vec::new();
    let mut failure = match result {
        Ok(result) if result == expected => {
            record["native_result"] = result;
            None
        }
        Ok(result) => {
            record["native_result"] = result;
            Some(Failure::new(
                "native",
                "answer_mismatch",
                "native answer differs from circuit fixture expectation",
            ))
        }
        Err(error) => Some(Failure::new("native", "native_rejection", error.0)),
    };
    record["answer_matches"] = json!(failure.is_none());
    for repetition in 1..=args.prove {
        if failure.is_some() {
            break;
        }
        let result = prove_answer(case, &credentials, mode, repetition, deadline).and_then(
            |(answer, request, mut sample)| {
                let (journal, timing) = verify(&answer, &request, guest)?;
                if comparable_result(&journal.result) != expected
                    || !native.as_ref().is_ok_and(|oracle| {
                        journal.result == oracle.result
                            && journal.dataset_commitment == oracle.dataset_commitment
                    })
                {
                    return Err(Failure::new(
                        "verify",
                        "answer_mismatch",
                        "proved answer differs from circuit fixture expectation",
                    ));
                }
                sample
                    .as_object_mut()
                    .unwrap()
                    .extend(timing.as_object().unwrap().clone());
                for key in [
                    "schema_revision",
                    "build_commit",
                    "build_dirty",
                    "image_id",
                    "dev_mode",
                    "matched_configuration",
                ] {
                    sample[key] = record[key].clone();
                }
                sample["credential_encoded_bytes"] = json!(disclosed_bytes);
                sample["disclosed_credential_bytes"] = record["disclosed_credential_bytes"].clone();
                sample["verified_result"] = comparable_result(&journal.result);
                samples.push(sample);
                if repetition == 1
                    && let Some(dir) = &args.retain
                {
                    retain(dir, &answer, &request, n)?;
                }
                Ok(())
            },
        );
        if let Err(error) = result {
            if error.reason == "answer_mismatch" {
                record["answer_matches"] = json!(false);
            }
            failure = Some(error);
        }
    }
    record["completed_repetitions"] = json!(samples.len());
    record["timing_summary_ns"] = summarize(
        &samples,
        &["witness_preparation_ns", "prove_ns", "verify_ns"],
    );
    record["proofs"] = json!(samples);
    record["status"] = json!(if args.prove == 0 {
        "native_only"
    } else {
        "proved"
    });
    if let Some(failure) = &failure {
        if failure.stage == "retain" {
            record["status"] = json!("retention_failed");
            record["retention_error"] = json!(failure.detail);
        } else {
            report_failure(
                &mut record,
                failure,
                "matched credential authentication, query proof and answer verification",
            );
            record["attempted_not_proved"]["repetition"] = json!(samples.len() + 1);
        }
    }
    (record, failure.is_none())
}

fn matched(args: &Args, guest: &AcceptedGuest) -> Result<(), String> {
    if args.suite.as_deref().is_some_and(|suite| suite != "eddsa")
        || args.mode.as_deref().is_some_and(|mode| mode != "hidden")
        || args.size.is_some()
        || args.blank_free
        || args.execute
        || args.phases
        || args.proof_dir.is_some()
    {
        return Err("matched uses hidden eddsa-rdfc-2022 and its fixed payment fixtures".into());
    }
    let mut configs = Vec::new();
    for case in &MATCHED {
        for n in COUNTS {
            if args.n.is_none_or(|only| only == n)
                && args.only.as_deref().is_none_or(|only| {
                    only == case.id || only == case.fixture || only == format!("{}-n{n}", case.id)
                })
            {
                configs.push((case, n));
            }
        }
    }
    if configs.is_empty() {
        return Err("no matched configuration selected".into());
    }
    if args.retain.is_some() && (configs.len() != 1 || args.prove == 0) {
        return Err("--retain requires a single matched configuration and --prove".into());
    }
    let mut passed = true;
    for (case, n) in configs {
        let (record, ok) = matched_configuration(args, case, n, guest);
        println!("{record}");
        passed &= ok;
    }
    passed
        .then_some(())
        .ok_or_else(|| "one or more matched configurations failed".into())
}

pub(super) fn run(args: &Args) -> Result<(), String> {
    if args.reps == Some(0) || args.timeout_seconds == Some(0) {
        return Err("--reps and --timeout-seconds must be positive".into());
    }
    match args.set.as_str() {
        "identity" => println!("{}", record("build_identity")),
        "coverage" => coverage::run(args)?,
        "matched" | "roles" => {
            let pin = embedded_authrdf_pin();
            let guest = AcceptedGuest::from_artifact(guest_artifact().to_vec(), &pin)
                .map_err(|error| error.0.to_owned())?;
            if args.set == "matched" {
                matched(args, &guest)?;
            } else {
                roles::run(args, &guest)?;
            }
        }
        _ => unreachable!("evidence set checked by caller"),
    }
    Ok(())
}
