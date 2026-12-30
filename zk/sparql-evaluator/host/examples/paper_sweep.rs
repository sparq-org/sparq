// Measurement harness for the ZK SPARQL paper: V6 issuer, holder and verifier
// costs per cryptosuite, signature mode, credential count and size, and query.
//! Runs the paper's query sets over synthetic credentials and writes one JSON
//! object per configuration to stdout.
//!
//! ```text
//! paper_sweep [--set main|sweep|determinism|scoped|matched|coverage|roles|identity]
//!             [--execute] [--phases] [--prove N] [--reps N] [--timeout-seconds N]
//!             [--only ID] [--suite eddsa|merkle] [--mode hidden|revealed]
//!             [--n N] [--size Q] [--retain DIR] [--proof-dir DIR]
//! ```
//!
//! - Native evaluation always runs and records admission, the result size, and
//!   issuer and revealed-mode verifier timings.
//! - `--execute` runs the production V6 image in the executor (`RISC0_SERVER_PATH`)
//!   and records user and padded cycles and segments. These are deterministic.
//! - `--phases` (needs the `phase-cycles` feature) also runs the measurement image
//!   and records the cycles of each [`auth::Phase`].
//! - `--prove N` proves N times with dev mode off, verifies each receipt, and
//!   records proving and verification times and receipt and presentation sizes.
//!
//! Synthetic test material only: every credential is signed with the public
//! RFC 8032 section 7.1 TEST 1 key.

use ed25519_dalek::{SigningKey, Verifier, VerifyingKey};
use risc0_zkvm::{Executor, ExecutorEnv, ExternalProver};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator::authenticated_rdf::{
    AnswerPresentation, check_query_profile, prove_with_artifact, verify_answer_with_artifact_timed,
};
use sparq_proved_evaluator::{
    AcceptedGuest, Error, Nonces, embedded_authrdf_artifact, embedded_authrdf_pin,
};
use sparq_proved_evaluator_model::authenticated_rdf::{
    self as auth, AuthorizedKey, Cryptosuite, Policy, PrivateCredentials, Request, SignatureMode,
    SignedCredential, Witness,
};
use sparq_proved_evaluator_model::{DatasetAuthority, Rejected};
#[path = "paper_sweep/issuance.rs"]
mod issuance;
use issuance::{issue, issue_with_message};
#[path = "paper_sweep/encoding.rs"]
mod encoding;
#[path = "paper_sweep/evidence.rs"]
mod evidence;
#[path = "paper_sweep/measured_prover.rs"]
mod measured_prover;
#[path = "paper_sweep/scoped.rs"]
mod scoped;
use std::path::{Path, PathBuf};
use std::{hint::black_box, time::Instant};

// The method revision is independent of the request and journal wire version.
const RELATION_VERSION: u32 = 6;
const METHOD: &str = "urn:sparq:vcq:method:risc0-authenticated-rdf:v6";
const TEST1_SECRET: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
const ISSUER: &str = "https://issuer.example/sweep";
const VM: &str = "https://issuer.example/sweep#key-1";
const PAYMENT_ISSUER: &str = "https://bank.example/issuers/1";
const PAYMENT_VM: &str = "did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw#z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw";
const SESSION_LIMIT: u64 = 1 << 25;
/// The V6 guest's abort text as the pinned SDK renders it.
const GUEST_ABORT: &str = "Guest panicked: bounded authenticated-RDF relation rejected";
const SEGMENT_LIMIT_PO2: u32 = 20;
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const CRED: &str = "https://www.w3.org/2018/credentials#";

struct Args {
    set: String,
    execute: bool,
    phases: bool,
    prove: usize,
    only: Option<String>,
    suite: Option<String>,
    mode: Option<String>,
    n: Option<usize>,
    size: Option<usize>,
    blank_free: bool,
    reps: Option<usize>,
    timeout_seconds: Option<u64>,
    retain: Option<PathBuf>,
    proof_dir: Option<PathBuf>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            set: "main".into(),
            execute: false,
            phases: false,
            prove: 0,
            only: None,
            suite: None,
            mode: None,
            n: None,
            size: None,
            blank_free: false,
            reps: None,
            timeout_seconds: None,
            retain: None,
            proof_dir: None,
        }
    }
}

