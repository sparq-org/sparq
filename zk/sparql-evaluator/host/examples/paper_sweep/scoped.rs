//! The circuit harness's issuer-scoped bank queries over authenticated RDF.

use super::*;

const BANK: &str = "https://bank.example/vocab#";
const VCQ: &str = "https://w3id.org/sparq/vcq#";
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
    record_index: Option<usize>,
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
            record_index: None,
        }
    }
}

const WIDE: (&str, &str) = ("2026-05-01", "2026-09-30");
const WIDE_DATES: [&str; 3] = ["2026-06-15", "2026-08-14", "2026-09-15"];

type Expected = (bool, Vec<(&'static str, &'static str, bool)>);

/// Circuit controls and a shared record IRI control (Q1 answer, SELECT rows).
fn controls() -> Vec<(&'static str, Vec<Record>, Expected)> {
    let summer = (START, END);
    let other_bank = Rec {
        bank_key: false,
        claimed: OTHER_ISSUER,
        ..BANK_REC
    };
    let mut shared_return = other_bank.record(summer, &SUMMER, Some("2026-08-14"));
    shared_return.record_index = Some(0);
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
            vec![
                Rec {
                    account: "did:example:customer1",
                    ..other_bank
                }
                .record(summer, &SUMMER, None),
            ],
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
            vec![
                Rec {
                    account: "did:example:customer1",
                    ..BANK_REC
                }
                .record(summer, &SUMMER, None),
            ],
            (false, vec![]),
        ),
        (
            "no-completeness-statement",
            vec![
                Rec {
                    complete: false,
                    ..BANK_REC
                }
                .record(summer, &SUMMER, None),
            ],
            (false, vec![]),
        ),
        (
            "wrong-issuer",
            vec![other_bank.record(summer, &SUMMER, None)],
            (false, vec![]),
        ),
        (
            "forged-issuer-claim",
            vec![
                Rec {
                    claimed: PAYMENT_ISSUER,
                    ..other_bank
                }
                .record(summer, &SUMMER, None),
            ],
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
        (
            "shared-record",
            vec![BANK_REC.record(summer, &SUMMER, None), shared_return],
            (true, vec![(START, END, false)]),
        ),
    ]
}

/// Q1 and its SELECT variant use a verified issuer and one active credential graph.
pub(super) fn queries() -> [(&'static str, String); 2] {
    let p = format!("PREFIX bank: <{BANK}>\nPREFIX vcq: <{VCQ}>\nPREFIX xsd: <{XSD}>\n");
    let record = format!(
        "  GRAPH vcq:verifiedIssuers {{ ?g vcq:verifiedIssuer <{PAYMENT_ISSUER}> . }}\n  GRAPH ?g {{ ?s bank:account <{HOLDER}> ; bank:completeness bank:AllPayments ; bank:periodStart ?start ; bank:periodEnd ?end . }}\n  FILTER(?start <= \"{START}\"^^xsd:date && ?end >= \"{END}\"^^xsd:date)\n"
    );
    let returned = format!(
        "GRAPH ?g {{ ?s bank:payment ?q . ?q bank:paymentStatus bank:Returned ; bank:paymentDate ?d . }} FILTER(?d >= \"{START}\"^^xsd:date && ?d <= \"{END}\"^^xsd:date)"
    );
    [
        (
            "e2-q1-credential-issuer",
            format!("{p}ASK {{\n{record}  FILTER NOT EXISTS {{ {returned} }}\n}}\n"),
        ),
        (
            "e2-q1-select-credential-issuer",
            format!(
                "{p}SELECT ?start ?end ?returned WHERE {{\n{record}  BIND(EXISTS {{ {returned} }} AS ?returned)\n}}\n"
            ),
        ),
    ]
}

fn document(index: usize, r: &Record) -> String {
    let vc = format!("urn:uuid:5b0e6c1a-2f3d-4e8b-9c7a-{index:012}");
    let record_index = r.record_index.unwrap_or(index);
    let st = format!("https://bank.example/records/{record_index}");
    let ty = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
    let mut d = format!(
        "<{vc}> <{ty}> <{CRED}VerifiableCredential> .\n<{vc}> <{CRED}issuer> <{}> .\n",
        r.claimed
    );
    d += &format!(
        "<{vc}> <{ty}> <{BANK}PaymentRecordCredential> .\n<{vc}> <{CRED}credentialSubject> <{st}> .\n"
    );
    d += &format!("<{vc}> <{CRED}validFrom> \"2026-09-01T00:00:00Z\"^^<{XSD}dateTime> .\n");
    d += &format!("<{st}> <{BANK}account> <{}> .\n", r.account);
    if r.complete {
        d += &format!("<{st}> <{BANK}completeness> <{BANK}AllPayments> .\n");
    }
    d += &format!(
        "<{st}> <{BANK}periodStart> \"{}\"^^<{XSD}date> .\n<{st}> <{BANK}periodEnd> \"{}\"^^<{XSD}date> .\n",
        r.start, r.end
    );
    for (n, date) in r.payments.iter().enumerate() {
        let p = format!("https://bank.example/payments/{index}/{n}");
        let status = if r.returned == Some(date.as_str()) {
            "Returned"
        } else {
            "Settled"
        };
        d += &format!(
            "<{st}> <{BANK}payment> <{p}> .\n<{p}> <{ty}> <{BANK}Payment> .\n<{p}> <{BANK}paymentStatus> <{BANK}{status}> .\n"
        );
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
pub(super) fn run_all(args: &Args) {
    assert!(
        args.n.is_none() && args.size.is_none() && !args.blank_free,
        "scoped controls have fixed credentials"
    );
    let mut selected = false;
    let mut failed = false;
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
                    None | Some("hidden") => SignatureMode::Hidden,
                    Some(_) => unreachable!("mode checked by args"),
                };
                selected = true;
                let record = run_one(
                    args,
                    &id,
                    query_id,
                    &query,
                    control,
                    &expected,
                    policy(suite, mode, &bank, &other),
                    issue_records(&records, suite, &bank, &other),
                );
                failed |= record["status"] == "failed" || record.get("guest_error").is_some();
                println!("{record}");
            }
        }
    }
    assert!(selected, "no matching scoped configuration");
    if failed {
        std::process::exit(1);
    }
}

