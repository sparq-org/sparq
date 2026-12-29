use super::*;

fn select<const N: usize>(
    variables: [&str; N],
    rows: impl IntoIterator<Item = [String; N]>,
) -> Value {
    let mut rows = rows.into_iter().map(Vec::from).collect::<Vec<_>>();
    rows.sort();
    json!({"variables": variables.as_slice(), "rows": rows})
}

fn column(name: &str, values: impl IntoIterator<Item = String>) -> Value {
    select([name], values.into_iter().map(|value| [value]))
}

// Derive the paper fixture answers from the synthetic facts independently of
// query execution. Each person starts a chain of seven named friends.
pub(super) fn expected(id: &str, input: &Witness) -> Option<Value> {
    let credentials = &input.dataset.credentials;
    let n = credentials.len();
    let person = |i| format!("<did:example:person{i}>");
    let friend = |i, j| format!("<did:example:friend{i}_{j}>");
    let alice = |i| format!("\"Alice{i}\"");
    let friends = |i, first| (first..7).map(move |j| format!("\"Friend{i}_{j}\""));
    let names = || (0..n).flat_map(|i| std::iter::once(alice(i)).chain(friends(i, 0)));
    let subjects = |count| {
        (0..n).flat_map(move |i| {
            std::iter::once(person(i)).chain((0..count).map(move |j| friend(i, j)))
        })
    };
    let integer = |x: usize| format!("\"{x}\"^^<{XSD}integer>");
    let age = |i: usize| integer(30 + i);
    Some(match id {
        "bgp-1" | "probe-query-blank-node" => column("n", names()),
        "bgp-3-star" => select(
            ["n", "a", "b"],
            (0..n).map(|i| {
                [
                    alice(i),
                    age(i),
                    format!("\"{}.50\"^^<{XSD}decimal>", 1250 + i),
                ]
            }),
        ),
        "bgp-3-chain" | "path-sequence" => column("n", (0..n).flat_map(|i| friends(i, 1))),
        "bgp-6-star" => column("n", (0..n).map(alice)),
        "bgp-6-chain" => column("n", (0..n).flat_map(|i| friends(i, 4))),
        "optional" => {
            let mut rows = names().map(|name| [Some(name), None]).collect::<Vec<_>>();
            rows.sort();
            json!({"variables": ["n","k"], "rows": rows})
        }
        "union" | "path-alternative" => column(
            "v",
            names().chain((0..n).map(|_| "\"Bonjour\"@fr".to_owned())),
        ),
        "minus" | "probe-graph" => column("s", subjects(7)),
        "filter-exists" => column("s", subjects(6)),
        "filter-not-exists" => column("s", (0..n).map(|i| friend(i, 6))),
        "bind" => select(
            ["s", "d"],
            (0..n).map(|i| [person(i), integer(2 * (30 + i))]),
        ),
        "values" => column("s", (0..n.min(2)).map(person)),
        "subquery" => column("s", [person(n - 1)]),
        "cmp-iri-eq" => column("n", [alice(0)]),
        "cmp-string-eq" | "fn-regex" => column("s", [person(0)]),
        "cmp-langstring-eq" | "cmp-double" | "fn-strstarts" | "fn-contains" | "fn-langmatches" => {
            column("s", (0..n).map(person))
        }
        "cmp-integer" | "cmp-decimal" | "cmp-datetime" => column("s", (1..n).map(person)),
        "agg-count-group" => select(["a", "c"], (0..n).map(|i| [age(i), integer(1)])),
        "agg-sum" => {
            let twice = n * (2500 + n);
            column(
                "t",
                [format!(
                    "\"{}.{}\"^^<{XSD}decimal>",
                    twice / 2,
                    5 * (twice % 2)
                )],
            )
        }
        "agg-min-max" => select(["lo", "hi"], [[age(0), age(n - 1)]]),
        "agg-having" => select(["s", "c"], subjects(6).map(|s| [s, integer(1)])),
        "distinct" => column("c", [format!("\"0.75\"^^<{XSD}double>")]),
        "order-limit-offset" => {
            let mut values = names().collect::<Vec<_>>();
            values.sort();
            column("n", values.into_iter().skip(1).take(2))
        }
        "path-inverse" => column("a", subjects(6)),
        "path-one-or-more" | "path-zero-or-more" => {
            // One endpoint pair for each earlier node in the chain. The
            // reflexive closure also visits every distinct subject or object.
            let mut values = Vec::new();
            for i in 0..n {
                for j in 0..7 {
                    values.extend(std::iter::repeat_n(friend(i, j), j + 1));
                }
            }
            if id == "path-zero-or-more" {
                let mut nodes = std::collections::BTreeSet::new();
                for (i, credential) in credentials.iter().enumerate() {
                    for quad in oxttl::NQuadsParser::new().for_slice(credential.document.as_bytes())
                    {
                        let quad = quad.ok()?;
                        for term in [quad.subject.to_string(), quad.object.to_string()] {
                            nodes.insert(if term == "_:holder" {
                                format!("_:blank{i}")
                            } else {
                                term
                            });
                        }
                    }
                }
                values.extend(nodes);
            }
            column("o", values)
        }
        "form-select" => select(["a", "s"], (0..n).map(|i| [age(i), person(i)])),
        "form-ask-true" => json!({"boolean": true}),
        "form-ask-false" => json!({"boolean": false}),
        "form-construct" => {
            let graph: String = (0..n)
                .map(|i| format!("{} <http://ex/years> {} .\n", person(i), age(i)))
                .collect();
            json!({"ntriples": graph})
        }
        "blank-node-data" => column("n", (0..n).map(|i| format!("\"Ali{i}\""))),
        "distinct-values" => column("x", [integer(1), integer(2)]),
        "count-distinct-values" => column("n", [integer(2)]),
        "concat-distinct-values" => column("text", ["\"a|b\"".to_owned()]),
        "cyclic-variable-bgp" => select(["a", "b", "c"], []),
        "regex-replace-captures" => column("r", ["\"aabbaa\"".to_owned()]),
        "canonical-blank-table" => column(
            "x",
            credentials.iter().enumerate().map(|(i, c)| {
                if c.document.contains("_:holder") {
                    format!("_:blank{i}")
                } else {
                    format!("<did:example:holder{i}>")
                }
            }),
        ),
        "credential-graph-issuers" => select(
            ["g", "i"],
            (0..n).map(|i| [format!("_:blank{i}"), format!("<{ISSUER}>")]),
        ),
        _ => return None,
    })
}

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
            let matches = native.as_ref().is_ok_and(|journal| {
                expected(id, &input)
                    .is_some_and(|value| value == comparable_result(&journal.result))
            });
            if native.is_ok() {
                observed["answer_matches"] = json!(matches);
            }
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
            let executed = executed && matches && signatures_checked == 1;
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
