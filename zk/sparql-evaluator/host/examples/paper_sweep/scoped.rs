// Issuer-scoped running example and its controls for the V5 zkVM relation.
//! The bank record model of the Noir harness's `issuer-scoped` suite, expressed
//! for V5: the guest checks that each document's `cred:issuer` equals the pinned
//! issuer of its verification method, so `cred:issuer` scopes records here, and
//! record nodes are distinct per record in the merged default graph.

use super::*;

const BANK: &str = "https://bank.example/vocab#";
const OTHER_ISSUER: &str = "https://otherbank.example/issuers/1";
const OTHER_VM: &str = "https://otherbank.example/issuers/1#key-1";
/// RFC 8032 section 7.1 TEST 2 secret key: public test material only.
const TEST2_SECRET: &str = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb";
const HOLDER: &str = "did:example:abcdefgh";
const START: &str = "2026-06-01";
const END: &str = "2026-08-31";
const SUMMER: [&str; 3] = ["2026-06-15", "2026-07-15", "2026-08-14"];

struct Record {
    bank_key: bool,
    claimed: &'static str,
    account: &'static str,
    complete: bool,
    start: &'static str,
    end: &'static str,
    payments: Vec<String>,
    returned: Option<&'static str>,
}

#[derive(Clone, Copy)]
struct Rec {
    bank_key: bool,
    claimed: &'static str,
    account: &'static str,
    complete: bool,
}

const BANK_REC: Rec = Rec {
    bank_key: true,
    claimed: PAYMENT_ISSUER,
    account: HOLDER,
    complete: true,
};

impl Rec {
    fn record(
        self,
        (start, end): (&'static str, &'static str),
        payments: &[&str],
        returned: Option<&'static str>,
    ) -> Record {
        Record {
            bank_key: self.bank_key,
            claimed: self.claimed,
            account: self.account,
            complete: self.complete,
            start,
            end,
            payments: payments.iter().map(|d| (*d).to_owned()).collect(),
            returned,
        }
    }
}

const WIDE: (&str, &str) = ("2026-05-01", "2026-09-30");
const WIDE_DATES: [&str; 3] = ["2026-06-15", "2026-08-14", "2026-09-15"];

type Expected = (bool, Vec<(&'static str, &'static str, bool)>);

/// The control cases of the Noir harness's `issuer-scoped` suite, with the same
/// names, records and expected answers (Q1 answer, SELECT rows).
fn controls() -> Vec<(&'static str, Vec<Record>, Expected)> {
    let summer = (START, END);
    let other_bank = Rec {
        bank_key: false,
        claimed: OTHER_ISSUER,
        ..BANK_REC
    };
    vec![
        (
            "covering-clean",
            vec![BANK_REC.record(summer, &SUMMER, None)],
            (true, vec![(START, END, false)]),
        ),
        (
            "covering-returned",
            vec![BANK_REC.record(summer, &SUMMER, Some("2026-08-14"))],
            (false, vec![(START, END, true)]),
        ),
        (
            "return-outside-period",
            vec![BANK_REC.record(
                WIDE,
                &["2026-05-15", "2026-07-15", "2026-08-14"],
                Some("2026-05-15"),
            )],
            (true, vec![("2026-05-01", "2026-09-30", false)]),
        ),
        (
            "no-bank-record",
            vec![Rec {
                account: "did:example:customer1",
                ..other_bank
            }
            .record(summer, &SUMMER, None)],
            (false, vec![]),
        ),
        (
            "stale-record",
            vec![BANK_REC.record(
                ("2026-03-01", "2026-05-31"),
                &["2026-03-13", "2026-04-15", "2026-05-15"],
                None,
            )],
            (false, vec![]),
        ),
        (
            "wrong-period",
            vec![BANK_REC.record(
                ("2026-07-01", "2026-09-30"),
                &["2026-07-15", "2026-08-14", "2026-09-15"],
                None,
            )],
            (false, vec![]),
        ),
        (
            "wrong-account",
            vec![Rec {
                account: "did:example:customer1",
                ..BANK_REC
            }
            .record(summer, &SUMMER, None)],
            (false, vec![]),
        ),
        (
            "no-completeness-statement",
            vec![Rec {
                complete: false,
                ..BANK_REC
            }
            .record(summer, &SUMMER, None)],
            (false, vec![]),
        ),
        (
            "wrong-issuer",
            vec![other_bank.record(summer, &SUMMER, None)],
            (false, vec![]),
        ),
        (
            "forged-issuer-claim",
            vec![Rec {
                claimed: PAYMENT_ISSUER,
                ..other_bank
            }
            .record(summer, &SUMMER, None)],
            (false, vec![]),
        ),
        (
            "overlap-both",
            vec![
                BANK_REC.record(summer, &SUMMER, None),
                BANK_REC.record(WIDE, &WIDE_DATES, Some("2026-08-14")),
            ],
            (
                true,
                vec![(START, END, false), ("2026-05-01", "2026-09-30", true)],
            ),
        ),
        (
            "overlap-returned-only",
            vec![BANK_REC.record(WIDE, &WIDE_DATES, Some("2026-08-14"))],
            (false, vec![("2026-05-01", "2026-09-30", true)]),
        ),
    ]
}