fn issue_records(
    records: &[Record],
    suite: Cryptosuite,
    bank: &SigningKey,
    other: &SigningKey,
) -> Vec<(SignedCredential, auth::SignedMessage)> {
    records
        .iter()
        .enumerate()
        .map(|(index, r)| {
            let (key, vm) = if r.bank_key {
                (bank, PAYMENT_VM)
            } else {
                (other, OTHER_VM)
            };
            let (credential, message) = issuance::issue_with_key(
                &document(index, r),
                &proof_config(vm, suite),
                suite,
                [0x60 + index as u8; 32],
                key,
            );
            (
                credential,
                auth::SignedMessage {
                    verification_method: vm.into(),
                    message,
                },
            )
        })
        .collect()
}

fn policy(
    suite: Cryptosuite,
    mode: SignatureMode,
    bank: &SigningKey,
    other: &SigningKey,
) -> Policy {
    Policy::new(vec![
        AuthorizedKey {
            issuer: PAYMENT_ISSUER.into(),
            verification_method: PAYMENT_VM.into(),
            public_key: bank.verifying_key().to_bytes().to_vec(),
        },
        AuthorizedKey {
            issuer: OTHER_ISSUER.into(),
            verification_method: OTHER_VM.into(),
            public_key: other.verifying_key().to_bytes().to_vec(),
        },
    ])
    .with_cryptosuite(suite)
    .with_signature_mode(mode)
}

fn scoped_witness(
    id: &str,
    query: &str,
    policy: Policy,
    issued: Vec<(SignedCredential, auth::SignedMessage)>,
) -> (Witness, Vec<auth::SignedMessage>, Vec<Vec<u8>>) {
    let suite = policy.cryptosuite;
    let mode = policy.signature_mode;
    let (mut credentials, signed_messages): (Vec<_>, Vec<_>) = issued.into_iter().unzip();
    let mut presented = Vec::new();
    if mode == SignatureMode::Revealed {
        for credential in &mut credentials {
            presented.push(credential.signature.drain(..64).collect::<Vec<u8>>());
        }
    }
    let nonce: [u8; 32] = Sha256::digest(format!("scoped:{id}:{}:{:?}", suite.name(), mode)).into();
    let request = Request {
        version: auth::VERSION,
        query: query.into(),
        authority: DatasetAuthority::HolderDeclared,
        policy,
        nonce,
    };
    let witness = Witness {
        request,
        dataset: PrivateCredentials {
            credentials,
            salt: [0x5a; 32],
        },
    };
    (witness, signed_messages, presented)
}