fn args() -> Args {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().unwrap_or_else(|| panic!("{flag} needs a value"));
        match flag.as_str() {
            "--set" => args.set = value(),
            "--execute" => args.execute = true,
            "--phases" => args.phases = true,
            "--prove" => args.prove = value().parse().expect("--prove N"),
            "--only" => args.only = Some(value()),
            "--suite" => args.suite = Some(value()),
            "--mode" => args.mode = Some(value()),
            "--n" => args.n = Some(value().parse().expect("--n N")),
            "--size" => args.size = Some(value().parse().expect("--size Q")),
            "--blank-free" => args.blank_free = true,
            "--reps" => args.reps = Some(value().parse().expect("--reps N")),
            "--timeout-seconds" => {
                args.timeout_seconds = Some(value().parse().expect("--timeout-seconds N"))
            }
            "--retain" => args.retain = Some(value().into()),
            "--proof-dir" => args.proof_dir = Some(value().into()),
            other => panic!("unknown argument {other}"),
        }
    }
    assert!(
        matches!(
            args.set.as_str(),
            "main"
                | "sweep"
                | "determinism"
                | "scoped"
                | "matched"
                | "roles"
                | "coverage"
                | "identity"
        ),
        "unknown --set"
    );
    assert!(
        matches!(args.mode.as_deref(), None | Some("hidden" | "revealed")),
        "--mode must be hidden or revealed"
    );
    assert!(
        matches!(args.suite.as_deref(), None | Some("eddsa" | "merkle")),
        "--suite must be eddsa or merkle"
    );
    assert!(
        !args.phases || cfg!(feature = "phase-cycles"),
        "--phases needs the phase-cycles feature"
    );
    args
}

fn hex<const N: usize>(text: &str) -> [u8; N] {
    std::array::from_fn(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&hex(TEST1_SECRET))
}

fn proof_config(method: &str, suite: Cryptosuite) -> String {
    let sec = "https://w3id.org/security#";
    format!(
        "_:proof <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{sec}DataIntegrityProof> .\n\
         _:proof <{sec}cryptosuite> \"{}\"^^<{sec}cryptosuiteString> .\n\
         _:proof <{sec}verificationMethod> <{method}> .\n\
         _:proof <{sec}proofPurpose> <{sec}assertionMethod> .\n\
         _:proof <http://purl.org/dc/terms/created> \"2026-09-01T00:00:00Z\"^^<{XSD}dateTime> .\n",
        suite.name()
    )
}

/// Synthetic sweep credential `i` with `size` statements (at least the 26 core ones).
/// A sweep credential of `size` statements; `blank_free` names the holder with an
/// IRI instead of a blank node, the only blank node in the credential data.
fn sweep_document(i: usize, size: usize, blank_free: bool) -> String {
    let vc = format!("<urn:vc:sweep{i}>");
    let p = format!("<did:example:person{i}>");
    let holder = if blank_free {
        format!("<did:example:holder{i}>")
    } else {
        "_:holder".to_owned()
    };
    let mut lines = vec![
        format!(
            "{vc} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{CRED}VerifiableCredential> ."
        ),
        format!("{vc} <{CRED}issuer> <{ISSUER}> ."),
        format!("{vc} <{CRED}credentialSubject> {p} ."),
        format!("{vc} <{CRED}credentialSubject> {holder} ."),
        format!("{holder} <http://ex/nickname> \"Ali{i}\" ."),
        format!("{p} <http://ex/name> \"Alice{i}\" ."),
        format!("{p} <http://ex/label> \"Bonjour\"@fr ."),
        format!("{p} <http://ex/age> \"{}\"^^<{XSD}integer> .", 30 + i),
        format!(
            "{p} <http://ex/balance> \"{}.50\"^^<{XSD}decimal> .",
            1250 + i
        ),
        format!("{p} <http://ex/score> \"0.75\"^^<{XSD}double> ."),
        format!(
            "{p} <http://ex/since> \"2020-01-0{}T00:00:00Z\"^^<{XSD}dateTime> .",
            1 + i % 9
        ),
        format!("{p} <http://ex/active> \"true\"^^<{XSD}boolean> ."),
        format!("{p} <http://ex/knows> <did:example:friend{i}_0> ."),
    ];
    for k in 0..6 {
        lines.push(format!(
            "<did:example:friend{i}_{k}> <http://ex/knows> <did:example:friend{i}_{}> .",
            k + 1
        ));
    }
    for k in 0..7 {
        lines.push(format!(
            "<did:example:friend{i}_{k}> <http://ex/name> \"Friend{i}_{k}\" ."
        ));
    }
    let mut tag = 0;
    while lines.len() < size {
        lines.push(format!("{p} <http://ex/tag> \"t{tag}\" ."));
        tag += 1;
    }
    lines.join("\n") + "\n"
}

