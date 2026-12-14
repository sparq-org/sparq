// zkp-14.5: native V6 host API gates over the published W3C vector.
// Rust guideline compliant 2026-02-21
//! Compiled only with `--features authenticated-rdf` and run by default with it.
//!
//! These gates create no proof and use no executor or `r0vm`. The only receipt
//! they build is a FAKE one, which must be rejected before any nonce use. Direct
//! guest execution is in `actual_authenticated_rdf.rs` and genuine receipts are
//! in `authenticated_rdf_genuine.rs`; both are ignored drivers. Every nonce store
//! here is an in-memory test double, never a production store.
//!
//! They still link the embedded V6 artifact, so they need the feature's guest build.
#![cfg(feature = "authenticated-rdf")]

#[path = "support/authenticated_rdf.rs"]
mod fixture;

use fixture::{CountingNonces, Expect};
use sparq_proved_evaluator::authenticated_rdf::{
    check_query_profile, prove_with_artifact, verify_revealed_with_artifact, verify_with_artifact,
};
use sparq_proved_evaluator::{
    AcceptedGuest, ArtifactPin, Error, embedded_artifact, embedded_authrdf_artifact,
    embedded_authrdf_pin, embedded_pin,
};
use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, Provenance};
use sparq_proved_evaluator_model::{DatasetAuthority, v3};
use std::path::Path;

const NONCE: [u8; 32] = [0x3c; 32];

fn auth_guest() -> AcceptedGuest {
    AcceptedGuest::from_artifact(
        embedded_authrdf_artifact().to_vec(),
        &embedded_authrdf_pin(),
    )
    .expect("embedded V6 guest matches its own pin")
}

fn agreed() -> DatasetAuthority {
    DatasetAuthority::VerifierAgreed {
        commitment: fixture::anchor(fixture::SALT),
    }
}

#[test]
fn fixture_is_the_published_vector_and_the_native_oracle_matches_expectations() {
    fixture::check_published_vector();
    let cases = [
        (fixture::SELECT_BAG, Expect::Bag),
        (fixture::ASK_ISSUER, Expect::Ask(true)),
        (fixture::ASK_OTHER_ISSUER, Expect::Ask(false)),
        (fixture::CONSTRUCT, Expect::Graph),
    ];
    for (authority, provenance) in [
        (agreed(), Provenance::VerifierAgreedAuthenticated),
        (DatasetAuthority::HolderDeclared, Provenance::HolderSelectedAuthenticated),
    ] {
        for (query, expect) in cases {
            let witness = fixture::witness(query, authority.clone(), NONCE);
            let journal = auth::evaluate(&witness).expect("native oracle");
            auth::bind_journal(&journal, &witness.request).unwrap();
            assert_eq!(journal.result, expect.result(), "{query}");
            assert_eq!(journal.provenance, provenance);
            assert_eq!(journal.dataset_commitment, fixture::anchor(fixture::SALT));
        }
    }
}

#[test]
fn published_witness_encoding_stays_below_the_guest_input_bound() {
    for query in [fixture::SELECT_BAG, fixture::CONSTRUCT] {
        let witness = fixture::witness(query, agreed(), NONCE);
        let words = risc0_zkvm::serde::to_vec(&witness).expect("typed witness encoding");
        assert_eq!(words[0], auth::VERSION, "the version is the first word");
        assert!(4 * words.len() < auth::MAX_WITNESS_BYTES, "{query}");
    }
}

#[test]
fn separate_guest_pins_are_distinct_and_checked_independently() {
    let (exact, authrdf) = (embedded_pin(), embedded_authrdf_pin());
    assert_ne!(exact.sha256, authrdf.sha256, "distinct artifacts");
    assert_ne!(exact.image_id, authrdf.image_id, "distinct image IDs");
    assert_eq!(auth_guest().image_id(), authrdf.image_id);

    let digest = Error("independent guest artifact digest rejected");
    let swapped = [
        AcceptedGuest::from_artifact(embedded_artifact().to_vec(), &authrdf),
        AcceptedGuest::from_artifact(embedded_authrdf_artifact().to_vec(), &exact),
    ];
    for result in swapped {
        assert_eq!(result.unwrap_err(), digest);
    }
    let wrong_identity = ArtifactPin {
        sha256: authrdf.sha256,
        image_id: exact.image_id,
    };
    assert_eq!(
        AcceptedGuest::from_artifact(embedded_authrdf_artifact().to_vec(), &wrong_identity)
            .unwrap_err(),
        Error("independent guest artifact identity rejected")
    );
}

