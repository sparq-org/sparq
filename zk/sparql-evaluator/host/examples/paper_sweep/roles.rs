use super::*;

fn issuer_roles(args: &Args, reps: usize) -> Result<(), String> {
    let mut emitted = false;
    for (label, suite) in SUITES {
        if args.suite.as_deref().is_some_and(|only| only != label) {
            continue;
        }
        let proof_config = proof_config(VM, suite);
        for size in ISSUER_SIZES {
            if args.size.is_some_and(|only| only != size) {
                continue;
            }
            let document = sweep_document(0, size, false);
            let mut samples = Vec::new();
            for repetition in 0..reps {
                let salt = Sha256::digest(format!("paper-issuer:{size}:{repetition}")).into();
                let (credential, timings) = issue(&document, &proof_config, suite, salt);
                if suite == Cryptosuite::EddsaSha256Merkle2026 {
                    let normative = sparq_proved_evaluator_model::merkle_suite::issue(
                        &document,
                        &proof_config,
                        &key(),
                        salt,
                    )
                    .map_err(|error| error.0.to_owned())?;
                    if json!(credential) != json!(normative) {
                        return Err(
                            "SHA-256 Merkle issuer differs from the reference implementation"
                                .into(),
                        );
                    }
                }
                samples.push(json!({
                    "issuer_sign_ns": timings.inclusive_ns,
                    "issuer_signature_primitive_ns": timings.signature_ns,
                    "issuer_merkle_tree_ns": timings.tree_ns,
                    "credential_encoded_bytes": credential_encoded_len(&credential),
                }));
            }
            let mut record = record("role_issuer");
            record["set"] = json!("roles");
            record["suite"] = json!(suite.name());
            record["statements_per_credential"] = json!(size);
            record["repetitions"] = json!(samples.len());
            record["summary_ns"] = summarize(
                &samples,
                &[
                    "issuer_sign_ns",
                    "issuer_signature_primitive_ns",
                    "issuer_merkle_tree_ns",
                ],
            );
            record["samples"] = json!(samples);
            println!("{record}");
            emitted = true;
        }
    }
    emitted
        .then_some(())
        .ok_or_else(|| "no issuer suite and size selected".into())
}

fn read_proof_file<T: serde::de::DeserializeOwned>(dir: &Path, name: &str) -> Result<T, Failure> {
    let path = dir.join(name);
    let file = fs::File::open(&path)
        .map_err(|error| preparation_error(format!("{}: {error}", path.display())))?;
    serde_json::from_reader(std::io::BufReader::new(file)).map_err(preparation_error)
}

fn role_answer(
    args: &Args,
    mode: SignatureMode,
) -> Result<(AnswerPresentation, Request, usize), Failure> {
    measured_prover::genuine_mode()?;
    if let Some(dir) = &args.proof_dir {
        let answer = read_proof_file(dir, "answer.json")?;
        let request: Request = read_proof_file(dir, "request.json")?;
        let n = read_proof_file(dir, "credential-count.json")?;
        if request.policy.signature_mode != mode
            || request.policy.cryptosuite != Cryptosuite::EddsaRdfc2022
        {
            return Err(preparation_error(
                "retained request has a different mode or suite",
            ));
        }
        return Ok((answer, request, n));
    }
    let deadline = deadline(args);
    let n = args.n.unwrap_or(1);
    let credentials = signed_payment(n, Cryptosuite::EddsaRdfc2022);
    let (answer, request, _) = prove_answer(&MATCHED[0], &credentials, mode, 1, deadline)?;
    Ok((answer, request, n))
}

