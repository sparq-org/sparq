// zkp-14.5: direct V6 guest execution; these are not receipts or proofs.
// Rust guideline compliant 2026-02-21
//! The guest tests are ignored and need `RISC0_SERVER_PATH` naming the real local
//! `r0vm`. Inputs go straight to the executor, bypassing every host precheck, so
//! each rejection here is enforced by the guest image itself. A rejection counts
//! only when one SDK error-chain entry equals the guest's own abort exactly, after
//! a positive execution on the same executor. Any other executor failure,
//! including the session ceiling, fails the test.
#![cfg(feature = "authenticated-rdf")]

#[path = "support/authenticated_rdf.rs"]
mod fixture;

use ed25519_dalek::{Signer, SigningKey};
use fixture::Expect;
use risc0_zkvm::{Executor, ExecutorEnv, ExitCode, ExternalProver};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sparq_proved_evaluator::{embedded_artifact, embedded_authrdf_artifact};
use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, SignedCredential};
use sparq_proved_evaluator_model::{DatasetAuthority, ProofContract, RowOrder, v3};
use std::{collections::BTreeSet, fmt::Write as _, path::PathBuf};

/// The V6 guest's `reject()` text (`methods/guest-authrdf`) as the pinned SDK
/// renders a guest abort; see `GUEST_ABORT` in `actual_engine_replay.rs`.
const AUTH_ABORT: &str = "Guest panicked: bounded authenticated-RDF relation rejected";
/// The exact V1–V3 guest's abort (`methods/guest`), rendered the same way.
const EXACT_ABORT: &str = "Guest panicked: bounded exact-dataset relation rejected";
/// The production prover's limits: `1 << 25` session cycles, `2^20` segments.
///
/// Whether valid V6 witnesses fit this ceiling has not been measured.
const SESSION_LIMIT: u64 = 1 << 25;
const SEGMENT_LIMIT_PO2: u32 = 20;
const NONCE: [u8; 32] = [0x4b; 32];

fn executor() -> ExternalProver {
    assert!(
        std::env::var_os("RISC0_DEV_MODE").is_none(),
        "RISC0_DEV_MODE must be unset"
    );
    let r0vm = PathBuf::from(
        std::env::var_os("RISC0_SERVER_PATH")
            .expect("RISC0_SERVER_PATH must name the installed real r0vm 3.0.6"),
    );
    assert!(r0vm.is_absolute() && r0vm.is_file(), "r0vm must be an absolute file");
    ExternalProver::new("actual-authrdf-guest", r0vm)
}

fn words(value: &impl Serialize) -> Vec<u32> {
    risc0_zkvm::serde::to_vec(value).expect("typed input encoding")
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn environment(input: &[u8]) -> ExecutorEnv<'_> {
    ExecutorEnv::builder()
        .session_limit(Some(SESSION_LIMIT))
        .segment_limit_po2(SEGMENT_LIMIT_PO2)
        .write_slice(input)
        .build()
        .expect("executor environment")
}

/// Executes raw input; requires `Halted(0)` and returns the committed journal bytes.
fn accepted(input: &[u8], artifact: &[u8], label: &str) -> risc0_zkvm::Journal {
    let session = executor()
        .execute(environment(input), artifact)
        .unwrap_or_else(|error| panic!("{label}: positive execution failed: {error:#}"));
    assert_eq!(session.exit_code, ExitCode::Halted(0), "{label}");
    session.journal
}

/// Requires one error-chain entry to equal `abort`; any other failure fails.
fn rejected(input: &[u8], artifact: &[u8], abort: &str, label: &str) {
    let Some(error) = executor().execute(environment(input), artifact).err() else {
        panic!("{label}: produced a journal");
    };
    // Not a substring: an IPC error, timeout, session limit, OOM or another
    // panic that merely mentions the text is a different failure.
    assert!(
        error.chain().any(|entry| entry.to_string() == abort),
        "{label}: not the guest relation rejection: {error:#}"
    );
}

fn agreed(salt: [u8; 32]) -> DatasetAuthority {
    DatasetAuthority::VerifierAgreed {
        commitment: fixture::anchor(salt),
    }
}

