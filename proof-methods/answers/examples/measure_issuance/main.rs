//! Run the age ASK for each pair. No receipt row substitutes native replay.
//! TEE rows use the routing driver's local attestation fixture.
mod fixtures;
#[path = "../../../tee/examples/support/local.rs"]
mod local;

use fixtures::{
    Issued, SHARED, age, full,
    routing::{self, Authority, Method},
};
use rand_core::{OsRng, RngCore};
use serde_json::{Value, json};
use sparq_proved_evaluator_model::v3::CanonicalResult;
use sparq_vcq_disclosed as disclosed;
use sparq_vcq_tee::{confidential_space as cs, protocol};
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

fn answer(issued: &Issued, method: &dyn ProofMethod) -> Row {
    let req = issued.request(method);
    let start = Instant::now();
    let proof = prove(method, &req, &issued.wallet, &routing::options())?.encode();
    let holder = ms(start);
    let store = routing::Store::default();
    let start = Instant::now();
    let checked = verify(method, &req, &proof, &routing::verifier(&store))?;
    let verifier = ms(start);
    assert_eq!(checked.result, Answer::Ask(true));
    Ok(json!({"holder":holder, "verifier":verifier, "result_kind":checked.result_kind}))
}

fn native(issued: &Issued, suite: VmSuite, tee: bool) -> Row {
    let request = issued.v5(suite);
    let mut salt = [0; 32];
    OsRng.fill_bytes(&mut salt);
    let (holder, verifier, result) = if tee {
        let (policy, mut attester) = local::setup();
        let start = Instant::now();
        let credentials = issued.wallet.private_credentials(suite)?;
        let statement = protocol::evaluate(&request, credentials, salt)?;
        let proof = protocol::attest(cs::PLATFORM, &request, &statement, &mut attester)?;
        let holder = ms(start);
        let start = Instant::now();
        let (checked, _) =
            cs::verify_attested(&request, &statement, &proof, &policy, local::now_ms())?;
        (holder, ms(start), checked.result)
    } else {
        let start = Instant::now();
        let credentials = issued.wallet.disclosed_credentials(suite, &request.nonce)?;
        let (statement, proof) = disclosed::present(&request, credentials, salt)?;
        let holder = ms(start);
        let start = Instant::now();
        let checked = disclosed::verify(&request, &statement, &proof)?;
        (holder, ms(start), checked.result)
    };
    assert_eq!(result, CanonicalResult::Ask(true));
    Ok(
        json!({"holder":holder, "verifier":verifier, "result_kind":full(suite).declaration().result_kind}),
    )
}

fn circuit(issued: &Issued, ecdsa: bool) -> Row {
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
    let mut row = answer(issued, &method)?;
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

fn run(issued: &Issued, method: &str) -> Row {
    let suite = issued.keys[0].key.suite();
    let shared = SHARED.into_iter().find(|s| s.name() == suite);
    let design = |reason| Ok(refusal("by_design", reason));
    match (method, shared) {
        ("full", Some(s)) => answer(issued, full(s)),
        ("disclosed", Some(s)) => native(issued, s, false),
        ("tee-native", Some(s)) => native(issued, s, true),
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
            answer(issued, &ZkVm::new(pin.image_id, helper).with_suite(s))
        }
        ("selective", Some(VmSuite::EcdsaSd2023)) => answer(issued, &SelectiveDisclosure),
        ("selective", Some(VmSuite::Bbs2023)) => answer(issued, &SelectiveDisclosureBbs),
        ("selective", _) => design("requires an SD suite with derived proofs"),
        ("zkrdf", _) if suite == ZkRdf.declaration().suite => answer(issued, &ZkRdf),
        ("zkrdf", _) => design("requires zkRDF BBS term slots"),
        ("circuit", _) if matches!(issued.keys[0].key, Key::Schnorr(_) | Key::P256Rdfc(_)) => {
            if std::env::var("SKIP_CIRCUIT").as_deref() == Ok("1") {
                return Ok(refusal("backend_unavailable", "SKIP_CIRCUIT=1"));
            }
            circuit(issued, shared.is_some())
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
    let mut failed = false;
    let cases = SHARED
        .into_iter()
        .map(|s| Issued::shared(&authority, s))
        .chain([Method::Circuit, Method::ZkRdf].map(|m| Issued::routing(&authority, m)));
    for issued in cases {
        let suite = issued.keys[0].key.suite();
        for method in METHODS {
            let mut row = match run(&issued, method) {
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