fn verifier_roles(
    args: &Args,
    mode: SignatureMode,
    reps: usize,
    guest: &AcceptedGuest,
) -> Result<(), String> {
    let mut record = record("role_verifier");
    let fixture = args
        .proof_dir
        .as_ref()
        .map(|_| "retained_presentation")
        .unwrap_or("generated_q1u");
    record["set"] = json!("roles");
    record["suite"] = json!(Cryptosuite::EddsaRdfc2022.name());
    record["mode"] = json!(mode.as_str());
    record["verify_scope"] = json!(VERIFY_SCOPE);
    record["fixture"] = json!(fixture);
    record["requested_repetitions"] = json!(reps);
    if args.proof_dir.is_none() {
        record["query"] = json!(MATCHED[0].query);
        record["n"] = json!(args.n.unwrap_or(1));
    }

    let mut samples = Vec::new();
    let result = role_answer(args, mode).and_then(|(answer, request, n)| {
        record["query"] = json!(request.query);
        record["n"] = json!(n);
        if mode == SignatureMode::Revealed && answer.signatures.as_ref().map(Vec::len) != Some(n) {
            return Err(preparation_error(
                "presentation does not carry one signature per credential",
            ));
        }
        if !COUNTS.contains(&n) {
            return Err(preparation_error("unexpected payment credential count"));
        }
        let case = MATCHED
            .iter()
            .find(|case| case.query == request.query)
            .ok_or_else(|| preparation_error("request does not use a matched payment query"))?;
        let credentials = signed_payment(n, Cryptosuite::EddsaRdfc2022);
        let mut oracle = payment_witness(case, &credentials, mode, 1);
        oracle.request.nonce = request.nonce;
        if mode == SignatureMode::Revealed {
            for credential in &mut oracle.dataset.credentials {
                credential.signature.clear();
            }
        }
        let native = auth::evaluate(&oracle).map_err(|error| preparation_error(error.0))?;
        for _ in 0..reps {
            let (journal, sample) = verify(&answer, &request, guest)?;
            if journal != native || comparable_result(&journal.result) != expected(case, n) {
                return Err(Failure::new(
                    "verify",
                    "answer_mismatch",
                    "presentation differs from the payment fixture expectation",
                ));
            }
            samples.push(sample);
        }
        if let Some(dir) = &args.retain {
            retain(dir, &answer, &request, n)?;
        }
        Ok(())
    });
    record["repetitions"] = json!(samples.len());
    record["summary_ns"] = summarize(
        &samples,
        &[
            "verify_ns",
            "verifier_receipt_ns",
            "verifier_signature_ns",
            "verifier_request_ns",
        ],
    );
    record["samples"] = json!(samples);
    if let Err(error) = &result {
        record["status"] = json!("failed");
        record["failure"] =
            json!({"stage": error.stage, "reason": error.reason, "detail": error.detail});
    } else {
        record["answer_matches"] = json!(true);
        record["status"] = json!("verified");
    }
    println!("{record}");
    result.map_err(|error| error.detail)
}

pub(super) fn run(args: &Args, guest: &AcceptedGuest) -> Result<(), String> {
    let reps = args.reps.unwrap_or(5);
    if args.execute || args.phases || args.only.is_some() || args.blank_free {
        return Err("roles accepts issuer sizes or a payment presentation".into());
    }
    match args.mode.as_deref() {
        None if args.prove == 0
            && args.proof_dir.is_none()
            && args.retain.is_none()
            && args.n.is_none() =>
        {
            issuer_roles(args, reps)
        }
        Some(mode @ ("hidden" | "revealed"))
            if args.suite.as_deref().is_none_or(|suite| suite == "eddsa")
                && args.size.is_none()
                && ((args.prove == 1
                    && args.proof_dir.is_none()
                    && args.n.is_none_or(|n| COUNTS.contains(&n)))
                    || (args.prove == 0
                        && args.proof_dir.is_some()
                        && args.n.is_none()
                        && args.retain.is_none())) =>
        {
            let mode = if mode == "hidden" {
                SignatureMode::Hidden
            } else {
                SignatureMode::Revealed
            };
            verifier_roles(args, mode, reps, guest)
        }
        _ => Err(
            "roles verifier needs --mode hidden|revealed and either --proof-dir DIR or --prove 1"
                .into(),
        ),
    }
}
