#![cfg(feature = "authenticated-rdf")]
#[path = "support/issuance.rs"]
mod issuance;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::json;
use sparq_proved_evaluator_model::{
    authenticated_rdf::{self as auth, Cryptosuite, sd},
    v3::CanonicalResult,
};

#[test]
fn compact_es256_and_w3c_base_proofs_authenticate_the_queried_graph() {
    for witness in issuance::cases() {
        let journal = auth::evaluate(&witness).unwrap();
        assert_eq!(journal.result, CanonicalResult::Ask(true));
        assert!(journal.signed_messages.is_empty());
        assert_eq!(
            journal.cryptosuite,
            witness.request.policy.cryptosuite.name()
        );
        for changed in issuance::controls(&witness) {
            assert!(auth::evaluate(&changed).is_err(), "{}", journal.cryptosuite);
        }
        let mut detached = witness;
        detached.request.policy.signature_mode = auth::SignatureMode::Revealed;
        assert!(auth::validate_request(&detached.request).is_err());
    }
}

fn import(witness: &auth::Witness) -> Result<auth::SignedCredential, String> {
    let c = &witness.dataset.credentials[0];
    let compact = format!(
        "{}.{}.{}",
        c.proof_config,
        c.document,
        B64.encode(&c.signature)
    );
    auth::verify_vc_jwt(&compact, &witness.request.policy)
}