/// The payment credential behind Q1–Q5 for subject `i`; `i = 0` is the recorded fixture.
fn payment_document(i: usize) -> String {
    let subject = if i == 0 {
        "did:example:abcdefgh".to_owned()
    } else {
        format!("did:example:customer{i}")
    };
    let vc = if i == 0 {
        "urn:uuid:7d1c2b4e-6f0a-4c39-9a51-2b8e3f4d5a60".to_owned()
    } else {
        format!("urn:vc:payments{i}")
    };
    let bank = "https://bank.example/vocab#";
    let mut lines = Vec::new();
    for (month, amount) in [("06", "1250.00"), ("07", "1250.00"), ("08", "1310.50")] {
        let payment = if i == 0 {
            format!("https://bank.example/payments/2026-{month}")
        } else {
            format!("https://bank.example/payments/{i}/2026-{month}")
        };
        lines.push(format!("<{subject}> <{bank}payment> <{payment}> ."));
        lines.push(format!(
            "<{payment}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{bank}Payment> ."
        ));
        lines.push(format!(
            "<{payment}> <{bank}amount> \"{amount}\"^^<{XSD}decimal> ."
        ));
        lines.push(format!(
            "<{payment}> <{bank}paymentStatus> <{bank}Settled> ."
        ));
    }
    lines.push(format!("<{vc}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{bank}PaymentHistoryCredential> ."));
    lines.push(format!(
        "<{vc}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{CRED}VerifiableCredential> ."
    ));
    lines.push(format!("<{vc}> <{CRED}credentialSubject> <{subject}> ."));
    lines.push(format!("<{vc}> <{CRED}issuer> <{PAYMENT_ISSUER}> ."));
    lines.push(format!(
        "<{vc}> <{CRED}validFrom> \"2026-09-01T00:00:00Z\"^^<{XSD}dateTime> ."
    ));
    lines.join("\n") + "\n"
}

// Serialize before removing revealed-mode signatures from the private witness.
fn credential_encoded_len(credential: &SignedCredential) -> usize {
    serde_json::to_vec(credential)
        .expect("complete secured credential encoding")
        .len()
}

struct Config {
    suite: Cryptosuite,
    mode: SignatureMode,
    n: usize,
    size: usize,
}

#[derive(Default)]
struct CountingNonces(Vec<[u8; 32]>);

impl Nonces for CountingNonces {
    fn consume(&mut self, nonce: [u8; 32]) -> Result<bool, Error> {
        if self.0.contains(&nonce) {
            return Ok(false);
        }
        self.0.push(nonce);
        Ok(true)
    }
}

fn executor() -> ExternalProver {
    let r0vm = std::env::var_os("RISC0_SERVER_PATH").expect("RISC0_SERVER_PATH must name r0vm");
    ExternalProver::new("paper-sweep", PathBuf::from(r0vm))
}

fn input(witness: &Witness) -> Vec<u8> {
    risc0_zkvm::serde::to_vec(witness)
        .unwrap()
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
}