/// Runs the published vector once so later rejections cannot hide a broken executor.
fn positive_control() {
    let witness = fixture::witness(fixture::ASK_ISSUER, agreed(fixture::SALT), NONCE);
    let journal: auth::Journal = accepted(
        &bytes(&words(&witness)),
        embedded_authrdf_artifact(),
        "positive control",
    )
    .decode()
    .expect("V6 journal");
    auth::bind_journal(&journal, &witness.request).expect("positive control binds");
    assert_eq!(journal.result, Expect::Ask(true).result());
}

const BANK: &str = "https://bank.example/vocab#";
const VCQ: &str = "https://w3id.org/sparq/vcq#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

fn scoped_q1() -> String {
    let issuer = fixture::PAYMENT_ISSUER;
    format!(
        r#"PREFIX bank: <{BANK}> PREFIX vcq: <{VCQ}> PREFIX xsd: <{XSD}>
        ASK {{
            GRAPH vcq:verifiedIssuers {{ ?g vcq:verifiedIssuer <{issuer}> }}
            GRAPH ?g {{
                ?s bank:account <did:example:abcdefgh> ; bank:completeness bank:AllPayments ;
                   bank:periodStart ?start ; bank:periodEnd ?end .
            }}
            FILTER(?start <= "2026-06-01"^^xsd:date && ?end >= "2026-08-31"^^xsd:date)
            FILTER NOT EXISTS {{
                GRAPH ?g {{
                    ?s bank:payment ?q .
                    ?q bank:paymentStatus bank:Returned ; bank:paymentDate ?d .
                }}
                FILTER(?d >= "2026-06-01"^^xsd:date && ?d <= "2026-08-31"^^xsd:date)
            }}
        }}"#
    )
}

// The circuit paper harness's covering-clean and covering-returned bank records,
// signed here using the V6 fixture's Ed25519 key and proof configuration.
fn bank_record(index: usize, returned: bool) -> String {
    let vc = format!("urn:uuid:5b0e6c1a-2f3d-4e8b-9c7a-{index:012}");
    let record = format!("https://bank.example/records/{index}");
    let credentials = "https://www.w3.org/2018/credentials#";
    let rdf_type = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
    let issuer = fixture::PAYMENT_ISSUER;
    let mut document = format!(
        r#"<{vc}> <{rdf_type}> <{credentials}VerifiableCredential> .
<{vc}> <{credentials}issuer> <{issuer}> .
<{vc}> <{rdf_type}> <{BANK}PaymentRecordCredential> .
<{vc}> <{credentials}credentialSubject> <{record}> .
<{vc}> <{credentials}validFrom> "2026-09-01T00:00:00Z"^^<{XSD}dateTime> .
<{record}> <{BANK}account> <did:example:abcdefgh> .
<{record}> <{BANK}completeness> <{BANK}AllPayments> .
<{record}> <{BANK}periodStart> "2026-06-01"^^<{XSD}date> .
<{record}> <{BANK}periodEnd> "2026-08-31"^^<{XSD}date> .
"#
    );
    for (i, date) in ["2026-06-15", "2026-07-15", "2026-08-14"]
        .iter()
        .enumerate()
    {
        let payment = format!("https://bank.example/payments/{index}/{i}");
        let status = if returned && i == 2 {
            "Returned"
        } else {
            "Settled"
        };
        writeln!(
            document,
            r#"<{record}> <{BANK}payment> <{payment}> .
<{payment}> <{rdf_type}> <{BANK}Payment> .
<{payment}> <{BANK}paymentStatus> <{BANK}{status}> .
<{payment}> <{BANK}paymentDate> "{date}"^^<{XSD}date> ."#
        )
        .unwrap();
    }
    document
}

fn sign_bank_record(document: String, secret: [u8; 32]) -> SignedCredential {
    let proof_config = fixture::PAYMENT_PROOF.to_owned();
    let config_hash = Sha256::digest(proof_config.as_bytes());
    let document_hash = Sha256::digest(sparq_canon::canonicalize_nquads(&document).unwrap());
    let message = [config_hash.as_slice(), document_hash.as_slice()].concat();
    SignedCredential {
        document,
        proof_config,
        signature: SigningKey::from_bytes(&secret)
            .sign(&message)
            .to_bytes()
            .to_vec(),
    }
}

