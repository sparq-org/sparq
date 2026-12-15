//! `bench`: the `azure-vbs` measurement.
//!
//! Options: `--enclave <dll>`, `--instance <MAA URL>`, `--policy-hash <x-ms-policy-hash>`,
//! `--out <dir>`, `--reps <n>` (default 21), `--lifecycle-reps <n>` (default 21),
//! `--allow-unvalidated-aik`, `--allow-no-secure-boot`, `--debug` (load the
//! enclave debuggable; the verifier then has to allow it).
//!
//! What runs where depends on the enclave image. With the rung-2 image
//! (`sparq_vcq_tee_vbs_enclave.dll`) credential verification and query
//! evaluation run in this host process; the enclave recomputes the statement
//! digest from the statement JSON, checks that the request's `rp_data` binds
//! it and the nonce, and produces the VBS report over the request. With the
//! rung-1 image (`sparq_vcq_tee_vbs_enclave_std.dll`) the enclave evaluates
//! the request over the credentials itself, keeps the binding, and checks it
//! before reporting; the host evaluates too, only as a cross-check and a
//! reference timing. MAA verifies the TPM and VBS evidence and signs the
//! token. The verifier step runs in this process, against keys fetched once.
//!
//! Writes `bench-raw.jsonl` (one line per repetition), `bench.jsonl` (one
//! summary line per query and credential count), `lifecycle.jsonl` and
//! `setup.json` to `--out`, and prints the setup record.

use std::fs::File;
use std::io::Write;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_proved_evaluator_model::authenticated_rdf::{
    self as auth, Phase, PrivateCredentials, Witness,
};
use sparq_vcq_disclosed::fixtures::{self, QUERIES};
use sparq_vcq_tee::azure_vbs::{self, Jwks, TrustPolicy};
use sparq_vcq_tee::protocol::EnclaveRequest;
use sparq_vcq_tee::{METHOD_VERSION, Statement, TeeProof, protocol, statement_digest};

use crate::enclave::{self, Enclave};
use crate::maa::Attester;
use crate::run::{arg, flag, hex, jwt_parts, ms};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_millis() as u64
}

fn stats(v: &[f64]) -> serde_json::Value {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    serde_json::json!({"median": at(0.5), "q1": at(0.25), "q3": at(0.75), "min": v[0], "max": v[v.len() - 1], "n": v.len()})
}