fn execute(
    witness: &Witness,
    artifact: &[u8],
    stdout: Option<&mut Vec<u8>>,
) -> Result<Value, String> {
    let bytes = input(witness);
    let mut builder = ExecutorEnv::builder();
    builder
        .session_limit(Some(SESSION_LIMIT))
        .segment_limit_po2(SEGMENT_LIMIT_PO2)
        .write_slice(&bytes);
    if let Some(out) = stdout {
        builder.stdout(out);
    }
    let env = builder.build().map_err(|e| e.to_string())?;
    let start = Instant::now();
    let session = executor()
        .execute(env, artifact)
        .map_err(|e| format!("{e:#}"))?;
    let elapsed = start.elapsed().as_nanos();
    let journal: auth::Journal = session
        .journal
        .decode()
        .map_err(|error| error.to_string())?;
    if journal.version != witness.request.version {
        return Err("authenticated RDF execution journal version differs from the request".into());
    }
    // Actual guest output must equal the complete native sparq-engine journal.
    // Keep the oracle outside the executor timer.
    if auth::evaluate(witness).as_ref() != Ok(&journal) {
        return Err("guest journal differs from native evaluation".into());
    }
    Ok(json!({
        "relation_version": RELATION_VERSION,
        "wire_version": journal.version,
        "user_cycles": session.cycles(),
        "padded_cycles": session.segments.iter().map(|s| 1u64 << s.po2).sum::<u64>(),
        "segments": session.segments.len(),
        "journal_bytes": session.journal.bytes.len(),
        "witness_bytes": bytes.len(),
        "witness_sha256": format!("{:x}", Sha256::digest(&bytes)),
        "artifact_sha256": format!("{:x}", Sha256::digest(artifact)),
        "journal_sha256": format!("{:x}", Sha256::digest(&session.journal.bytes)),
        "execute_ns": elapsed,
    }))
}

#[cfg(feature = "phase-cycles")]
fn phases(witness: &Witness) -> Result<(Value, Value), String> {
    let mut out = Vec::new();
    let execution = execute(
        witness,
        sparq_proved_evaluator_methods::SPARQ_AUTHRDF_PHASES_GUEST_ELF,
        Some(&mut out),
    )?;
    let words: Vec<u32> = out
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let marks: Vec<(Option<auth::Phase>, u64)> =
        risc0_zkvm::serde::from_slice(&words).map_err(|e| e.to_string())?;
    let mut totals = serde_json::Map::new();
    let mut previous = marks.first().map(|m| m.1).unwrap_or(0);
    totals.insert("input".into(), json!(previous));
    for (phase, at) in marks.iter().skip(1) {
        let name = format!("{:?}", phase.expect("phase"));
        let entry = totals.entry(name).or_insert(json!(0));
        *entry = json!(entry.as_u64().unwrap() + (at - previous));
        previous = *at;
    }
    Ok((Value::Object(totals), execution))
}

#[cfg(not(feature = "phase-cycles"))]
fn phases(_: &Witness) -> Result<(Value, Value), String> {
    unreachable!("checked in args()")
}

/// Apply both the public entry point and native admission. Preserve the specific
/// host reason even if the evaluator checks the credential or query first.
fn admission(
    record: &mut Value,
    witness: &Witness,
    native: Result<auth::Journal, Rejected>,
    run_guest: bool,
) -> Option<auth::Journal> {
    let profile = check_query_profile(&witness.request)
        .err()
        .map(|error| error.0);
    record["query_profile"] = json!(profile.unwrap_or("accepted"));
    let reason = match native {
        Ok(journal) if profile.is_none() => {
            record["admitted"] = json!(true);
            return Some(journal);
        }
        Ok(_) => profile.expect("profile refusal"),
        Err(error) => {
            record["native_rejection"] = json!(error.0);
            profile.unwrap_or(error.0)
        }
    };
    record["admitted"] = json!(false);
    record["status"] = json!("refused");
    record["rejection"] = json!(reason);
    if run_guest {
        let outcome = execute(witness, guest_artifact(), None);
        record["guest_aborted"] = json!(outcome.as_ref().is_err_and(|e| e.contains(GUEST_ABORT)));
        match outcome {
            Ok(execution) => record["execution"] = execution,
            Err(error) if !error.contains(GUEST_ABORT) => record["guest_error"] = json!(error),
            Err(_) => {}
        }
    }
    None
}

