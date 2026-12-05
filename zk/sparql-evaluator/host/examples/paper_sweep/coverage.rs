use super::*;

pub(super) fn run(args: &Args) -> Result<(), String> {
    if args.prove > 0
        || args.phases
        || args.only.is_some()
        || args.suite.is_some()
        || args.mode.is_some()
        || args.n.is_some()
        || args.size.is_some()
        || args.blank_free
        || args.proof_dir.is_some()
        || args.retain.is_some()
        || args.timeout_seconds.is_some()
        || args.reps.is_some()
    {
        return Err(
            "coverage uses the full signed sweep fixture grid and accepts only --execute".into(),
        );
    }
    if args.execute {
        measured_prover::genuine_mode().map_err(|failure| failure.detail)?;
        if std::env::var_os("RISC0_SERVER_PATH").is_none() {
            return Err("RISC0_SERVER_PATH must name r0vm".into());
        }
    }
    let sweep: Value =
        serde_json::from_str(include_str!("../../../fixtures/paper/sweep.json")).unwrap();
    let suite = Cryptosuite::EddsaRdfc2022;
    let mode = SignatureMode::Hidden;
    let size = 32;
    let mut profiles = Vec::new();
    let mut passed = true;
    for blank_free in [false, true] {
        let document = sweep_document(0, size, blank_free);
        let (credential, _) = issue(&document, &proof_config(VM, suite), suite, [0x40; 32]);
        let mut cases = Vec::new();
        for case in sweep["cases"].as_array().unwrap() {
            let id = case["id"].as_str().unwrap();
            let query = case["query"].as_str().unwrap();
            let input = witness(
                query,
                vec![credential.clone()],
                suite,
                mode,
                nonce(id, suite, mode, 1, 0),
                (ISSUER, VM),
            );
            let mut signatures_checked = 0;
            let native = auth::evaluate_observed(&input, &mut |phase| {
                if phase == auth::Phase::Signature {
                    signatures_checked += 1;
                }
            });
            let native_reason = native.as_ref().err().map(|error| error.0);
            let profile_reason = check_query_profile(&input.request)
                .err()
                .map(|error| error.0);
            let mut observed = json!({
                "id": id,
                "query": query,
                "native_refusal": native_reason,
                "native_signatures_checked": signatures_checked,
                "entry_point_profile_refusal": profile_reason,
            });
            let (executed, refused) = if args.execute {
                match (native, execute(&input, guest_artifact(), None)) {
                    (Ok(journal), Ok(execution)) => {
                        let expected = risc0_zkvm::serde::to_vec(&journal)
                            .unwrap()
                            .into_iter()
                            .flat_map(u32::to_le_bytes)
                            .collect::<Vec<_>>();
                        let matches = execution["journal_sha256"]
                            == json!(format!("{:x}", Sha256::digest(expected)));
                        observed["guest_journal_matches_native"] = json!(matches);
                        (matches, false)
                    }
                    (Err(_), Err(error)) if error.contains(GUEST_ABORT) => (false, true),
                    (_, execution) => {
                        observed["unexpected_guest_outcome"] = json!(execution);
                        (false, false)
                    }
                }
            } else {
                (native.is_ok(), native.is_err())
            };
            let executed = executed && signatures_checked == 1;
            passed &= executed || refused;
            observed["evaluator"] = json!(if executed {
                "executed"
            } else if refused {
                "refused"
            } else {
                "unverified"
            });
            observed["entry_point"] = json!(if profile_reason.is_some() {
                "refused_by_profile"
            } else if executed {
                "evaluator_executed_and_profile_admitted"
            } else if refused {
                "refused_by_evaluator"
            } else {
                "unverified"
            });
            cases.push(observed);
        }
        let evaluator_count = |status: &str| {
            cases
                .iter()
                .filter(|case| case["evaluator"] == status)
                .count()
        };
        let entry_count = |status: &str| {
            cases
                .iter()
                .filter(|case| case["entry_point"] == status)
                .count()
        };
        profiles.push(json!({
            "credential_blank_nodes": !blank_free,
            "feature_cases": cases.len(),
            "evaluator": {"executed": evaluator_count("executed"), "refused": evaluator_count("refused"), "unverified": evaluator_count("unverified")},
            "entry_point": {
                "admitted_and_evaluator_executed": entry_count("evaluator_executed_and_profile_admitted"),
                "refused": entry_count("refused_by_profile") + entry_count("refused_by_evaluator"),
                "refused_by_profile": entry_count("refused_by_profile"),
                "refused_by_evaluator": entry_count("refused_by_evaluator"),
                "unverified": entry_count("unverified"),
            },
            "cases": cases,
        }));
    }
    let mut record = record("feature_coverage");
    record["set"] = json!("coverage");
    record["suite"] = json!(suite.name());
    record["mode"] = json!(mode.as_str());
    record["n"] = json!(1);
    record["statements_per_credential"] = json!(size);
    record["evaluator_scope"] = json!(if args.execute {
        "current pinned guest execution checked against the native relation"
    } else {
        "native relation only"
    });
    record["entry_point_scope"] =
        json!("check_query_profile (host prove/verify) composed with evaluator outcome");
    record["counting_unit"] = json!("one sweep query case per fixture variant");
    record["distinct_sweep_query_cases"] = json!(sweep["cases"].as_array().unwrap().len());
    record["status"] = json!(if !passed {
        "failed"
    } else if args.execute {
        "guest_executed"
    } else {
        "native_only"
    });
    record["fixtures"] = json!(profiles);
    println!("{record}");
    passed
        .then_some(())
        .ok_or_else(|| "coverage has unverified evaluator outcomes".into())
}