fn b64url(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// An enclave identifier as MAA states it: the 16-byte field, base64url.
fn id16(text: &str) -> String {
    let mut field = [0u8; 16];
    field[..text.len()].copy_from_slice(text.as_bytes());
    b64url(&field)
}

fn write_line(file: &mut File, value: &serde_json::Value) -> Result<(), String> {
    writeln!(file, "{value}").map_err(|e| e.to_string())
}

/// Enclave lifecycle micro-benchmarks: create+load+initialise, one call,
/// a report, delete.
fn lifecycle(
    image: &str,
    debug: bool,
    reps: usize,
    out: &mut File,
) -> Result<serde_json::Value, String> {
    let (mut load, mut ping, mut report, mut delete) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..reps {
        let start = Instant::now();
        let enclave = Enclave::load(image, [0u8; 32], debug)?;
        load.push(ms(start));
        let start = Instant::now();
        enclave.ping()?;
        ping.push(ms(start));
        let start = Instant::now();
        enclave.report([0x5a; 64])?;
        report.push(ms(start));
        let start = Instant::now();
        enclave.close()?;
        delete.push(ms(start));
    }
    // Warm calls on one enclave.
    let enclave = Enclave::load(image, [0u8; 32], debug)?;
    let mut warm_ping = Vec::new();
    for _ in 0..1000 {
        let start = Instant::now();
        enclave.ping()?;
        warm_ping.push(ms(start));
    }
    let mut warm_report = Vec::new();
    for _ in 0..reps {
        let start = Instant::now();
        enclave.report([0x5a; 64])?;
        warm_report.push(ms(start));
    }
    let summary = serde_json::json!({
        "kind": "lifecycle", "unit": "milliseconds", "reps": reps,
        "enclave_load": stats(&load), "first_call": stats(&ping), "first_report": stats(&report),
        "enclave_terminate_delete": stats(&delete), "warm_call": stats(&warm_ping), "warm_report": stats(&warm_report),
    });
    write_line(out, &summary)?;
    Ok(summary)
}

pub fn run() -> Result<serde_json::Value, String> {
    let image = arg("--enclave").unwrap_or_else(|| "sparq_vcq_tee_vbs_enclave.dll".into());
    let instance = arg("--instance").ok_or("--instance is required")?;
    let policy_hash = arg("--policy-hash").ok_or("--policy-hash is required")?;
    let out_dir = arg("--out").unwrap_or_else(|| "C:\\work\\out".into());
    let reps: usize = arg("--reps")
        .unwrap_or_else(|| "21".into())
        .parse()
        .map_err(|_| "--reps")?;
    let lifecycle_reps: usize = arg("--lifecycle-reps")
        .unwrap_or_else(|| "21".into())
        .parse()
        .map_err(|_| "--lifecycle-reps")?;
    let debug = flag("--debug");
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let create =
        |name: &str| File::create(format!("{out_dir}\\{name}")).map_err(|e| format!("{name}: {e}"));
    let mut raw = create("bench-raw.jsonl")?;
    let mut summary = create("bench.jsonl")?;
    let mut life = create("lifecycle.jsonl")?;

    let mut setup = serde_json::Map::new();
    setup.insert(
        "vbs_enclave_supported".into(),
        enclave::vbs_supported().into(),
    );
    setup.insert("enclave_image".into(), image.clone().into());
    setup.insert("enclave_debug_requested".into(), debug.into());
    setup.insert("instance".into(), instance.clone().into());

    let lifecycle_summary = if lifecycle_reps > 0 {
        lifecycle(&image, debug, lifecycle_reps, &mut life)?
    } else {
        serde_json::Value::Null
    };
    if flag("--lifecycle-only") {
        return Ok(lifecycle_summary);
    }
    setup.insert("lifecycle".into(), lifecycle_summary);

    // The holder's long-lived process: one enclave, one attester.
    let start = Instant::now();
    let enclave = Enclave::load(&image, [0u8; 32], debug)?;
    setup.insert("enclave_load_ms".into(), ms(start).into());
    let fields = enclave::parse_report(&enclave.report([0u8; 64])?)?;
    setup.insert(
        "enclave_identity".into(),
        serde_json::json!({
            "author_id": hex(&fields.author_id), "unique_id": hex(&fields.unique_id),
            "family_id": hex(&fields.family_id), "image_id": hex(&fields.image_id),
            "enclave_svn": fields.enclave_svn, "platform_svn": fields.platform_svn,
            "secure_kernel_svn": fields.secure_kernel_svn, "flags": fields.flags,
            "signing_level": fields.signing_level, "signature_scheme": fields.signature_scheme,
        }),
    );
    let rung1 = enclave.evaluates();
    setup.insert("rung".into(), (if rung1 { 1 } else { 2 }).into());
    setup.insert(
        "inside_enclave".into(),
        if rung1 {
            "request and credential parsing, admission, credential verification, SPARQL evaluation, statement digest, rp_data binding check, VBS report"
        } else {
            "statement digest, rp_data binding check, VBS report (evaluation in the host process)"
        }
        .into(),
    );
    let start = Instant::now();
    let mut attester = Attester::new(&instance)?;
    setup.insert("attester_setup_ms".into(), ms(start).into());

    // The verifier's keys, fetched once, and their chains.
    let start = Instant::now();
    let certs = attester.get("/certs")?;
    setup.insert("jwks_fetch_ms".into(), ms(start).into());
    let jwks = Jwks::from_json(&certs).map_err(|e| e.to_string())?;
    let raw_keys: serde_json::Value = serde_json::from_slice(&certs).map_err(|e| e.to_string())?;
    let mut chains = Vec::new();
    for key in raw_keys["keys"].as_array().into_iter().flatten() {
        let kid = key["kid"].as_str().unwrap_or_default();
        let x5c: Vec<String> = key["x5c"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str().map(str::to_owned))
            .collect();
        let (n, e) = jwks.rsa_key(kid).ok_or("JWKS key vanished")?;
        let start = Instant::now();
        let checked = crate::chain::check(&x5c, crate::chain::MICROSOFT_ROOT_2011_SHA256, n, e);
        let elapsed = ms(start);
        chains.push(match checked {
            Ok(links) => serde_json::json!({
                "kid": kid, "chains_to_microsoft_root_2011": true, "check_ms": elapsed,
                "links": links.iter().map(|l| serde_json::json!({
                    "subject": l.subject, "issuer": l.issuer, "signature_algorithm": l.signature_algorithm,
                    "key_bits": l.key_bits, "not_after": l.not_after})).collect::<Vec<_>>(),
            }),
            Err(error) => serde_json::json!({"kid": kid, "chains_to_microsoft_root_2011": false, "error": error, "certificates": x5c.len()}),
        });
    }
    setup.insert("jwks_chains".into(), chains.into());

    let policy = TrustPolicy {
        jwks,
        issuer: instance.clone(),
        policy_hash: policy_hash.clone(),
        author_ids: vec![b64url(&fields.author_id)],
        image_ids: vec![id16(if rung1 { "vbs-rung1" } else { "vbs-rung2" })],
        family_ids: vec![id16("sparq-vcq-tee")],
        min_enclave_svn: 1,
        max_age_ms: 5 * 60 * 1000,
        allow_debug_enclave: debug,
        allow_unvalidated_aik: flag("--allow-unvalidated-aik"),
        allow_no_secure_boot: flag("--allow-no-secure-boot"),
    };
    setup.insert(
        "verifier_policy".into(),
        serde_json::json!({
            "issuer": policy.issuer, "policy_hash": policy.policy_hash, "author_ids": policy.author_ids,
            "image_ids": policy.image_ids, "family_ids": policy.family_ids, "min_enclave_svn": policy.min_enclave_svn,
            "max_age_ms": policy.max_age_ms, "allow_debug_enclave": policy.allow_debug_enclave,
            "allow_unvalidated_aik": policy.allow_unvalidated_aik, "allow_no_secure_boot": policy.allow_no_secure_boot,
        }),
    );

    let salt = [0xa5; 32];
    let mut counter = 0u64;
    let mut last = None;
    let mut sample_written = false;
    for n in [1usize, 4] {
        let credentials = fixtures::credentials(n);
        for q in QUERIES {
            let mut names: Vec<&'static str> = Vec::new();
            let mut series: Vec<Vec<f64>> = Vec::new();
            let (mut token_bytes, mut request_bytes, mut statement_bytes) = (0, 0, 0);
            let mut claims_seen = serde_json::Value::Null;
            for rep in 0..reps {
                counter += 1;
                let nonce: [u8; 32] = Sha256::digest(counter.to_le_bytes()).into();
                let request = fixtures::request(q.text, DatasetAuthority::HolderDeclared, nonce);
                let mut row: Vec<(&'static str, f64)> = Vec::new();

                // The method's evaluation step in this host process: the
                // measured evaluation on rung 2, a reference on rung 1.
                let start = Instant::now();
                let host_statement = protocol::evaluate(&request, credentials.clone(), salt)
                    .map_err(|e| format!("{} n={n}: {e}", q.id))?;
                let host_evaluation = ms(start);

                let (statement, statement_json, digest, front) = if rung1 {
                    // Rung 1: the enclave evaluates.
                    let start = Instant::now();
                    let input = serde_json::to_vec(&EnclaveRequest {
                        request: request.clone(),
                        credentials: credentials.clone(),
                        salt,
                    })
                    .map_err(|e| e.to_string())?;
                    let input_encode = ms(start);
                    let start = Instant::now();
                    let (statement_json, digest) = enclave
                        .evaluate(&input)
                        .map_err(|e| format!("{} n={n}: {e}", q.id))?;
                    let enclave_evaluate = ms(start);
                    let start = Instant::now();
                    let statement: Statement = serde_json::from_slice(&statement_json)
                        .map_err(|e| format!("statement JSON: {e}"))?;
                    let statement_decode = ms(start);
                    if statement != host_statement || statement_digest(&statement) != digest {
                        return Err(format!(
                            "{} n={n}: enclave and host statements differ",
                            q.id
                        ));
                    }
                    row.extend([
                        ("input_encode", input_encode),
                        ("enclave_evaluate", enclave_evaluate),
                        ("statement_decode", statement_decode),
                        ("host_evaluation_reference", host_evaluation),
                    ]);
                    (
                        statement,
                        statement_json,
                        digest,
                        input_encode + enclave_evaluate + statement_decode,
                    )
                } else {
                    // Rung 2: the same evaluation again, observed, to split
                    // credential verification from query evaluation.
                    let witness = Witness {
                        request: request.clone(),
                        dataset: PrivateCredentials {
                            credentials: credentials.clone(),
                            salt,
                        },
                    };
                    let (mut split_request, mut split_cred, mut split_query) = (0.0, 0.0, 0.0);
                    let mut mark = Instant::now();
                    let observed = auth::evaluate_observed(&witness, &mut |phase| {
                        let t = ms(mark);
                        match phase {
                            Phase::Request => split_request += t,
                            Phase::ProofConfig | Phase::Document | Phase::Signature => {
                                split_cred += t
                            }
                            _ => split_query += t,
                        }
                        mark = Instant::now();
                    })
                    .map_err(|e| format!("{} n={n} observed: {e}", q.id))?;
                    split_query += ms(mark);
                    if observed != host_statement {
                        return Err(format!("{} n={n}: observed run disagrees", q.id));
                    }
                    let start = Instant::now();
                    let statement_json =
                        serde_json::to_vec(&host_statement).map_err(|e| e.to_string())?;
                    let digest = statement_digest(&host_statement);
                    let encode = ms(start);
                    row.extend([
                        ("evaluation", host_evaluation),
                        ("split_request", split_request),
                        ("split_credential_verification", split_cred),
                        ("split_query_evaluation", split_query),
                        ("statement_encode", encode),
                    ]);
                    (
                        host_statement,
                        statement_json,
                        digest,
                        host_evaluation + encode,
                    )
                };

                let start = Instant::now();
                let (token, t) = if rung1 {
                    attester
                        .attest_with(&digest, nonce, |report_signed| enclave.bind(report_signed))
                } else {
                    attester.attest(&enclave, &statement_json, nonce, &digest)
                }
                .map_err(|e| format!("{} n={n}: {e}", q.id))?;
                let attest_total = ms(start);
                let proof = TeeProof {
                    version: METHOD_VERSION,
                    platform: azure_vbs::PLATFORM.into(),
                    attestation: token.clone().into_bytes(),
                };

                let start = Instant::now();
                let (_, verified) =
                    azure_vbs::verify(&request, &statement, &proof, &policy, now_ms())
                        .map_err(|e| format!("{} n={n} verify: {e}", q.id))?;
                let verify = ms(start);
                last = Some((request.clone(), statement.clone(), proof.clone()));

                row.extend([
                    ("maa_init", t.maa_init),
                    ("tpm_evidence", t.tpm_evidence),
                    ("enclave_attest", t.enclave_attest),
                    ("jws_sign", t.jws_sign),
                    ("maa_attest", t.maa_attest),
                    ("attest_total", attest_total),
                    ("verifier_verify", verify),
                    ("holder_round_trip", front + attest_total),
                ]);
                if names.is_empty() {
                    names = row.iter().map(|(name, _)| *name).collect();
                    series = vec![Vec::new(); names.len()];
                }
                for (s, (_, v)) in series.iter_mut().zip(&row) {
                    s.push(*v);
                }
                token_bytes = token.len();
                request_bytes = t.request_bytes;
                statement_bytes = statement_json.len();
                let mut line = serde_json::Map::new();
                line.insert("query".into(), q.id.into());
                line.insert("credentials".into(), n.into());
                line.insert("rep".into(), rep.into());
                for (name, v) in &row {
                    line.insert((*name).into(), (*v).into());
                }
                line.insert("token_bytes".into(), token.len().into());
                line.insert("request_bytes".into(), t.request_bytes.into());
                line.insert("report_bytes".into(), t.report_bytes.into());
                line.insert("aik_validated".into(), verified.aik_validated.into());
                line.insert("secure_boot".into(), verified.secure_boot.into());
                line.insert("enclave_flags".into(), verified.enclave_flags.into());
                line.insert("kid".into(), verified.key_id.into());
                write_line(&mut raw, &line.into())?;
                if !sample_written {
                    std::fs::write(format!("{out_dir}\\sample-token.jwt"), &token)
                        .map_err(|e| e.to_string())?;
                    sample_written = true;
                }
                if rep == 0 {
                    let (header, claims) = jwt_parts(&token)?;
                    let mut kept = serde_json::Map::new();
                    for k in [
                        "iss",
                        "x-ms-ver",
                        "x-ms-policy-hash",
                        "aikValidated",
                        "secureBootEnabled",
                        "vbsEnabled",
                        "vbsReportPresent",
                        "enclaveFlags",
                        "enclaveSvn",
                        "enclavePlatformSvn",
                        "enclaveImageId",
                        "enclaveFamilyId",
                        "enclaveAuthorId",
                        "rp_data",
                        "nonce",
                        "tpmVersion",
                        "iommuEnabled",
                        "bootDebuggingDisabled",
                    ] {
                        kept.insert(k.into(), claims[k].clone());
                    }
                    kept.insert("header_alg".into(), header["alg"].clone());
                    kept.insert("header_kid".into(), header["kid"].clone());
                    kept.insert(
                        "validity_s".into(),
                        (claims["exp"]
                            .as_u64()
                            .unwrap_or(0)
                            .saturating_sub(claims["iat"].as_u64().unwrap_or(0)))
                        .into(),
                    );
                    claims_seen = kept.into();
                }
            }
            let mut line = serde_json::Map::new();
            line.insert("method".into(), sparq_vcq_tee::METHOD_ID.into());
            line.insert("platform".into(), azure_vbs::PLATFORM.into());
            line.insert("query".into(), q.id.into());
            line.insert("credentials".into(), n.into());
            line.insert("reps".into(), reps.into());
            line.insert("unit".into(), "milliseconds".into());
            for (name, s) in names.iter().zip(&series) {
                line.insert((*name).into(), stats(s));
            }
            line.insert("token_bytes".into(), token_bytes.into());
            line.insert("request_bytes".into(), request_bytes.into());
            line.insert("statement_bytes".into(), statement_bytes.into());
            line.insert("claims_rep0".into(), claims_seen);
            write_line(&mut summary, &line.into())?;
        }
    }
    // Rejections the verifier must make on the last real token.
    if let Some((request, statement, proof)) = last {
        let mut negatives = Vec::new();
        let mut check = |case: &str, result: Result<_, sparq_vcq_tee::Rejected>| {
            negatives.push(
                serde_json::json!({"case": case, "rejected": result.is_err(),
                "reason": result.err().map(|e| e.to_string())}),
            );
        };
        let mut other = request.clone();
        other.nonce[0] ^= 1;
        check(
            "other request nonce",
            azure_vbs::verify(&other, &statement, &proof, &policy, now_ms()).map(|_| ()),
        );
        let mut strict = policy.clone();
        strict.allow_unvalidated_aik = false;
        check(
            "require aikValidated",
            azure_vbs::verify(&request, &statement, &proof, &strict, now_ms()).map(|_| ()),
        );
        let mut strict = policy.clone();
        strict.allow_no_secure_boot = false;
        check(
            "require Secure Boot",
            azure_vbs::verify(&request, &statement, &proof, &strict, now_ms()).map(|_| ()),
        );
        let mut strict = policy.clone();
        strict.author_ids = vec![b64url(&[0u8; 32])];
        check(
            "other enclave author",
            azure_vbs::verify(&request, &statement, &proof, &strict, now_ms()).map(|_| ()),
        );
        let mut strict = policy.clone();
        strict.policy_hash = "x".into();
        check(
            "other policy hash",
            azure_vbs::verify(&request, &statement, &proof, &strict, now_ms()).map(|_| ()),
        );
        let mut tampered = proof.clone();
        let dot = tampered
            .attestation
            .iter()
            .position(|b| *b == b'.')
            .unwrap_or(0);
        tampered.attestation[dot + 5] ^= 1;
        check(
            "tampered claims",
            azure_vbs::verify(&request, &statement, &tampered, &policy, now_ms()).map(|_| ()),
        );
        check(
            "too old",
            azure_vbs::verify(
                &request,
                &statement,
                &proof,
                &policy,
                now_ms() + 10 * 60 * 1000,
            )
            .map(|_| ()),
        );
        setup.insert("verifier_negatives".into(), negatives.into());
    }
    let setup = serde_json::Value::from(setup);
    std::fs::write(format!("{out_dir}\\setup.json"), setup.to_string())
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({"status": "ok", "out": out_dir}))
}