fn run(
    args: &Args,
    set: &str,
    id: &str,
    query: &str,
    config: &Config,
    guest: &AcceptedGuest,
    issue: impl Fn(&str, &str, Cryptosuite, [u8; 32]) -> (SignedCredential, issuance::Timings, Vec<u8>),
) -> Value {
    let (issuer, vm) = if set == "main" {
        (PAYMENT_ISSUER, PAYMENT_VM)
    } else {
        (ISSUER, VM)
    };
    let config_text = proof_config(vm, config.suite);
    let mut credentials = Vec::new();
    let mut signed_messages = Vec::new();
    let mut issue_ns = Vec::new();
    let mut signature_ns = Vec::new();
    let mut tree_ns = Vec::new();
    for i in 0..config.n {
        let document = if set == "main" {
            payment_document(i)
        } else {
            sweep_document(i, config.size, args.blank_free)
        };
        let (credential, ns, message) =
            issue(&document, &config_text, config.suite, [0x40 + i as u8; 32]);
        // The reference implementation runs after the isolated/inclusive
        // timers have stopped. Drift is an assertion failure, never admission data.
        if config.suite == Cryptosuite::EddsaSha256Merkle2026 {
            let normative = sparq_proved_evaluator_model::merkle_suite::issue(
                &document,
                &config_text,
                &key(),
                [0x40 + i as u8; 32],
            )
            .expect("normative S4 issuance");
            assert_eq!(
                serde_json::to_vec(&credential).unwrap(),
                serde_json::to_vec(&normative).unwrap(),
                "S4 issuer implementation drift"
            );
        }
        credentials.push(credential);
        if config.mode == SignatureMode::Revealed {
            signed_messages.push(auth::SignedMessage {
                verification_method: vm.into(),
                message,
            });
        }
        issue_ns.push(ns.inclusive_ns);
        signature_ns.push(ns.signature_ns);
        tree_ns.push(ns.tree_ns);
    }
    let counts: Vec<usize> = credentials
        .iter()
        .map(|c| {
            c.document
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count()
        })
        .collect();
    assert!(
        counts.windows(2).all(|pair| pair[0] == pair[1]),
        "credentials differ in size"
    );
    let statements = counts[0];
    let credential_bytes: Vec<usize> = credentials
        .iter()
        .map(|c| c.document.len() + c.proof_config.len())
        .collect();
    let credential_encoded_bytes: Vec<_> = credentials.iter().map(credential_encoded_len).collect();
    let credential_bincode_bytes: Vec<_> = credentials
        .iter()
        .map(|c| encoding::bincode_bytes(c).len())
        .collect();
    let mut presented = Vec::new();
    if config.mode == SignatureMode::Revealed {
        for credential in &mut credentials {
            presented.push(credential.signature.drain(..64).collect::<Vec<u8>>());
        }
    }
    let public = VerifyingKey::from(&key()).to_bytes();
    let policy = Policy::new(vec![AuthorizedKey {
        issuer: issuer.into(),
        verification_method: vm.into(),
        public_key: public.to_vec(),
    }])
    .with_cryptosuite(config.suite)
    .with_signature_mode(config.mode);
    let nonce: [u8; 32] = Sha256::digest(format!(
        "{id}:{}:{:?}:{}:{}",
        config.suite.name(),
        config.mode,
        config.n,
        config.size
    ))
    .into();
    let request = Request {
        version: auth::VERSION,
        query: query.into(),
        authority: DatasetAuthority::HolderDeclared,
        policy,
        nonce,
    };
    let witness = Witness {
        request: request.clone(),
        dataset: PrivateCredentials {
            credentials,
            salt: [0x5a; 32],
        },
    };
    let mut record = json!({
        "schema": "sparq.zk-paper-sweep.v3",
        "set": set,
        "id": id,
        "query": query,
        "suite": config.suite.name(),
        "mode": config.mode.as_str(),
        "n": config.n,
        "statements_per_credential": statements,
        "credential_blank_nodes": set != "main" && !args.blank_free,
        "issuer_sign_ns": issue_ns,
        "issuer_signature_primitive_ns": signature_ns,
        "issuer_merkle_tree_ns": tree_ns,
        "credential_encoded_bytes": credential_encoded_bytes,
        "credential_bincode_bytes": credential_bincode_bytes,
        "credential_compact_encoding": encoding::BINCODE_ENCODING,
        "presentation_compact_encoding": encoding::BINCODE_ENCODING,
        "credential_encoding": "serde-json-signed-credential-v1",
        "presentation_encoding": "serde-json-answer-presentation-v1",
        "verifier_split_status": "not_measured_no_receipt",
        "credential_bytes": credential_bytes,
        "signature_bytes": 64,
        "method": METHOD,
        "relation_version": RELATION_VERSION,
        "wire_version": request.version,
        "proving_configuration": proving_configuration(),
    });
    if args.execute {
        let bytes = input(&witness);
        record["witness_sha256"] = json!(format!("{:x}", Sha256::digest(bytes)));
        record["artifact_sha256"] = json!(format!("{:x}", Sha256::digest(guest_artifact())));
    }
    let native_input = black_box(&witness);
    let start = Instant::now();
    let native = black_box(auth::evaluate(native_input));
    record["native_evaluate_ns"] = json!(start.elapsed().as_nanos());
    let (runs, oracle) = native_baseline(&witness, &signed_messages, &presented);
    record["native_evaluate_runs"] = runs;
    assert_eq!(
        native, oracle,
        "native evaluation disagrees with the disclosed baseline"
    );
    let Some(journal) = admission(&mut record, &witness, native, args.execute) else {
        return record;
    };
    let result = evidence::comparable_result(&journal.result);
    let expected = evidence::expected_answer(set, id, &witness);
    record["result"] = result;
    record["expected_answer"] = expected.unwrap_or(Value::Null);
    record["answer_matches"] = json!(record["result"] == record["expected_answer"]);
    if record["answer_matches"] != true {
        record["status"] = json!("failed");
        record["error"] = json!("native result differs from expected answer");
        return record;
    }
    if args.phases {
        let native_bytes: Vec<u8> = risc0_zkvm::serde::to_vec(&journal)
            .unwrap()
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        record["native_journal_sha256"] = json!(format!("{:x}", Sha256::digest(native_bytes)));
    }
    record["result_bytes"] = json!(serde_json::to_vec(&journal.result).unwrap().len());
    if config.mode == SignatureMode::Revealed {
        // The holder presents signatures in the journal's credential order.
        presented = order_signatures(&journal, &signed_messages, &presented)
            .expect("one presented signature per signed message");
        let inputs = black_box((&journal, &request, presented.as_slice()));
        let start = Instant::now();
        black_box(auth::check_revealed_signatures(
            inputs.0, inputs.1, inputs.2,
        ))
        .expect("revealed signatures verify");
        record["verifier_signature_check_ns"] = json!(start.elapsed().as_nanos());
        // The same check through the dalek API, as a verifier library would run it.
        let key = VerifyingKey::from_bytes(&public).unwrap();
        for (entry, signature) in journal.signed_messages.iter().zip(&presented) {
            let signature = ed25519_dalek::Signature::from_slice(signature).unwrap();
            key.verify(&entry.message, &signature).unwrap();
        }
    }
    if args.execute {
        record["execution"] =
            execute(&witness, guest_artifact(), None).unwrap_or_else(|e| json!({"error": e}));
        if record["execution"].get("error").is_some() {
            record["status"] = json!("failed");
            record["answer_matches"] = json!(false);
            return record;
        }
    }
    if args.phases {
        match phases(&witness) {
            Ok((counts, execution)) => {
                record["phase_cycles"] = counts;
                record["phase_execution"] = execution;
            }
            Err(error) => {
                record["phase_cycles"] = json!({"error": error});
                record["status"] = json!("failed");
                return record;
            }
        }
    }
    if args.prove > 0 {
        let r0vm = PathBuf::from(std::env::var_os("RISC0_SERVER_PATH").expect("RISC0_SERVER_PATH"));
        let mut runs = Vec::new();
        for attempt in 0..args.prove {
            let mut witness = witness.clone();
            witness.request.nonce[0] ^= attempt as u8 + 1;
            let inputs = black_box((&witness, Path::new(&r0vm), guest));
            let start = Instant::now();
            let presentation =
                black_box(prove_with_artifact(inputs.0, inputs.1, inputs.2)).expect("prove");
            let prove_ns = start.elapsed().as_nanos();
            let receipt_bytes = receipt_json_len(&presentation);
            let answer = AnswerPresentation {
                presentation,
                signatures: (config.mode == SignatureMode::Revealed).then(|| presented.clone()),
            };
            let encoded = serde_json::to_vec(&answer).expect("answer encoding");
            // The verifier receives the same complete encoding whose size is
            // measured. Decoding is outside both aggregate and split timers.
            let answer: AnswerPresentation =
                serde_json::from_slice(&encoded).expect("answer decoding");
            let presentation_bincode_bytes = encoding::bincode_bytes(&answer).len();
            let mut nonces = CountingNonces::default();
            let inputs = black_box((&answer, &witness.request, &mut nonces, guest));
            let start = Instant::now();
            let (verified, times) = black_box(verify_answer_with_artifact_timed(
                inputs.0, inputs.1, inputs.2, inputs.3,
            ))
            .expect("verify");
            let verify_ns = start.elapsed().as_nanos();
            assert_eq!(verified, auth::evaluate(&witness).expect("native oracle"));
            let stage_total = times.receipt + times.signatures.unwrap_or_default() + times.request;
            runs.push(json!({
                "prove_ns": prove_ns,
                "verify_ns": verify_ns,
                "verifier_receipt_ns": times.receipt.as_nanos(),
                "verifier_signature_ns": times.signatures.map(|time| time.as_nanos()),
                "verifier_request_ns": times.request.as_nanos(),
                "verifier_stages_ns": stage_total.as_nanos(),
                "presentation_encoded_bytes": encoded.len(),
                "presentation_bincode_bytes": presentation_bincode_bytes,
                "presentation_bytes": receipt_bytes + presented.iter().map(Vec::len).sum::<usize>(),
                "receipt_kind": "succinct",
            }));
        }
        record["proofs"] = json!(runs);
        record["verifier_split_status"] = json!("measured");
    }
    record["status"] = json!(if args.prove > 0 {
        "verified"
    } else if args.execute {
        "executed"
    } else if args.phases {
        "phases"
    } else {
        "native"
    });
    record
}