#[allow(clippy::too_many_arguments)]
fn run_one(
    args: &Args,
    id: &str,
    query_id: &str,
    query: &str,
    control: &str,
    expected: &Expected,
    policy: Policy,
    issued: Vec<(SignedCredential, auth::SignedMessage)>,
) -> Value {
    let credentials = issued.iter().map(|(credential, _)| credential);
    let statements: Vec<usize> = credentials
        .clone()
        .map(|c| c.document.lines().count())
        .collect();
    let credential_encoded_bytes: Vec<usize> = credentials.map(credential_encoded_len).collect();
    let (witness, signed_messages, presented) = scoped_witness(id, query, policy, issued);
    let request = &witness.request;
    let mut record = json!({
        "schema": "sparq.zk-paper-sweep.v3",
        "set": "scoped",
        "id": id,
        "query_id": query_id,
        "control": control,
        "query": query,
        "suite": request.policy.cryptosuite.name(),
        "mode": request.policy.signature_mode.as_str(),
        "method": METHOD,
        "relation_version": RELATION_VERSION,
        "wire_version": request.version,
        "n": statements.len(),
        "statements_per_credential": statements,
        "occupied_statements": statements.iter().sum::<usize>(),
        "credential_encoded_bytes": credential_encoded_bytes,
        "credential_encoding": "serde-json-signed-credential-v1",
        "expected_answer": expected_json(query_id, expected),
        "proving_configuration": proving_configuration(),
    });
    let (runs, native) = native_baseline(&witness, &signed_messages, &presented);
    record["native_evaluate_runs"] = runs;
    // Both historical queries combine GRAPH with EXISTS or NOT EXISTS. Keep
    // their original text and IDs and ask the current relation for its reason.
    if admission(&mut record, &witness, native, args.execute).is_some() {
        record["status"] = json!("failed");
        record["error"] = json!("unexpected admission of GRAPH with EXISTS");
    }
    record
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_record_queries_keep_the_profile_refusal_and_original_ids() {
        let bank = key();
        let other = SigningKey::from_bytes(&hex(TEST2_SECRET));
        let (control, records, expected) = controls()
            .into_iter()
            .find(|(control, _, _)| *control == "shared-record")
            .unwrap();
        for suite in [
            Cryptosuite::EddsaRdfc2022,
            Cryptosuite::EddsaSha256Merkle2026,
        ] {
            for (query_id, query) in queries() {
                let id = format!("{query_id}-{control}");
                for mode in [SignatureMode::Hidden, SignatureMode::Revealed] {
                    let record = run_one(
                        &Args::default(),
                        &id,
                        query_id,
                        &query,
                        control,
                        &expected,
                        policy(suite, mode, &bank, &other),
                        issue_records(&records, suite, &bank, &other),
                    );
                    assert_eq!(record["id"], id);
                    assert_eq!(record["admitted"], false);
                    assert_eq!(record["status"], "refused");
                    assert_eq!(record["rejection"], "EXISTS with GRAPH is not admitted");
                    assert!(record.get("result").is_none());
                    assert!(record.get("proofs").is_none());
                }
            }
        }
    }

    #[test]
    fn detached_issuer_signatures_follow_credential_graphs() {
        let bank = key();
        let other = SigningKey::from_bytes(&hex(TEST2_SECRET));
        let (_, records, _) = controls()
            .into_iter()
            .find(|(control, _, _)| *control == "shared-record")
            .unwrap();
        let query = format!(
            "PREFIX vcq: <{VCQ}> ASK {{ GRAPH vcq:verifiedIssuers {{ ?g vcq:verifiedIssuer <{PAYMENT_ISSUER}> }} GRAPH ?g {{ ?s ?p ?o }} }}"
        );
        for suite in [
            Cryptosuite::EddsaRdfc2022,
            Cryptosuite::EddsaSha256Merkle2026,
        ] {
            for reverse in [false, true] {
                let mut issued = issue_records(&records, suite, &bank, &other);
                if reverse {
                    issued.reverse();
                }
                let (input, messages, mut signatures) = scoped_witness(
                    "shared-record",
                    &query,
                    policy(suite, SignatureMode::Revealed, &bank, &other),
                    issued,
                );
                let (runs, result) = native_baseline_repeated(&input, 1, &messages, &signatures);
                assert_eq!(
                    result.unwrap().result,
                    sparq_proved_evaluator_model::v3::CanonicalResult::Ask(true)
                );
                assert!(runs[0]["detached_signature_ns"].is_u64());
                signatures.swap(0, 1);
                let (_, swapped) = native_baseline_repeated(&input, 1, &messages, &signatures);
                assert_eq!(
                    swapped.unwrap_err().0,
                    "Ed25519 signature verification failed"
                );
            }
        }
    }
}
