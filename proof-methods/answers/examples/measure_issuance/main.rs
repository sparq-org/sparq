//! Run the age ASK for each pair. No receipt row substitutes native replay.
//! TEE rows use the routing driver's local attestation fixture.
mod fixtures;

use fixtures::{
    Issued, SHARED, age, full,
    routing::{self, Authority, Method},
};
use serde_json::{Value, json};
use sparq_zk_answers::*;
use sparq_zk_query::{
    capacity::{Bounds, BucketPolicy, EcdsaBounds, OpeningProfile},
    method::Compiler,
    request::SignatureMode,
};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

type Row = Result<Value, Rejection>;

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn answer(issued: &Issued, method: &dyn ProofMethod, state: &Verifier<'_>) -> Row {
    let req = issued.request(method);
    let start = Instant::now();
    let proof = prove(method, &req, &issued.wallet, &routing::options())?.encode();
    let holder = ms(start);
    let start = Instant::now();
    let checked = verify(method, &req, &proof, state)?;
    let verifier = ms(start);
    assert_eq!(checked.result, Answer::Ask(true));
    Ok(json!({
        "holder": holder,
        "verifier": verifier,
        "method": checked.method,
        "result_kind": checked.result_kind,
    }))
}

fn circuit(issued: &Issued, ecdsa: bool, state: &Verifier<'_>) -> Row {
    let start = Instant::now();
    let work = tempfile::tempdir().expect("circuit workspace");
    let crs = std::env::var_os("SPARQ_CRS")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("sparq_noir_query_crs"));
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 8,
        rows_per_table: 2,
    };
    let mut plan =
        sparq_zk_query::lower::lower(age(), bounds).map_err(|_| Rejection::UnsupportedQuery)?;
    let bytes = EcdsaBounds {
        document_bytes: 1024,
        config_bytes: 512,
    };
    if ecdsa {
        plan = plan.with_opening_profile(OpeningProfile::EcdsaRdfc2019(bytes));
    }
    let mut allowed = BucketPolicy::default();
    allowed.allow_plan(&plan);
    let compiler = Compiler::new(
        work.path(),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../zk"),
    )
    .map_err(|_| Rejection::BackendUnavailable)?
    .with_crs_path(crs)
    .with_bucket_policy(allowed);
    let method = if ecdsa {
        Circuit::prepare_ecdsa(&compiler, age(), bounds, SignatureMode::Hidden, bytes)?
    } else {
        Circuit::prepare(&compiler, age(), bounds, SignatureMode::Hidden)?
    };
    let prepare = ms(start);
    let mut row = answer(issued, &method, state)?;
    row["prepare"] = prepare.into();
    Ok(row)
}

fn refusal(kind: &str, reason: &str) -> Value {
    json!({"admitted":false, "refusal":kind, "reason":reason})
}

const METHODS: [&str; 7] = [
    "full",
    "disclosed",
    "tee-native",
    "zkvm",
    "selective",
    "zkrdf",
    "circuit",
];

fn run(issued: &Issued, method: &str, state: &Verifier<'_>) -> Row {
    let suite = issued.keys[0].key.suite();
    let shared = SHARED.into_iter().find(|s| s.name() == suite);
    let design = |reason| Ok(refusal("by_design", reason));
    let check = |adapter: &dyn ProofMethod| answer(issued, adapter, state);
    match (method, shared) {
        ("full", Some(s)) => check(full(s)),
        ("disclosed", Some(s)) => check(&DisclosedReevaluation.with_suite(s)),
        ("tee-native", Some(s)) => check(&fixtures::tee(s)?),
        ("zkvm", Some(s)) => {
            let Some(helper) = std::env::var_os("SPARQ_RECEIPT_HELPER") else {
                return Ok(refusal(
                    "backend_unavailable",
                    "set SPARQ_RECEIPT_HELPER for real receipts",
                ));
            };
            let pin = std::env::var_os("SPARQ_GUEST_PIN").map_or_else(
                || {
                    include_str!(
                        "../../../../zk/sparql-evaluator/fixtures/answers-authrdf-pin.json"
                    )
                    .to_owned()
                },
                |file| std::fs::read_to_string(file).expect("approved guest pin"),
            );
            #[derive(serde::Deserialize)]
            struct Pin {
                image_id: [u32; 8],
            }
            let pin: Pin = serde_json::from_str(&pin).expect("guest pin");
            check(&ZkVm::new(pin.image_id, helper).with_suite(s))
        }
        ("selective", Some(VmSuite::EcdsaSd2023)) => check(&SelectiveDisclosure),
        ("selective", Some(VmSuite::Bbs2023)) => check(&SelectiveDisclosureBbs),
        ("selective", _) => design("requires an SD suite with derived proofs"),
        ("zkrdf", _) if suite == ZkRdf.declaration().suite => check(&ZkRdf),
        ("zkrdf", _) => design("requires zkRDF BBS term slots"),
        ("circuit", _) if matches!(issued.keys[0].key, Key::Schnorr(_) | Key::P256Rdfc(_)) => {
            if std::env::var("SKIP_CIRCUIT").as_deref() == Ok("1") {
                return Ok(refusal("backend_unavailable", "SKIP_CIRCUIT=1"));
            }
            circuit(issued, shared.is_some(), state)
        }
        ("circuit", _) => Ok(refusal(
            "not_implemented",
            "no circuit opening for this suite",
        )),
        (_, None) => Ok(refusal("not_implemented", "no V5 verifier for this suite")),
        _ => unreachable!(),
    }
}

fn main() {
    let authority = Authority::generate();
    let store = routing::Store::default();
    let state = routing::verifier(&store);
    let mut failed = false;
    let cases = SHARED
        .into_iter()
        .map(|s| Issued::shared(&authority, s))
        .chain([Method::Circuit, Method::ZkRdf].map(|m| Issued::routing(&authority, m)));
    for issued in cases {
        let suite = issued.keys[0].key.suite();
        for method in METHODS {
            let mut row = match run(&issued, method, &state) {
                Ok(mut row) => {
                    if row.get("admitted").is_none() {
                        row["admitted"] = true.into();
                        row["unit"] = "milliseconds".into();
                        row["result"] = true.into();
                    }
                    row
                }
                Err(e) => {
                    failed = true;
                    refusal("execution_failed", &format!("{e:?}"))
                }
            };
            row["set"] = "issuance".into();
            row["query"] = "age".into();
            row["query_text"] = age().into();
            row["suite"] = suite.into();
            if suite == VmSuite::VcJwtEs256.name() {
                row["media_type"] = "application/vc+jwt".into();
            }
            row["method_name"] = method.into();
            if method == "tee-native" {
                row["attestation"] = "local test signer".into();
            }
            println!("SPARQ-BENCH-RESULT {row}");
        }
    }
    if failed {
        std::process::exit(1);
    }
}