fn bank_key() -> [u8; 32] {
    // RFC 8032 TEST 1 public test material, matching the fixture's policy.
    fixture::hex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
}

fn bank_witness(query: impl Into<String>, credentials: Vec<SignedCredential>) -> auth::Witness {
    auth::Witness {
        request: auth::Request {
            version: auth::VERSION,
            query: query.into(),
            authority: DatasetAuthority::HolderDeclared,
            policy: fixture::payment_policy(),
            nonce: NONCE,
        },
        dataset: auth::PrivateCredentials {
            credentials,
            salt: fixture::SALT,
        },
    }
}

fn execute_and_compare(witness: &auth::Witness, label: &str) -> v3::CanonicalResult {
    let native = auth::evaluate_observed(witness, &mut |_| {}).expect("disclosed baseline");
    let guest: auth::Journal =
        accepted(&bytes(&words(witness)), embedded_authrdf_artifact(), label)
            .decode()
            .expect("V6 journal");
    auth::bind_journal(&guest, &witness.request).unwrap();
    assert_eq!(guest, native, "{label}: guest vs disclosed baseline");
    guest.result
}

type EvaluateFixture = fn(&auth::Witness, &str) -> v3::CanonicalResult;

fn check_scoped_q1(evaluate: EvaluateFixture) {
    let clean = sign_bank_record(bank_record(0, false), bank_key());
    let returned = sign_bank_record(bank_record(0, true), bank_key());
    let blank_record = sign_bank_record(
        bank_record(0, true).replace("<https://bank.example/records/0>", "_:record"),
        bank_key(),
    );
    for (label, credentials, expected) in [
        ("covering-clean", vec![clean.clone()], true),
        ("covering-returned", vec![returned.clone()], false),
        // Both records deliberately share the same subject and payment IRIs.
        // A return in another credential graph must leave the clean answer true.
        (
            "return in a different named graph",
            vec![clean.clone(), returned.clone()],
            true,
        ),
        ("return for a blank record node", vec![blank_record], false),
    ] {
        let query = scoped_q1();
        let mut witness = bank_witness(query, credentials);
        witness.request.authority = DatasetAuthority::VerifierAgreed {
            commitment: auth::dataset_commitment(&witness.dataset, &witness.request.policy)
                .unwrap(),
        };
        assert_eq!(
            evaluate(&witness, label),
            v3::CanonicalResult::Ask(expected)
        );
    }

    let query = format!("SELECT ?s WHERE {{ ?s <{BANK}completeness> <{BANK}AllPayments> }}");
    let witness = bank_witness(query, vec![clean, returned]);
    assert_eq!(
        evaluate(&witness, "duplicate claims collapse in the default graph"),
        v3::CanonicalResult::Select {
            variables: vec!["s".into()],
            order: RowOrder::Bag,
            rows: vec![vec![Some("<https://bank.example/records/0>".into())]],
        }
    );
}

fn check_named_graph_catalog(evaluate: EvaluateFixture) {
    let credentials = vec![
        sign_bank_record(
            format!(
                "{}<urn:s> <{VCQ}verifiedIssuers> <{VCQ}verifiedIssuers> .\n",
                bank_record(0, false)
            ),
            bank_key(),
        ),
        sign_bank_record(bank_record(1, true), bank_key()),
    ];
    let mut witness = bank_witness("SELECT ?g WHERE { GRAPH ?g {} }", credentials);
    let v3::CanonicalResult::Select {
        variables, rows, ..
    } = evaluate(&witness, "complete named graph catalog")
    else {
        panic!("expected SELECT");
    };
    assert_eq!(variables, ["g"]);
    assert_eq!(rows.len(), 3);
    let names: BTreeSet<_> = rows.iter().map(|row| row[0].as_deref().unwrap()).collect();
    assert_eq!(names.len(), 3);
    assert!(names.contains(format!("<{VCQ}verifiedIssuers>").as_str()));
    assert_eq!(
        names.iter().filter(|name| name.starts_with("_:")).count(),
        2
    );

    let issuer = fixture::PAYMENT_ISSUER;
    witness.request.query = format!(
        "SELECT ?g WHERE {{ GRAPH <{VCQ}verifiedIssuers> {{ ?g <{VCQ}verifiedIssuer> <{issuer}> }}
         GRAPH ?g {{ ?s <{BANK}account> <did:example:abcdefgh> }} }}"
    );
    let v3::CanonicalResult::Select { rows, .. } = evaluate(
        &witness,
        "issuer assertions join to the two credential graphs",
    ) else {
        panic!("expected SELECT");
    };
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0], rows[1]);

    witness.request.query = format!(
        "ASK {{ <urn:s> <{VCQ}verifiedIssuers> <{VCQ}verifiedIssuers>
         FILTER NOT EXISTS {{ ?g <{VCQ}verifiedIssuer> ?issuer }} }}"
    );
    assert_eq!(
        evaluate(&witness, "reserved graph IRI as a claim term"),
        v3::CanonicalResult::Ask(true)
    );
}