#[test]
fn prove_rejects_invalid_requests_and_credentials_before_any_executor() {
    // Never executed: each case must fail before the executable is used. The
    // guest enforces the same checks itself; see `actual_authenticated_rdf.rs`.
    let absent = Path::new("/nonexistent/sparq-authrdf-host-test/r0vm");
    let guest = auth_guest();
    let mut earlier = fixture::witness(fixture::ASK_ISSUER, agreed(), NONCE);
    earlier.request.version = v3::VERSION;
    let mut zero_nonce = fixture::witness(fixture::ASK_ISSUER, agreed(), NONCE);
    zero_nonce.request.nonce = [0; 32];
    let mut forged = fixture::witness(fixture::ASK_ISSUER, DatasetAuthority::HolderDeclared, NONCE);
    forged.dataset.credentials[0].signature[0] ^= 1;
    let mut unauthorized =
        fixture::witness(fixture::ASK_ISSUER, DatasetAuthority::HolderDeclared, NONCE);
    unauthorized.request.policy.authorization[0].issuer = fixture::OTHER_ISSUER.into();
    let cases = [
        (earlier, "unsupported authenticated RDF version"),
        (zero_nonce, "invalid V6 proof request"),
        (forged, "V6 private credentials rejected"),
        (unauthorized, "V6 private credentials rejected"),
    ];
    for (witness, expected) in cases {
        assert_eq!(
            prove_with_artifact(&witness, absent, &guest).unwrap_err(),
            Error(expected)
        );
    }
}

#[test]
fn describe_and_dataset_clauses_are_rejected_by_the_host_before_proving_and_verifying() {
    // The host rejects these queries before the executable, receipt or nonce store is used.
    let absent = Path::new("/nonexistent/sparq-authrdf-host-test/r0vm");
    let guest = auth_guest();
    let cases = [
        (
            "DESCRIBE ?s WHERE { ?s ?p ?o }",
            "DESCRIBE is outside the V6 query profile",
        ),
        (
            "SELECT ?s FROM <urn:example:g> WHERE { ?s ?p ?o }",
            "FROM and FROM NAMED are outside the V6 query profile",
        ),
        (
            "ASK FROM NAMED <urn:example:g> { ?s ?p ?o }",
            "FROM and FROM NAMED are outside the V6 query profile",
        ),
    ];
    for (query, error) in cases {
        let witness = fixture::witness(query, DatasetAuthority::HolderDeclared, NONCE);
        assert!(auth::evaluate(&witness).is_err());
        assert_eq!(check_query_profile(&witness.request).unwrap_err(), Error(error));
        assert_eq!(prove_with_artifact(&witness, absent, &guest).unwrap_err(), Error(error));
        let fake = fixture::fake_receipt(guest.image_id(), vec![]);
        let mut nonces = CountingNonces::default();
        assert_eq!(
            verify_with_artifact(&fake, &witness.request, &mut nonces, &guest).unwrap_err(),
            Error(error)
        );
        assert_eq!(nonces.calls, 0, "{query}: the nonce store was reached");
    }
    let select = fixture::witness("SELECT ?s WHERE { ?s ?p ?o }", agreed(), NONCE);
    assert_eq!(check_query_profile(&select.request), Ok(()));
}