/// The fixed proving configuration of this harness, recorded in every record.
fn proving_configuration() -> Value {
    json!({
        "prover": "RISC Zero zkVM 3.2.0, r0vm external prover (CPU), dev mode off",
        "segment_limit_po2": SEGMENT_LIMIT_PO2,
        "session_limit_cycles": SESSION_LIMIT,
        "receipt_kind": "succinct (segment receipts lifted and joined by recursion)",
        "dataset_commitment": "SHA-256(V5 source commitment domain tag || policy digest || 32-byte salt || u32 credential count || per sorted credential: signed canonical document and proof-configuration hashes) (authenticated_rdf::dataset_commitment)",
        "salt": "fixed 32-byte value 0x5a.. in this harness; a holder samples it per presentation",
        "authority": "HolderDeclared",
    })
}

/// Disclosed baseline: a verifier holding the same signed credentials in the
/// clear authenticates them and evaluates the query natively. Each repetition
/// splits evaluation at the relation's phase boundaries and times detached
/// signature verification separately when applicable.
fn native_baseline(
    witness: &Witness,
    signed_messages: &[auth::SignedMessage],
    signatures: &[Vec<u8>],
) -> (Value, Result<auth::Journal, Rejected>) {
    let (runs, last) = native_baseline_repeated(witness, 5, signed_messages, signatures);
    (json!(runs), last)
}