fn credential_document(index: usize) -> String {
    format!(
        "<urn:vc:{index}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
         <urn:vc:{index}> <https://www.w3.org/2018/credentials#issuer> <{}> .\n",
        fixture::PAYMENT_ISSUER,
    )
}

fn check_graph_columns(evaluate: EvaluateFixture) {
    let documents = [false, true]
        .into_iter()
        .enumerate()
        .map(|(index, matched)| {
            let mut document = credential_document(index);
            for i in 1..=3 {
                let subject = if matched { 0 } else { i };
                writeln!(document, "<urn:s:{subject}> <urn:p:{i}> <urn:o:{i}> .").unwrap();
            }
            document
        })
        .collect::<Vec<_>>();
    let digest =
        |document: &str| Sha256::digest(sparq_canon::canonicalize_nquads(document).unwrap());
    assert!(digest(&documents[0]) < digest(&documents[1]));
    let credentials = documents
        .into_iter()
        .map(|doc| sign_bank_record(doc, bank_key()))
        .collect();
    let pattern = "GRAPH ?g { ?s <urn:p:1> ?a ; <urn:p:2> ?b ; <urn:p:3> ?c }";
    let mut witness = bank_witness(format!("SELECT ?a ?b ?c {{ {pattern} }}"), credentials);
    assert_eq!(
        evaluate(&witness, "all three graph bindings"),
        v3::CanonicalResult::Select {
            variables: vec!["a".into(), "b".into(), "c".into()],
            order: RowOrder::Bag,
            rows: vec![vec![
                Some("<urn:o:1>".into()),
                Some("<urn:o:2>".into()),
                Some("<urn:o:3>".into())
            ]],
        },
    );
    witness.request.query = format!("ASK {{ {pattern} VALUES ?c {{ <urn:other> }} }}");
    assert_eq!(
        evaluate(&witness, "incompatible outer binding"),
        v3::CanonicalResult::Ask(false),
    );
}

fn sized_credential(index: usize, statements: usize) -> SignedCredential {
    let mut document = credential_document(index);
    for i in 2..statements {
        writeln!(document, "<urn:s:{index}> <urn:p> <urn:o:{i}> .").unwrap();
    }
    assert_eq!(document.lines().count(), statements);
    sign_bank_record(document, bank_key())
}

fn source_capacity_witnesses() -> (auth::Witness, auth::Witness) {
    let query = format!(
        "ASK {{ GRAPH <{VCQ}verifiedIssuers> {{ ?g <{VCQ}verifiedIssuer> <{}> }}
         GRAPH ?g {{ <urn:s:1> <urn:p> <urn:o:127> }} }}",
        fixture::PAYMENT_ISSUER,
    );
    let first = sized_credential(0, 128);
    let boundary = bank_witness(query.clone(), vec![first.clone(), sized_credential(1, 128)]);
    let over = bank_witness(
        query,
        vec![first, sized_credential(1, 127), sized_credential(2, 2)],
    );
    (boundary, over)
}

fn check_source_capacity(evaluate: EvaluateFixture) -> auth::Witness {
    let (boundary, over) = source_capacity_witnesses();
    assert_eq!(
        evaluate(&boundary, "256 signed statements"),
        v3::CanonicalResult::Ask(true)
    );
    assert_eq!(
        auth::evaluate(&over).unwrap_err().0,
        "authenticated credential total capacity",
    );
    over
}