#[test]
fn verification_failures_never_consume_the_nonce() {
    let guest = auth_guest();
    let witness = fixture::witness(fixture::ASK_ISSUER, agreed(), NONCE);
    let journal = auth::evaluate(&witness).expect("native oracle");
    let bytes: Vec<u8> = risc0_zkvm::serde::to_vec(&journal)
        .unwrap()
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    // Claims the accepted image ID and a journal the relation would produce.
    let fake = fixture::fake_receipt(guest.image_id(), bytes);
    let mut earlier = witness.request.clone();
    earlier.version = v3::VERSION;
    let cases = [
        (
            &witness.request,
            CountingNonces::default(),
            "only succinct receipts are accepted",
        ),
        (
            &witness.request,
            CountingNonces::broken(),
            "only succinct receipts are accepted",
        ),
        (
            &earlier,
            CountingNonces::default(),
            "unsupported authenticated RDF version",
        ),
    ];
    for (expected, mut nonces, error) in cases {
        assert_eq!(
            verify_with_artifact(&fake, expected, &mut nonces, &guest).unwrap_err(),
            Error(error)
        );
        assert_eq!(nonces.calls, 0, "{error}: the nonce store was reached");
    }
}

/// The published vector in revealed mode: the witness carries no signature and
/// the verifier checks the W3C signature over the journal's signed message.
fn revealed_witness() -> auth::Witness {
    let mut witness = fixture::witness(fixture::ASK_ISSUER, DatasetAuthority::HolderDeclared, NONCE);
    witness.request.policy = fixture::policy().with_signature_mode(auth::SignatureMode::Revealed);
    witness.dataset.credentials[0].signature.clear();
    witness
}

#[test]
fn revealed_mode_reveals_the_published_signed_message_and_checks_it_outside_the_proof() {
    let witness = revealed_witness();
    let journal = auth::evaluate(&witness).expect("native oracle");
    assert_eq!(journal.result, Expect::Ask(true).result());
    let [entry] = journal.signed_messages.as_slice() else { panic!("one credential") };
    assert_eq!(entry.verification_method, fixture::W3C_VM);
    let expected: Vec<u8> = [
        fixture::hex::<32>(fixture::W3C_PROOF_SHA256),
        fixture::hex::<32>(fixture::W3C_DOCUMENT_SHA256),
    ]
    .concat();
    assert_eq!(entry.message, expected);
    let signature = fixture::hex::<64>(fixture::W3C_SIGNATURE).to_vec();
    auth::check_revealed_signatures(&journal, &witness.request, std::slice::from_ref(&signature)).unwrap();

    let guest = auth_guest();
    let bytes: Vec<u8> = risc0_zkvm::serde::to_vec(&journal)
        .unwrap()
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let fake = fixture::fake_receipt(guest.image_id(), bytes);
    let hidden = fixture::request(fixture::ASK_ISSUER, DatasetAuthority::HolderDeclared, NONCE);
    let mut nonces = CountingNonces::default();
    // Each entry point refuses the other mode, and a fake receipt fails first.
    assert_eq!(
        verify_with_artifact(&fake, &witness.request, &mut nonces, &guest).unwrap_err(),
        Error("revealed-mode V6 requests use verify_revealed_with_artifact")
    );
    assert_eq!(
        verify_revealed_with_artifact(&fake, &hidden, std::slice::from_ref(&signature), &mut nonces, &guest)
            .unwrap_err(),
        Error("hidden-mode V6 requests use verify_with_artifact")
    );
    assert_eq!(
        verify_revealed_with_artifact(&fake, &witness.request, &[signature], &mut nonces, &guest)
            .unwrap_err(),
        Error("only succinct receipts are accepted")
    );
    assert_eq!(nonces.calls, 0);
}