fn native_baseline_repeated(
    witness: &Witness,
    reps: usize,
    signed_messages: &[auth::SignedMessage],
    signatures: &[Vec<u8>],
) -> (Vec<Value>, Result<auth::Journal, Rejected>) {
    let mut runs = Vec::new();
    let mut last = None;
    for _ in 0..reps {
        let mut marks: Vec<(String, u128)> = Vec::new();
        let start = Instant::now();
        let result = black_box(auth::evaluate_observed(black_box(witness), &mut |phase| {
            marks.push((format!("{phase:?}"), start.elapsed().as_nanos()));
        }));
        let total = start.elapsed().as_nanos();
        let mut detached_signature_ns = None;
        let result = result.and_then(|journal| {
            let request = &witness.request;
            if request.policy.signature_mode == SignatureMode::Revealed {
                let ordered = order_signatures(&journal, signed_messages, signatures)?;
                let inputs = black_box((&journal, request, ordered.as_slice()));
                let start = Instant::now();
                let verified = black_box(auth::check_revealed_signatures(
                    inputs.0, inputs.1, inputs.2,
                ));
                detached_signature_ns = Some(start.elapsed().as_nanos());
                verified?;
            }
            Ok(journal)
        });
        let mut split = serde_json::Map::new();
        let mut previous = 0;
        for (name, at) in marks {
            let entry = split.entry(name).or_insert(json!(0));
            *entry = json!(entry.as_u64().unwrap() as u128 + (at - previous));
            previous = at;
        }
        runs.push(json!({
            "total_ns": total,
            "phase_ns": split,
            "detached_signature_ns": detached_signature_ns,
        }));
        if let Some(previous) = &last {
            assert_eq!(
                previous, &result,
                "inconsistent native baseline repetitions"
            );
        }
        last = Some(result);
    }
    (runs, last.expect("at least one baseline run"))
}