fn check_signed_graph_refusals(check_guest: impl Fn(&auth::Witness, &str)) {
    let clean = bank_record(0, false);
    for (document, secret, reason) in [
        (
            clean.clone(),
            [7; 32],
            "Ed25519 signature verification failed",
        ),
        (
            format!(
                "{clean}<urn:s> <{VCQ}verifiedIssuer> <{}> .\n",
                fixture::PAYMENT_ISSUER
            ),
            bank_key(),
            "verifiedIssuer is reserved for the verifier",
        ),
        (
            format!("{clean}<urn:s> <urn:p> <urn:o> <{VCQ}verifiedIssuers> .\n"),
            bank_key(),
            "only the default graph is admitted",
        ),
    ] {
        let witness = bank_witness(scoped_q1(), vec![sign_bank_record(document, secret)]);
        assert_eq!(
            auth::evaluate_observed(&witness, &mut |_| {})
                .unwrap_err()
                .0,
            reason
        );
        check_guest(&witness, reason);
    }
}

fn check_default_payment_queries(evaluate: EvaluateFixture) {
    let bag = |variable: &str, values: &[&str]| v3::CanonicalResult::Select {
        variables: vec![variable.into()],
        order: RowOrder::Bag,
        rows: values
            .iter()
            .map(|value| vec![Some((*value).into())])
            .collect(),
    };
    let cases = [
        (
            include_str!("../../fixtures/paper/q1-ask-payment-returned.rq"),
            v3::CanonicalResult::Ask(false),
        ),
        (
            include_str!("../../fixtures/paper/q2-select-bag-amounts.rq"),
            bag(
                "amount",
                &[
                    "\"1250.00\"^^<http://www.w3.org/2001/XMLSchema#decimal>",
                    "\"1250.00\"^^<http://www.w3.org/2001/XMLSchema#decimal>",
                    "\"1310.50\"^^<http://www.w3.org/2001/XMLSchema#decimal>",
                ],
            ),
        ),
        (
            include_str!("../../fixtures/paper/q4-numeric-filter.rq"),
            bag("p", &["<https://bank.example/payments/2026-08>"]),
        ),
    ];
    for (query, expected) in cases {
        let witness = bank_witness(query, vec![fixture::payment_credential()]);
        assert_eq!(evaluate(&witness, query), expected);
    }
}