/// Q1 and its SELECT variant in the zkVM's form: `cred:issuer` (checked by the
/// guest against the pinned issuer) names the bank, and the record's claims are
/// reached through its credential subject in the merged default graph.
pub(super) fn queries() -> [(&'static str, String); 2] {
    let p = format!("PREFIX bank: <{BANK}>\nPREFIX cred: <{CRED}>\nPREFIX xsd: <{XSD}>\n");
    let record = format!(
        "  ?vc cred:issuer <{PAYMENT_ISSUER}> ; cred:credentialSubject ?s .\n  ?s bank:account <{HOLDER}> ; bank:completeness bank:AllPayments ; bank:periodStart ?start ; bank:periodEnd ?end .\n  FILTER(?start <= \"{START}\"^^xsd:date && ?end >= \"{END}\"^^xsd:date)\n"
    );
    let returned = format!(
        "?s bank:payment ?q . ?q bank:paymentStatus bank:Returned ; bank:paymentDate ?d . FILTER(?d >= \"{START}\"^^xsd:date && ?d <= \"{END}\"^^xsd:date)"
    );
    [
        ("e2-q1-credential-issuer", format!("{p}ASK {{\n{record}  FILTER NOT EXISTS {{ {returned} }}\n}}\n")),
        (
            "e2-q1-select-credential-issuer",
            format!("{p}SELECT ?start ?end ?returned WHERE {{\n{record}  BIND(EXISTS {{ {returned} }} AS ?returned)\n}}\n"),
        ),
    ]
}

fn document(index: usize, r: &Record) -> String {
    let vc = format!("urn:uuid:5b0e6c1a-2f3d-4e8b-9c7a-{index:012}");
    let st = format!("https://bank.example/records/{index}");
    let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
    let mut d = format!(
        "<{vc}> <{ty}> <{CRED}VerifiableCredential> .\n<{vc}> <{CRED}issuer> <{}> .\n",
        r.claimed
    );
    d += &format!("<{vc}> <{ty}> <{BANK}PaymentRecordCredential> .\n<{vc}> <{CRED}credentialSubject> <{st}> .\n");
    d += &format!("<{vc}> <{CRED}validFrom> \"2026-09-01T00:00:00Z\"^^<{XSD}dateTime> .\n");
    d += &format!("<{st}> <{BANK}account> <{}> .\n", r.account);
    if r.complete {
        d += &format!("<{st}> <{BANK}completeness> <{BANK}AllPayments> .\n");
    }
    d += &format!("<{st}> <{BANK}periodStart> \"{}\"^^<{XSD}date> .\n<{st}> <{BANK}periodEnd> \"{}\"^^<{XSD}date> .\n", r.start, r.end);
    for (n, date) in r.payments.iter().enumerate() {
        let p = format!("https://bank.example/payments/{index}/{n}");
        let status = if r.returned == Some(date.as_str()) {
            "Returned"
        } else {
            "Settled"
        };
        d += &format!("<{st}> <{BANK}payment> <{p}> .\n<{p}> <{ty}> <{BANK}Payment> .\n<{p}> <{BANK}paymentStatus> <{BANK}{status}> .\n");
        d += &format!("<{p}> <{BANK}paymentDate> \"{date}\"^^<{XSD}date> .\n");
    }
    d
}

fn expected_json(query_id: &str, expected: &Expected) -> Value {
    if query_id.starts_with("e2-q1-select") {
        json!({"rows": expected.1.iter().map(|(s, e, r)| json!([s, e, r])).collect::<Vec<_>>()})
    } else {
        json!({"boolean": expected.0})
    }
}

/// One JSON record per query, control, suite and mode.
pub(super) fn run_all(args: &Args, guest: &AcceptedGuest) {
    let bank = key();
    let other = SigningKey::from_bytes(&hex(TEST2_SECRET));
    let suites = [
        ("eddsa", Cryptosuite::EddsaRdfc2022),
        ("merkle", Cryptosuite::EddsaSha256Merkle2026),
    ];
    for (query_id, query) in queries() {
        for (control, records, expected) in controls() {
            let id = format!("{query_id}-{control}");
            if args
                .only
                .as_ref()
                .is_some_and(|only| *only != id && *only != query_id)
            {
                continue;
            }
            for (suite_key, suite) in suites {
                if args.suite.as_ref().is_some_and(|s| s != suite_key) {
                    continue;
                }
                let mode = match args.mode.as_deref() {
                    Some("revealed") => SignatureMode::Revealed,
                    _ => SignatureMode::Hidden,
                };
                println!(
                    "{}",
                    run_one(
                        args, guest, &id, query_id, &query, control, &records, &expected, suite,
                        mode, &bank, &other
                    )
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_one(
    args: &Args,
    guest: &AcceptedGuest,
    id: &str,
    query_id: &str,
    query: &str,
    control: &str,
    records: &[Record],
    expected: &Expected,
    suite: Cryptosuite,
    mode: SignatureMode,
    bank: &SigningKey,
    other: &SigningKey,
) -> Value {
    let mut credentials = Vec::new();
    for (index, r) in records.iter().enumerate() {
        let (key, vm) = if r.bank_key {
            (bank, PAYMENT_VM)
        } else {
            (other, OTHER_VM)
        };
        credentials.push(issuance::issue_with_key(
            &document(index, r),
            &proof_config(vm, suite),
            suite,
            [0x60 + index as u8; 32],
            key,
        ));
    }
    let statements: Vec<usize> = credentials
        .iter()
        .map(|c| c.document.lines().filter(|l| !l.trim().is_empty()).count())
        .collect();
    let credential_encoded_bytes: Vec<usize> =
        credentials.iter().map(credential_encoded_len).collect();
    let mut presented = Vec::new();
    if mode == SignatureMode::Revealed {
        for credential in &mut credentials {
            presented.push(credential.signature.drain(..64).collect::<Vec<u8>>());
        }
    }
    let policy = Policy::new(vec![
        AuthorizedKey {
            issuer: PAYMENT_ISSUER.into(),
            verification_method: PAYMENT_VM.into(),
            public_key: VerifyingKey::from(bank).to_bytes(),
        },
        AuthorizedKey {
            issuer: OTHER_ISSUER.into(),
            verification_method: OTHER_VM.into(),
            public_key: VerifyingKey::from(other).to_bytes(),
        },
    ])
    .with_cryptosuite(suite)
    .with_signature_mode(mode);
    let nonce: [u8; 32] =
        Sha256::digest(format!("scoped:{id}:{}:{:?}", suite_name(suite), mode)).into();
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
        "set": "scoped",
        "id": id,
        "query_id": query_id,
        "control": control,
        "query": query,
        "suite": suite_name(suite),
        "mode": mode.as_str(),
        "n": records.len(),
        "statements_per_credential": statements,
        "occupied_statements": statements.iter().sum::<usize>(),
        "credential_encoded_bytes": credential_encoded_bytes,
        "credential_encoding": "serde-json-signed-credential-v1",
        "expected_answer": expected_json(query_id, expected),
        "proving_configuration": proving_configuration(),
    });
    let profile = check_query_profile(&request);
    record["query_profile"] = json!(profile.as_ref().map_or_else(|e| e.0, |()| "accepted"));
    // Disclosed baseline (E5) on the same credentials.
    let (runs, native) = native_baseline(&witness);
    record["native_evaluate_runs"] = runs;
    let journal = match native {
        Ok(journal) => journal,
        Err(rejected) => {
            record["admitted"] = json!(false);
            record["rejection"] = json!(rejected.0);
            if args.execute {
                let outcome = execute(&witness, guest_artifact(), None);
                record["guest_aborted"] =
                    json!(outcome.as_ref().is_err_and(|e| e.contains(GUEST_ABORT)));
                match outcome.as_ref() {
                    Err(error) if !error.contains(GUEST_ABORT) => {
                        record["guest_error"] = json!(error)
                    }
                    _ => {}
                }
            }
            return record;
        }
    };
    record["admitted"] = json!(true);
    record["result"] = serde_json::to_value(&journal.result).unwrap();
    record["result_bytes"] = json!(serde_json::to_vec(&journal.result).unwrap().len());
    record["answer_matches"] = json!(matches_expected(
        &record["result"],
        &record["expected_answer"]
    ));
    if args.execute {
        record["execution"] =
            execute(&witness, guest_artifact(), None).unwrap_or_else(|e| json!({"error": e}));
    }
    if args.phases {
        match phases(&witness) {
            Ok((counts, execution)) => {
                record["phase_cycles"] = counts;
                record["phase_execution"] = execution;
            }
            Err(error) => record["phase_cycles"] = json!({"error": error}),
        }
    }
    if args.prove > 0 && profile.is_ok() && mode == SignatureMode::Hidden {
        let r0vm = PathBuf::from(std::env::var_os("RISC0_SERVER_PATH").expect("RISC0_SERVER_PATH"));
        let mut runs = Vec::new();
        for attempt in 0..args.prove {
            let mut witness = witness.clone();
            witness.request.nonce[0] ^= attempt as u8 + 1;
            let start = Instant::now();
            let presentation =
                prove_with_artifact(&witness, Path::new(&r0vm), guest).expect("prove");
            let prove_ns = start.elapsed().as_nanos();
            let receipt_bytes = receipt_json_len(&presentation);
            let answer = AnswerPresentation {
                presentation,
                signatures: None,
            };
            let encoded = serde_json::to_vec(&answer).expect("answer encoding");
            let answer: AnswerPresentation =
                serde_json::from_slice(&encoded).expect("answer decoding");
            let mut nonces = CountingNonces::default();
            let start = Instant::now();
            let (verified, _) =
                verify_answer_with_artifact_timed(&answer, &witness.request, &mut nonces, guest)
                    .expect("verify");
            let verify_ns = start.elapsed().as_nanos();
            assert_eq!(verified, auth::evaluate(&witness).expect("native oracle"));
            runs.push(
                json!({"prove_ns": prove_ns, "verify_ns": verify_ns, "receipt_bytes": receipt_bytes,
                "presentation_encoded_bytes": encoded.len(), "receipt_kind": "succinct"}),
            );
        }
        record["proofs"] = json!(runs);
    }
    let _ = presented;
    record
}

fn matches_expected(result: &Value, expected: &Value) -> bool {
    if let Some(ask) = result.get("Ask") {
        return Some(ask) == expected.get("boolean");
    }
    let lexical = |v: &Value| {
        v.as_str()
            .map(|s| s.split('"').nth(1).unwrap_or(s).to_owned())
    };
    let mut actual: Vec<Vec<Option<String>>> = result["Select"]["rows"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| row.as_array().unwrap().iter().map(lexical).collect())
                .collect()
        })
        .unwrap_or_default();
    let mut wanted: Vec<Vec<Option<String>>> = expected["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            row.as_array()
                .unwrap()
                .iter()
                .map(|v| Some(v.as_str().map_or_else(|| v.to_string(), str::to_owned)))
                .collect()
        })
        .collect();
    actual.sort();
    wanted.sort();
    actual == wanted
}