#[test]
fn signed_expiry_is_a_queryable_utc_datetime() {
    for (claims, expected) in [
        (json!({"iat": 1_893_456_000}), false),
        (json!({"exp": 1_893_455_999}), false),
        (json!({"exp": 1_893_456_000}), true),
        (
            json!({"exp": 1_893_456_000, "validUntil": "2029-12-31T19:00:00.00-05:00"}),
            true,
        ),
    ] {
        let mut w = issuance::compact("vc+jwt", claims);
        w.dataset.credentials[0] = import(&w).unwrap();
        w.request.query = issuance::EXPIRY_QUERY.into();
        assert_eq!(
            auth::evaluate(&w).unwrap().result,
            CanonicalResult::Ask(expected)
        );
        if expected {
            let (_, graphs) =
                auth::disclosed_documents(&w.dataset, &w.request.policy, &w.request.nonce).unwrap();
            let ends: Vec<_> = graphs[0]
                .iter()
                .filter(|q| {
                    q.predicate.as_str() == "https://www.w3.org/2018/credentials#validUntil"
                })
                .map(|q| q.object.to_string())
                .collect();
            assert_eq!(
                ends,
                [r#""2030-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime>"#]
            );
        }
    }
}

#[test]
fn conflicting_expiry_is_refused_on_import_and_private_evaluation() {
    for claims in [
        json!({"exp": 0, "validUntil": "1970-01-01T00:00:01Z"}),
        json!({"exp": 0, "validUntil": "1970-01-01T00:00:00.0000000000000000001Z"}),
        json!({"exp": 0, "validUntil": "1970-01-01T00:00:00"}),
        json!({
            "exp": 0, "validUntil": "1970-01-01T00:00:00Z",
            "https://www.w3.org/2018/credentials#validUntil": {
                "@type": "http://www.w3.org/2001/XMLSchema#dateTime",
                "@value": "1970-01-02T00:00:00Z"
            }
        }),
    ] {
        let w = issuance::compact("vc+jwt", claims);
        assert_eq!(
            import(&w).unwrap_err(),
            "vc+jwt exp and validUntil must denote the same instant"
        );
        assert!(auth::evaluate(&w).is_err());
    }
}

#[test]
fn compact_profile_requires_short_typ_and_integer_dates() {
    let full_type = issuance::compact("application/vc+jwt", json!({}));
    assert!(import(&full_type).is_err());
    assert!(auth::evaluate(&full_type).is_err());
    for claims in [
        json!({"exp": "0"}),
        json!({"iat": "0"}),
        json!({"exp": 0.5}),
    ] {
        assert!(import(&issuance::compact("vc+jwt", claims)).is_err());
    }
}

#[test]
fn mapped_expiry_counts_toward_the_document_limit() {
    let values: Vec<_> = (0..124).collect();
    let full = issuance::compact("vc+jwt", json!({"urn:p": values}));
    import(&full).unwrap();
    let extra = issuance::compact("vc+jwt", json!({"urn:p": values, "exp": 0}));
    assert_eq!(
        import(&extra).unwrap_err(),
        "vc+jwt expiry exceeds document statement capacity"
    );
}

#[test]
fn expanded_statement_limit_counts_all_compact_credentials() {
    // Each compact segment is one line. Four fixed edges plus 60 values
    // per credential give 256 quads. A single expiry pushes it over the cap.
    let values: Vec<_> = (0..60).collect();
    let mut w = issuance::compact("vc+jwt", json!({"id": "urn:c:0", "urn:p": values}));
    for i in 1..4 {
        let other = issuance::compact(
            "vc+jwt",
            json!({"id": format!("urn:c:{i}"), "urn:p": values}),
        );
        w.dataset.credentials.extend(other.dataset.credentials);
    }
    let (_, graphs) =
        auth::disclosed_documents(&w.dataset, &w.request.policy, &w.request.nonce).unwrap();
    assert_eq!(graphs.iter().map(Vec::len).sum::<usize>(), 256);
    let extra = issuance::compact(
        "vc+jwt",
        json!({"id": "urn:c:0", "urn:p": values, "exp": 0}),
    );
    w.dataset.credentials[0] = import(&extra).unwrap();
    auth::check_rdf_sizes(&w.dataset.credentials).unwrap();
    assert_eq!(
        auth::evaluate(&w).unwrap_err().0,
        "expanded document statement capacity"
    );
}

#[test]
fn ecdsa_sd_rejects_two_views_of_one_base_credential() {
    let mut w = issuance::cases()
        .into_iter()
        .find(|w| w.request.policy.cryptosuite == Cryptosuite::EcdsaSd2023)
        .unwrap();
    let full = auth::evaluate(&w).unwrap();
    let original = w.dataset.credentials[0].clone();
    let reduced = &mut w.dataset.credentials[0];
    // In the W3C employment vector lprNumber is last in HMAC order.
    // Removing it preserves the canonical blank node labels.
    let (prefix, last) = original.document.trim_end().rsplit_once('\n').unwrap();
    assert!(last.contains("#lprNumber>"));
    reduced.document = format!("{prefix}\n");
    let mut parts = sd::components(&original.signature, sd::ECDSA_BASE).unwrap();
    parts[3].as_array_mut().unwrap().pop().unwrap();
    reduced.signature = sd::ECDSA_BASE.to_vec();
    ciborium::ser::into_writer(&parts, &mut reduced.signature).unwrap();
    let partial = auth::evaluate(&w).unwrap();
    assert_ne!(full.dataset_commitment, partial.dataset_commitment);
    w.dataset.credentials.push(original);
    assert_eq!(
        auth::evaluate(&w).unwrap_err().0,
        "duplicate authenticated credential document"
    );
}

#[test]
fn private_base_proofs_report_the_mandatory_pointer_profile() {
    for mut w in issuance::cases() {
        let tag = match w.request.policy.cryptosuite {
            Cryptosuite::EcdsaSd2023 => sd::ECDSA_BASE,
            Cryptosuite::Bbs2023 => sd::BBS_BASE,
            _ => continue,
        };
        let proof = &mut w.dataset.credentials[0].signature;
        let mut parts = sd::components(proof, tag).unwrap();
        parts[4] = ciborium::Value::Array(vec!["/issuer".into(), "/credentialSubject".into()]);
        *proof = tag.to_vec();
        ciborium::ser::into_writer(&parts, proof).unwrap();
        assert_eq!(
            auth::evaluate(&w).unwrap_err().0,
            r#"selective disclosure base proofs require mandatoryPointers == ["/issuer"]"#
        );
    }
}

#[test]
fn larger_wire_limit_is_reserved_for_selective_suites() {
    use Cryptosuite::*;
    for suite in [
        EddsaRdfc2022,
        EddsaSha256Merkle2026,
        EcdsaRdfc2019,
        Mldsa44Rdfc2024,
        VcJwtEs256,
    ] {
        assert_eq!(suite.max_witness_bytes(), 298_880);
    }
    for suite in [EcdsaSd2023, Bbs2023] {
        assert_eq!(suite.max_witness_bytes(), 329_792);
    }
}