#[test]
fn disclosed_baseline_matches_the_authenticated_graph_fixtures() {
    let evaluate = |witness: &auth::Witness, label: &str| {
        auth::evaluate_observed(witness, &mut |_| {})
            .unwrap_or_else(|error| panic!("{label}: {error}"))
            .result
    };
    check_scoped_q1(evaluate);
    check_named_graph_catalog(evaluate);
    check_graph_columns(evaluate);
    check_default_payment_queries(evaluate);
    check_source_capacity(evaluate);
    check_signed_graph_refusals(|_, _| {});
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_keeps_all_graph_columns() {
    check_graph_columns(execute_and_compare);
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_uses_signed_source_capacity_for_named_graphs() {
    let over = check_source_capacity(execute_and_compare);
    rejected(
        &bytes(&words(&over)),
        embedded_authrdf_artifact(),
        AUTH_ABORT,
        "257 signed statements",
    );
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_evaluates_scoped_q1() {
    check_scoped_q1(execute_and_compare);
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_enumerates_the_credential_graphs_and_issuer_graph() {
    check_named_graph_catalog(execute_and_compare);
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_preserves_default_payment_query_answers() {
    check_default_payment_queries(execute_and_compare);
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_rejects_signed_input_that_cannot_supply_issuer_assertions() {
    positive_control();
    check_signed_graph_refusals(|witness, reason| {
        rejected(
            &bytes(&words(witness)),
            embedded_authrdf_artifact(),
            AUTH_ABORT,
            reason,
        );
    });
}

fn v3_witness() -> v3::Witness {
    v3::Witness {
        request: v3::Request {
            version: v3::VERSION,
            contract: ProofContract::ExactDataset,
            dialect: v3::Dialect::SparqSparql11GraphResultsV3,
            query: "ASK {}".into(),
            authority: DatasetAuthority::HolderDeclared,
            policy: v3::Policy::default(),
            nonce: NONCE,
        },
        dataset: v3::PrivateDataset {
            nquads: String::new(),
            named_graphs: vec![],
            salt: fixture::SALT,
        },
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_evaluates_the_published_vector_under_both_authorities() {
    fixture::check_published_vector();
    let cases = [
        (fixture::SELECT_BAG, Expect::Bag),
        (fixture::ASK_ISSUER, Expect::Ask(true)),
        (fixture::ASK_OTHER_ISSUER, Expect::Ask(false)),
        (fixture::CONSTRUCT, Expect::Graph),
    ];
    for authority in [agreed(fixture::SALT), DatasetAuthority::HolderDeclared] {
        for (query, expect) in cases {
            let witness = fixture::witness(query, authority.clone(), NONCE);
            let native = auth::evaluate(&witness).expect("native oracle");
            let label = format!("{query} / {authority:?}");
            let journal: auth::Journal = accepted(
                &bytes(&words(&witness)),
                embedded_authrdf_artifact(),
                &label,
            )
            .decode()
            .expect("V6 journal");
            auth::bind_journal(&journal, &witness.request).unwrap();
            assert_eq!(journal, native, "{label}: guest vs native model");
            assert_eq!(journal.result, expect.result(), "{label}: hand-defined result");
            assert_eq!(journal.dataset_commitment, fixture::anchor(fixture::SALT));
        }
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_rejects_forged_spliced_and_unauthorized_credentials() {
    positive_control();
    let holder = DatasetAuthority::HolderDeclared;
    let base = || fixture::witness(fixture::ASK_ISSUER, holder.clone(), NONCE);
    let with_credential = |edit: &dyn Fn(&mut SignedCredential)| {
        let mut witness = base();
        edit(&mut witness.dataset.credentials[0]);
        witness
    };
    let proof_line = |line: &str| {
        with_credential(&|credential| credential.proof_config.push_str(line))
    };
    let mut cases = vec![
        (
            "forged_signature",
            with_credential(&|credential| credential.signature[0] ^= 1),
        ),
        (
            "short_signature",
            with_credential(&|credential| {
                credential.signature.pop();
            }),
        ),
        (
            "spliced_document_literal",
            with_credential(&|credential| {
                credential.document = credential
                    .document
                    .replace("The School of Examples", "The School of Exampled");
            }),
        ),
        (
            "spliced_document_statement",
            with_credential(&|credential| {
                credential
                    .document
                    .push_str("<did:example:abcdefgh> <https://schema.org/name> \"Mallory\" .\n");
            }),
        ),
        (
            "spliced_proof_created",
            with_credential(&|credential| {
                credential.proof_config = credential.proof_config.replace("23:36:38Z", "23:36:39Z");
            }),
        ),
        (
            "unsupported_option_challenge",
            proof_line("_:c14n0 <https://w3id.org/security#challenge> \"abc\" .\n"),
        ),
        (
            "unsupported_option_previous_proof",
            proof_line("_:c14n0 <https://w3id.org/security#previousProof> <urn:proof:1> .\n"),
        ),
        (
            "embedded_proof_value",
            proof_line("_:c14n0 <https://w3id.org/security#proofValue> \"z1\" .\n"),
        ),
    ];
    // Verifier-side table changes: the genuine credential no longer matches it.
    let mut other_issuer = base();
    other_issuer.request.policy.authorization[0].issuer = fixture::OTHER_ISSUER.into();
    cases.push(("issuer_mismatch", other_issuer));
    let mut other_method = base();
    other_method.request.policy.authorization[0].verification_method = fixture::OTHER_VM.into();
    cases.push(("verification_method_mismatch", other_method));
    let mut rekeyed = base();
    rekeyed.request.policy.authorization[0].public_key =
        fixture::hex::<32>(fixture::RFC8032_TEST1_PUBLIC_KEY).to_vec();
    cases.push(("other_authorized_key", rekeyed));
    // Anchors and blinding.
    let mut wrong_anchor = base();
    wrong_anchor.request.authority = DatasetAuthority::VerifierAgreed {
        commitment: [42; 32],
    };
    cases.push(("wrong_agreed_anchor", wrong_anchor));
    let mut other_salt = base();
    other_salt.request.authority = agreed(fixture::OTHER_SALT);
    cases.push(("anchor_under_other_salt", other_salt));
    let mut unblinded = base();
    unblinded.dataset.salt = [0; 32];
    cases.push(("zero_salt", unblinded));
    let mut empty = base();
    empty.dataset.credentials.clear();
    cases.push(("no_credentials", empty));
    let mut duplicated = base();
    duplicated.dataset.credentials.push(fixture::credential());
    cases.push(("duplicate_credential", duplicated));
    // Typed V6 layout carrying the V3 version word.
    let mut earlier = base();
    earlier.request.version = v3::VERSION;
    cases.push(("v3_version_in_v6_layout", earlier));

    for (label, witness) in cases {
        assert!(auth::evaluate(&witness).is_err(), "{label}: native model agrees");
        rejected(
            &bytes(&words(&witness)),
            embedded_authrdf_artifact(),
            AUTH_ABORT,
            label,
        );
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_rejects_noncanonical_and_foreign_wire_forms() {
    positive_control();
    let witness = fixture::witness(fixture::ASK_ISSUER, agreed(fixture::SALT), NONCE);
    let original = words(&witness);
    // Pin the SDK layout each corruption relies on, so none is a no-op.
    assert_eq!(original[0], auth::VERSION, "the version is the first word");
    let query = witness.request.query.as_bytes();
    assert_eq!(original[1] as usize, query.len(), "the query length follows");
    let padded_words = query.len().div_ceil(4);
    let mut padded = query.to_vec();
    padded.resize(4 * padded_words, 0);
    assert_eq!(
        bytes(&original[2..2 + padded_words]),
        padded,
        "the query is packed little-endian with zero padding"
    );
    assert_ne!(query.len() % 4, 0, "the padding control needs a padded query");
    // The salt is the final field, one word per byte.
    assert_eq!(
        original[original.len() - 32..],
        fixture::SALT.map(u32::from),
        "the salt is the final 32 words"
    );
    assert!(4 * original.len() < auth::MAX_WITNESS_BYTES);

    let mut invalid: Vec<(String, Vec<u8>)> = Vec::new();
    for version in [1, 2, 3, 4, 5, 7] {
        let mut changed = original.clone();
        changed[0] = version;
        invalid.push((format!("version_word_{version}"), bytes(&changed)));
    }
    let mut trailing = original.clone();
    trailing.push(0);
    invalid.push(("trailing_word".into(), bytes(&trailing)));
    // A salt word above 255 is a narrowing alias of the same byte.
    let mut narrowing = original.clone();
    *narrowing.last_mut().unwrap() |= 0x100;
    invalid.push(("narrowing_alias".into(), bytes(&narrowing)));
    // The top byte of the last query word is padding (asserted above).
    let mut padding = original.clone();
    padding[1 + padded_words] |= 0xff << 24;
    invalid.push(("nonzero_string_padding".into(), bytes(&padding)));
    let mut truncated = bytes(&original);
    truncated.truncate(truncated.len() - 4);
    invalid.push(("truncated".into(), truncated));
    // One word past the raw bound; the guest must refuse it before decoding.
    let mut oversized = bytes(&original);
    oversized.resize(auth::MAX_WITNESS_BYTES + 4, 0);
    invalid.push(("oversized".into(), oversized));
    for short in [Vec::new(), vec![5], vec![5, 0, 0], vec![5, 0, 0, 0, 0]] {
        invalid.push((format!("unframed_{}_bytes", short.len()), short));
    }
    // A complete, valid V3 witness is not a V6 input.
    invalid.push(("v3_witness".into(), bytes(&words(&v3_witness()))));

    for (label, input) in invalid {
        rejected(&input, embedded_authrdf_artifact(), AUTH_ABORT, &label);
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_exact_guest_rejects_v6_input_and_still_accepts_v3() {
    // The exact guest is unchanged: V3 still executes, and V6 is not one of its versions.
    let journal: v3::Journal = accepted(
        &bytes(&words(&v3_witness())),
        embedded_artifact(),
        "exact guest V3 control",
    )
    .decode()
    .expect("V3 journal");
    assert_eq!(journal.result, v3::CanonicalResult::Ask(true));
    for authority in [agreed(fixture::SALT), DatasetAuthority::HolderDeclared] {
        let witness = fixture::witness(fixture::ASK_ISSUER, authority, NONCE);
        rejected(
            &bytes(&words(&witness)),
            embedded_artifact(),
            EXACT_ABORT,
            "v6_witness_in_exact_guest",
        );
    }
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_binds_open_signing_keys() {
    use sha2::{Digest, Sha256};
    use sparq_proved_evaluator::authenticated_rdf::OpenIssuerRequest;

    let mut witness = fixture::witness(fixture::ASK_ISSUER, DatasetAuthority::HolderDeclared, NONCE);
    let signature = std::mem::take(&mut witness.dataset.credentials[0].signature);
    // An agreed commitment covers the signature mode as well as the key table.
    witness.request.policy.signature_mode = auth::SignatureMode::Revealed;
    let commitment = auth::dataset_commitment(&witness.dataset, &witness.request.policy).unwrap();
    let disclosed = witness.request.policy.authorization.clone();
    let request = OpenIssuerRequest {
        query: witness.request.query.clone(),
        authority: DatasetAuthority::VerifierAgreed { commitment },
        evaluation: witness.request.policy.evaluation.clone(),
        cryptosuite: witness.request.policy.cryptosuite,
        nonce: NONCE,
    };
    witness.request = request.guest_request(&disclosed).unwrap();
    let native = auth::evaluate(&witness).unwrap();
    let journal: auth::Journal = accepted(
        &bytes(&words(&witness)),
        embedded_authrdf_artifact(),
        "open issuers",
    )
    .decode()
    .expect("V6 journal");
    assert_eq!(journal, native);
    let expected = request.guest_request(&disclosed).unwrap();
    auth::bind_journal(&journal, &expected).unwrap();
    assert_eq!(journal.result, Expect::Ask(true).result());
    assert!(auth::check_revealed_signatures(&journal, &expected, &[]).is_err());
    auth::check_revealed_signatures(&journal, &expected, &[signature]).unwrap();
    let mut changed = disclosed;
    changed[0].verification_method = fixture::OTHER_VM.into();
    assert!(auth::bind_journal(&journal, &request.guest_request(&changed).unwrap()).is_err());

    // Check the revealed message itself against independently escaped N-Quads.
    witness.request.authority = DatasetAuthority::HolderDeclared;
    witness.dataset.credentials[0]
        .document
        .push_str("_:x <urn:p> \"\u{fffe}\u{ffff}\" .\n");
    let canonical = format!(
        "{}_:c14n0 <urn:p> \"\\uFFFE\\uFFFF\" .\n",
        fixture::W3C_DOCUMENT
    );
    let expected = [
        Sha256::digest(fixture::W3C_PROOF),
        Sha256::digest(canonical),
    ]
    .concat();
    let journal: auth::Journal = accepted(
        &bytes(&words(&witness)),
        embedded_authrdf_artifact(),
        "Appendix A",
    )
    .decode()
    .unwrap();
    assert_eq!(journal.signed_messages[0].message, expected);
    assert_eq!(journal, auth::evaluate(&witness).unwrap());
}

#[test]
#[ignore = "actual guest execution: needs a real RISC0_SERVER_PATH; creates no receipt"]
fn actual_authrdf_guest_checks_p256_inside_the_image() {
    let mut witness = fixture::p256_witness(NONCE);
    let artifact = embedded_authrdf_artifact();
    let journal: auth::Journal = accepted(&bytes(&words(&witness)), artifact, "P-256")
        .decode()
        .unwrap();
    assert_eq!(journal, auth::evaluate(&witness).unwrap());
    assert_eq!(journal.result, Expect::Ask(true).result());
    assert!(journal.signed_messages.is_empty());
    for (label, bytes_for_key) in fixture::other_p256_encodings() {
        let mut changed = witness.clone();
        changed.request.policy.authorization[0].public_key = bytes_for_key;
        rejected(&bytes(&words(&changed)), artifact, AUTH_ABORT, label);
    }
    let mut altered = witness.clone();
    altered.dataset.credentials[0].document = fixture::W3C_DOCUMENT.replace("School", "College");
    let mut forged = witness.clone();
    forged.dataset.credentials[0].signature[0] ^= 1;
    witness.request.policy.authorization[0].public_key[0] ^= 1;
    for (label, bad) in [
        ("document", altered),
        ("signature", forged),
        ("key", witness),
    ] {
        rejected(&bytes(&words(&bad)), artifact, AUTH_ABORT, label);
    }
}