/// Match each journal signing input to the corresponding issued credential.
fn order_signatures(
    journal: &auth::Journal,
    signed_messages: &[auth::SignedMessage],
    signatures: &[Vec<u8>],
) -> Result<Vec<Vec<u8>>, Rejected> {
    if journal.signed_messages.len() != signatures.len() {
        return Err(Rejected("revealed signature count mismatch"));
    }
    journal
        .signed_messages
        .iter()
        .map(|message| {
            signed_messages
                .iter()
                .zip(signatures)
                .find(|(issued, _)| *issued == message)
                .map(|(_, signature)| signature.clone())
                .ok_or(Rejected("unmatched revealed signature"))
        })
        .collect()
}

fn receipt_json_len(presentation: &sparq_proved_evaluator::Presentation) -> usize {
    serde_json::to_vec(&presentation.receipt)
        .map(|b| b.len())
        .unwrap_or(0)
}

fn guest_artifact() -> &'static [u8] {
    embedded_authrdf_artifact()
}

fn main() {
    let args = args();
    if matches!(
        args.set.as_str(),
        "matched" | "roles" | "coverage" | "identity"
    ) {
        if let Err(error) = evidence::run(&args) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    let guest = AcceptedGuest::from_artifact(
        embedded_authrdf_artifact().to_vec(),
        &embedded_authrdf_pin(),
    )
    .expect("embedded V6 guest matches its pin");
    if args.set == "scoped" {
        scoped::run_all(&args);
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/paper");
    let cases: Vec<(String, String)> = if args.set == "main" {
        let mut names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".rq"))
            .collect();
        names.sort();
        names
            .into_iter()
            .map(|n| {
                (
                    n.trim_end_matches(".rq").to_owned(),
                    std::fs::read_to_string(root.join(&n)).unwrap(),
                )
            })
            .collect()
    } else {
        let filename = if args.set == "determinism" {
            "determinism.json"
        } else {
            "sweep.json"
        };
        let sweep: Value =
            serde_json::from_str(&std::fs::read_to_string(root.join(filename)).unwrap()).unwrap();
        sweep["cases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["id"].as_str().unwrap().to_owned(),
                    c["query"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let suites = [
        ("eddsa", Cryptosuite::EddsaRdfc2022),
        ("merkle", Cryptosuite::EddsaSha256Merkle2026),
    ];
    let modes = [
        ("hidden", SignatureMode::Hidden),
        ("revealed", SignatureMode::Revealed),
    ];
    let (counts, sizes): (Vec<usize>, Vec<usize>) = if args.set == "main" {
        (vec![1, 4], vec![16])
    } else {
        (vec![1, 4], vec![32, 64])
    };
    let mut selected = false;
    let mut failed = false;
    for (id, query) in &cases {
        if args.only.as_ref().is_some_and(|only| only != id) {
            continue;
        }
        for (suite_key, suite) in suites {
            if args.suite.as_ref().is_some_and(|s| s != suite_key) {
                continue;
            }
            for (mode_key, mode) in modes {
                if args.mode.as_ref().is_some_and(|m| m != mode_key) {
                    continue;
                }
                for &n in &counts {
                    if args.n.is_some_and(|only| only != n) {
                        continue;
                    }
                    for &size in &sizes {
                        if args.size.is_some_and(|only| only != size) {
                            continue;
                        }
                        selected = true;
                        let record = run(
                            &args,
                            &args.set,
                            id,
                            query,
                            &Config {
                                suite,
                                mode,
                                n,
                                size,
                            },
                            &guest,
                            issue_with_message,
                        );
                        failed |=
                            record["status"] == "failed" || record.get("guest_error").is_some();
                        println!("{record}");
                    }
                }
            }
        }
    }
    assert!(selected, "no matching paper_sweep configuration");
    if failed {
        std::process::exit(1);
    }
}

#[cfg(test)]
#[path = "paper_sweep/tests.rs"]
mod tests;