/// The paper's Q1–Q5 over the payment credential, under both suites and modes.
#[test]
fn paper_queries_run_on_the_payment_credential_under_both_suites() {
    use sparq_proved_evaluator_model::merkle_suite;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/paper");
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".rq"))
        .collect();
    names.sort();
    assert_eq!(names.len(), 5);
    // RFC 8032 section 7.1 TEST 1 secret key; public test material.
    let key = ed25519_dalek::SigningKey::from_bytes(&fixture::hex(
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
    ));
    let eddsa = fixture::payment_credential();
    let merkle_config = fixture::PAYMENT_PROOF.replace("\"eddsa-rdfc-2022\"", "\"eddsa-sha256-merkle-2026\"");
    let merkle = merkle_suite::issue(fixture::PAYMENT_DOCUMENT, &merkle_config, &key, [0x5c; 32]).unwrap();
    let suites = [(auth::Cryptosuite::EddsaRdfc2022, eddsa), (auth::Cryptosuite::EddsaSha256Merkle2026, merkle)];
    let expected = ["false", "1250.00", "1250.00", "2026-08", "2026-07"];
    for (name, needle) in names.iter().zip(expected) {
        let query = std::fs::read_to_string(dir.join(name)).unwrap();
        let mut results = Vec::new();
        for (suite, credential) in &suites {
            for mode in [auth::SignatureMode::Hidden, auth::SignatureMode::Revealed] {
                let mut credential = credential.clone();
                if mode == auth::SignatureMode::Revealed {
                    credential.signature.drain(..64);
                }
                let witness = auth::Witness {
                    request: auth::Request {
                        version: auth::VERSION,
                        query: query.clone(),
                        authority: DatasetAuthority::HolderDeclared,
                        policy: fixture::payment_policy().with_cryptosuite(*suite).with_signature_mode(mode),
                        nonce: NONCE,
                    },
                    dataset: fixture::credentials(vec![credential], fixture::SALT),
                };
                let journal = auth::evaluate(&witness).unwrap_or_else(|e| panic!("{name} {suite:?} {mode:?}: {e:?}"));
                results.push(journal.result);
            }
        }
        assert!(results.windows(2).all(|pair| pair[0] == pair[1]), "{name}");
        let shown = format!("{:?}", results[0]);
        assert!(shown.contains(needle) || (needle == "false" && shown.contains("false")), "{name}: {shown}");
    }
}

#[test]
fn p256_policy_requires_a_compressed_key_and_hidden_signatures() {
    let witness = fixture::p256_witness(NONCE);
    let journal = auth::evaluate(&witness).unwrap();
    assert_eq!(journal.result, Expect::Ask(true).result());
    assert!(journal.signed_messages.is_empty());
    let mut revealed = witness.clone();
    revealed.request.policy.signature_mode = auth::SignatureMode::Revealed;
    revealed.dataset.credentials[0].signature.clear();
    let mode_error = sparq_proved_evaluator_model::Rejected("P-256 requires hidden signature mode");
    assert_eq!(
        auth::validate_request(&revealed.request),
        Err(mode_error.clone())
    );
    assert_eq!(auth::evaluate(&revealed).unwrap_err(), mode_error);

    for (label, bytes) in fixture::other_p256_encodings() {
        let mut changed = witness.clone();
        changed.request.policy.authorization[0].public_key = bytes;
        assert_eq!(
            auth::validate_request(&changed.request),
            Err(sparq_proved_evaluator_model::Rejected(
                "P-256 key must be compressed SEC1"
            )),
            "{label}"
        );
        assert!(auth::dataset_commitment(&changed.dataset, &changed.request.policy).is_err());
    }
    let mut changed = witness.clone();
    changed.request.policy.authorization[0].public_key[0] ^= 1;
    assert!(auth::evaluate(&changed).is_err());
    let mut changed = witness;
    changed.dataset.credentials[0].signature.push(0);
    assert!(auth::evaluate(&changed).is_err());
}

#[test]
fn p256_credential_graph_joins_only_its_verified_issuer() {
    let mut witness = fixture::p256_witness(NONCE);
    for (issuer, expected) in [(fixture::W3C_ISSUER, true), (fixture::OTHER_ISSUER, false)] {
        witness.request.query = format!(
            "PREFIX vcq: <https://w3id.org/sparq/vcq#>
             ASK {{ GRAPH vcq:verifiedIssuers {{ ?g vcq:verifiedIssuer <{issuer}> }}
                   GRAPH ?g {{ ?c <https://schema.org/name> \"Alumni Credential\" }} }}"
        );
        check_query_profile(&witness.request).unwrap();
        let journal = auth::evaluate(&witness).unwrap();
        assert_eq!(journal.result, Expect::Ask(expected).result());
        auth::bind_journal(&journal, &witness.request).unwrap();
    }
}
