//! sq-ysv3u (issue #2935) — the OPT-IN `acp-vc` trust-the-issuer backend:
//! verify a presented credential's W3C Data Integrity proof with `sparq-vc`, then let the
//! resulting holding satisfy an ACP `acp:vc` matcher end-to-end.
//!
//! The whole file is feature-gated; the `acp:vc` MATCHER semantics (which are unconditional
//! and fail-closed) are covered by `tests/acp_vc.rs` in both feature states.
#![cfg(feature = "acp-vc")]

use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_core::Graph;
use sparq_solid::{
    AccessProvenance, Mode, PodStore, Session, VcAdmitError, VcRequirement, VerifiedCredentials,
};
use sparq_vc::did::DidKeyResolver;
use sparq_vc::{sign, ProofConfig, SigningKey, ValidityError};

const ACP: &str = "http://www.w3.org/ns/solid/acp#";
const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const ALICE: &str = "https://alice.ex/card#me";
const BOB: &str = "https://bob.ex/card#me";
const DOC: &str = "https://pod.ex/clinic/d0.ttl";
const OVER_18: &str = "https://issuer.ex/req#OverEighteen";
const AGE_CREDENTIAL: &str = "https://issuer.ex/vocab#AgeCredential";
const CREDENTIAL_SUBJECT: &str = "https://www.w3.org/2018/credentials#credentialSubject";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const AGE_BAND: &str = "https://issuer.ex/vocab#ageBand";

fn iri(s: &str) -> NamedNode {
    NamedNode::new(s).expect("valid IRI")
}

fn triple(s: &str, p: &str, o: Term) -> Triple {
    Triple::new(NamedOrBlankNode::NamedNode(iri(s)), iri(p), o)
}

/// A credential without a `VerifiableCredential` node, asserting that `subject` is an `AgeCredential` subject in the `18+` band.
fn credential(subject: &str) -> Vec<Triple> {
    vec![
        triple("https://issuer.ex/creds/1", CREDENTIAL_SUBJECT, Term::NamedNode(iri(subject))),
        triple(subject, RDF_TYPE, Term::NamedNode(iri(AGE_CREDENTIAL))),
        triple(subject, AGE_BAND, Term::Literal(Literal::new_simple_literal("18+"))),
    ]
}

/// A signing key and the `did:key` verification method its proofs carry.
fn issuer_key() -> (SigningKey, String, String) {
    let key = SigningKey::from_seed(&[7u8; 32]);
    let did = key.did_key();
    let vm = format!("{}#{}", did, did.strip_prefix("did:key:").expect("did:key"));
    (key, did, vm)
}

/// The `/clinic/` pod, credential-gated on `OVER_18`.
fn pod() -> String {
    let g = "https://pod.ex/clinic/.acr";
    let mut s = format!("<{DOC}#it> <https://ex.dev/ns#k> \"v\" <{DOC}> .\n");
    s.push_str(&format!("<{g}> <{ACP}memberAccessControl> <{g}#c> <{g}> .\n"));
    s.push_str(&format!("<{g}#c> <{ACP}apply> <{g}#pol> <{g}> .\n"));
    s.push_str(&format!("<{g}#pol> <{ACP}allow> <{ACL}Read> <{g}> .\n"));
    s.push_str(&format!("<{g}#pol> <{ACP}allOf> <{g}#m> <{g}> .\n"));
    s.push_str(&format!("<{g}#m> <{ACP}vc> <{OVER_18}> <{g}> .\n"));
    s
}

fn can_read(s: &PodStore, agent: &str) -> bool {
    let session = Session { agent: Some(agent), client: None, issuer: None, now: None };
    s.accessible(&session, Mode::Read).iter().any(|g| g.as_str() == DOC)
}

/// End-to-end: sign a credential for alice, verify it through the backend, and watch the
/// `acp:vc` policy start granting her — and only her.
#[test]
fn a_verified_credential_grants_its_subject() {
    let (key, did, vm) = issuer_key();
    let cred = credential(ALICE);
    let proof = sign(&cred, &key, &ProofConfig::new(vm)).expect("signs");

    let req = VcRequirement::new(OVER_18, &did, AGE_CREDENTIAL)
        .with_claim(AGE_BAND, Term::Literal(Literal::new_simple_literal("18+")));
    let mut creds = VerifiedCredentials::new();
    let recorded = creds
        .admit_data_integrity(
            &cred,
            &proof,
            &DidKeyResolver,
            NOW,
            std::slice::from_ref(&req),
        )
        .expect("the proof verifies");
    assert_eq!(recorded, vec![OVER_18.to_owned()]);

    let mut store = PodStore::new(Graph::load_dataset(&pod(), "nquads").expect("loads"));
    store
        .materialize_acp_with_credentials(&AccessProvenance::new(), &creds)
        .expect("materializes");
    assert!(can_read(&store, ALICE));
    assert!(!can_read(&store, BOB));
}

/// A TAMPERED credential does not verify, so no holding is recorded and the policy keeps
/// denying. This is the property the whole backend exists to provide.
#[test]
fn a_tampered_credential_is_refused_and_grants_nothing() {
    let (key, did, vm) = issuer_key();
    let honest = credential(BOB);
    let proof = sign(&honest, &key, &ProofConfig::new(vm)).expect("signs");

    // Bob re-points the signed credential at himself with a better claim.
    let mut tampered = honest.clone();
    tampered[2] = triple(BOB, AGE_BAND, Term::Literal(Literal::new_simple_literal("21+")));

    let req = VcRequirement::new(OVER_18, &did, AGE_CREDENTIAL);
    let mut creds = VerifiedCredentials::new();
    let err = creds
        .admit_data_integrity(&tampered, &proof, &DidKeyResolver, NOW, &[req])
        .expect_err("a modified credential must not verify");
    assert!(format!("{}", err).contains("proof did not verify"), "got: {}", err);
    assert!(creds.is_empty(), "a refused credential must record no holding");

    let mut store = PodStore::new(Graph::load_dataset(&pod(), "nquads").expect("loads"));
    store
        .materialize_acp_with_credentials(&AccessProvenance::new(), &creds)
        .expect("materializes");
    assert!(!can_read(&store, BOB));
}

/// A credential signed by a key the requirement does not name verifies cryptographically but
/// satisfies nothing — the requirement is anchored on ITS issuer, not on any valid signer.
#[test]
fn a_credential_from_an_unaccepted_issuer_satisfies_nothing() {
    let (key, _did, vm) = issuer_key();
    let cred = credential(ALICE);
    let proof = sign(&cred, &key, &ProofConfig::new(vm)).expect("signs");

    let other = SigningKey::from_seed(&[9u8; 32]).did_key();
    let req = VcRequirement::new(OVER_18, other, AGE_CREDENTIAL);
    let mut creds = VerifiedCredentials::new();
    let recorded = creds
        .admit_data_integrity(&cred, &proof, &DidKeyResolver, NOW, &[req])
        .expect("the proof itself is valid");
    assert!(recorded.is_empty(), "a different issuer must not satisfy the requirement");
    assert!(creds.is_empty());
}

/// Every claim a requirement states must be present: a valid credential missing one claim
/// (or carrying a different value) satisfies nothing.
#[test]
fn an_unmet_claim_or_type_satisfies_nothing() {
    let (key, did, vm) = issuer_key();
    let cred = credential(ALICE);
    let proof = sign(&cred, &key, &ProofConfig::new(vm)).expect("signs");
    let mut creds = VerifiedCredentials::new();

    // wrong claim VALUE
    let wrong_value = VcRequirement::new(OVER_18, &did, AGE_CREDENTIAL)
        .with_claim(AGE_BAND, Term::Literal(Literal::new_simple_literal("21+")));
    assert!(creds
        .admit_data_integrity(&cred, &proof, &DidKeyResolver, NOW, &[wrong_value])
        .expect("valid proof")
        .is_empty());

    // wrong credential TYPE
    let wrong_type = VcRequirement::new(OVER_18, &did, "https://issuer.ex/vocab#OtherCredential");
    assert!(creds
        .admit_data_integrity(&cred, &proof, &DidKeyResolver, NOW, &[wrong_type])
        .expect("valid proof")
        .is_empty());

    // the matching requirement still works, so the checks above are not vacuous
    let ok = VcRequirement::new(OVER_18, &did, AGE_CREDENTIAL)
        .with_claim(AGE_BAND, Term::Literal(Literal::new_simple_literal("18+")));
    assert_eq!(
        creds
            .admit_data_integrity(&cred, &proof, &DidKeyResolver, NOW, &[ok])
            .expect("valid proof"),
        vec![OVER_18.to_owned()]
    );
}

/// A SIGNED credential naming two distinct `credentialSubject`s is refused in EITHER
/// presentation order, and records no holding for either candidate.
///
/// This is the order-dependence property: the `eddsa-rdfc-2022` proof binds to the RDFC-1.0
/// CANONICAL form, so one signed graph verifies whichever order its triples arrive in. A
/// backend that took the first `credentialSubject` it saw would hand the SAME valid
/// credential to alice under one order and to bob under the other — the assertion below that
/// both orders fail on *ambiguity* (not on the proof) is what pins that down.
#[test]
fn a_two_subject_credential_is_refused_in_either_order() {
    let (key, did, vm) = issuer_key();
    let mut cred = credential(ALICE);
    cred.push(triple("https://issuer.ex/creds/1", CREDENTIAL_SUBJECT, Term::NamedNode(iri(BOB))));
    cred.push(triple(BOB, RDF_TYPE, Term::NamedNode(iri(AGE_CREDENTIAL))));
    cred.push(triple(BOB, AGE_BAND, Term::Literal(Literal::new_simple_literal("18+"))));
    let proof = sign(&cred, &key, &ProofConfig::new(vm)).expect("signs");

    // the same signed graph, with bob's `credentialSubject` moved to the front
    let mut bob_first = cred.clone();
    bob_first.swap(0, 3);

    for order in [cred, bob_first] {
        let req = VcRequirement::new(OVER_18, &did, AGE_CREDENTIAL)
            .with_claim(AGE_BAND, Term::Literal(Literal::new_simple_literal("18+")));
        let mut creds = VerifiedCredentials::new();
        let err = creds
            .admit_data_integrity(&order, &proof, &DidKeyResolver, NOW, &[req])
            .expect_err("two subjects must be refused, not resolved by slice order");
        assert!(format!("{}", err).contains("ambiguous"), "got: {}", err);
        assert!(creds.is_empty(), "an ambiguous credential must record no holding");

        let mut store = PodStore::new(Graph::load_dataset(&pod(), "nquads").expect("loads"));
        store
            .materialize_acp_with_credentials(&AccessProvenance::new(), &creds)
            .expect("materializes");
        assert!(!can_read(&store, ALICE));
        assert!(!can_read(&store, BOB));
    }
}

/// A credential whose subject is in the reserved `urn:sparq:` principal space is refused
/// before it can be recorded — it could otherwise impersonate a minted pair/triple principal.
#[test]
fn a_reserved_space_subject_is_refused() {
    let (key, did, vm) = issuer_key();
    let cred = credential("urn:sparq:pair?agent=x&client=y");
    let proof = sign(&cred, &key, &ProofConfig::new(vm)).expect("signs");
    let req = VcRequirement::new(OVER_18, &did, AGE_CREDENTIAL);
    let mut creds = VerifiedCredentials::new();
    let err = creds
        .admit_data_integrity(&cred, &proof, &DidKeyResolver, NOW, &[req])
        .expect_err("a reserved-space subject must be refused");
    assert!(format!("{}", err).contains("reserved"), "got: {}", err);
    assert!(creds.is_empty());
}

/// The clock of these tests.
const NOW: &str = "2026-06-01T12:00:00Z";
const VC: &str = "https://www.w3.org/2018/credentials#";

/// The standard shape: `urn:vc` is the `VerifiableCredential`, names `issuer` and carries
/// the credential type itself.
fn standard(issuer: &str) -> Vec<Triple> {
    let vc = "https://issuer.ex/creds/1";
    let node = |s: &str| Term::NamedNode(iri(s));
    vec![
        triple(vc, RDF_TYPE, node(&format!("{VC}VerifiableCredential"))),
        triple(vc, RDF_TYPE, node(AGE_CREDENTIAL)),
        triple(vc, &format!("{VC}issuer"), node(issuer)),
        triple(vc, CREDENTIAL_SUBJECT, node(ALICE)),
        triple(
            ALICE,
            AGE_BAND,
            Term::Literal(Literal::new_simple_literal("18+")),
        ),
    ]
}

/// Sign `cred` with `options` applied to the issuer's method and admit it at [`NOW`].
fn admit(
    cred: &[Triple],
    options: impl FnOnce(ProofConfig) -> ProofConfig,
) -> Result<Vec<String>, VcAdmitError> {
    let (key, did, vm) = issuer_key();
    let proof = sign(cred, &key, &options(ProofConfig::new(vm))).expect("signs");
    let req = VcRequirement::new(OVER_18, did, AGE_CREDENTIAL)
        .with_claim(AGE_BAND, Term::Literal(Literal::new_simple_literal("18+")));
    let mut creds = VerifiedCredentials::new();
    let result = creds.admit_data_integrity(cred, &proof, &DidKeyResolver, NOW, &[req]);
    let held = matches!(&result, Ok(recorded) if !recorded.is_empty());
    assert_eq!(creds.holds(ALICE, OVER_18), held);
    result
}

#[test]
fn the_type_is_read_from_the_credential_node() {
    let (_, did, _) = issuer_key();
    assert_eq!(admit(&standard(&did), |c| c).unwrap(), [OVER_18]);
    // On a VerifiableCredential the type of the subject does not stand in for its own.
    let mut moved = standard(&did);
    moved[1] = triple(ALICE, RDF_TYPE, Term::NamedNode(iri(AGE_CREDENTIAL)));
    assert!(admit(&moved, |c| c).unwrap().is_empty());
}

#[test]
fn the_issuer_must_be_the_signer() {
    let (_, did, _) = issuer_key();
    let other = standard("did:web:other.ex");
    let mut absent = standard(&did);
    absent.remove(2);
    let mut two = standard(&did);
    two.push(other[2].clone());
    // The shape without a VerifiableCredential node may omit the issuer, not contradict it.
    let mut bare = credential(ALICE);
    bare.push(other[2].clone());
    for cred in [other, absent, two, bare] {
        let result = admit(&cred, |c| c);
        assert!(
            matches!(result, Err(VcAdmitError::IssuerMismatch)),
            "{result:?}"
        );
    }
}

#[test]
fn the_graph_must_describe_one_credential() {
    let (_, did, _) = issuer_key();
    let mut embedded = standard(&did);
    embedded.push(triple(
        "urn:embedded",
        RDF_TYPE,
        Term::NamedNode(iri(&format!("{VC}VerifiableCredential"))),
    ));
    let mut elsewhere = standard(&did);
    elsewhere[3] = triple("urn:other", CREDENTIAL_SUBJECT, Term::NamedNode(iri(ALICE)));
    let mut both = standard(&did);
    both.push(elsewhere[3].clone());
    for cred in [embedded, elsewhere, both] {
        let result = admit(&cred, |c| c);
        assert!(
            matches!(result, Err(VcAdmitError::AmbiguousCredential)),
            "{result:?}"
        );
    }
}

#[test]
fn the_proof_purpose_must_be_assertion() {
    let (_, did, _) = issuer_key();
    let cred = standard(&did);
    let with = |purpose: &str| {
        admit(&cred, |c| ProofConfig {
            proof_purpose: purpose.into(),
            ..c
        })
    };
    assert!(with("https://w3id.org/security#assertionMethod").is_ok());
    for purpose in ["authentication", "capabilityInvocation", "urn:purpose"] {
        assert!(matches!(with(purpose), Err(VcAdmitError::Purpose(p)) if p == purpose));
    }
}

#[test]
fn the_clock_must_be_within_the_proof_and_credential_periods() {
    let (_, did, _) = issuer_key();
    let (past, future) = ("2026-06-01T13:59:59+02:00", "2026-06-01T12:00:01Z");
    let cred = standard(&did);
    assert!(admit(&cred, |c| c.with_created(NOW).with_expires(future)).is_ok());
    let refused = |result: Result<Vec<String>, VcAdmitError>, expected| {
        assert!(
            matches!(&result, Err(VcAdmitError::Validity(e)) if *e == expected),
            "{result:?}"
        );
    };
    refused(
        admit(&cred, |c| c.with_created(future)),
        ValidityError::NotYetValid,
    );
    refused(
        admit(&cred, |c| c.with_expires(past)),
        ValidityError::Expired,
    );
    refused(
        admit(&cred, |c| c.with_expires(NOW)),
        ValidityError::Expired,
    );

    for base in [standard(&did), credential(ALICE)] {
        let dated = |name: &str, time: &str| {
            let mut cred = base.clone();
            cred.push(triple(
                "https://issuer.ex/creds/1",
                &format!("{VC}{name}"),
                Term::Literal(Literal::new_typed_literal(
                    time,
                    oxrdf::vocab::xsd::DATE_TIME,
                )),
            ));
            admit(&cred, |c| c)
        };
        for name in ["validFrom", "issuanceDate"] {
            assert!(dated(name, past).is_ok());
            refused(dated(name, future), ValidityError::NotYetValid);
            refused(
                dated(name, "2020-01-01T00:00:00"),
                ValidityError::InvalidTime,
            );
        }
        for name in ["validUntil", "expirationDate"] {
            assert!(dated(name, future).is_ok());
            refused(dated(name, past), ValidityError::Expired);
            refused(
                dated(name, "2030-01-01T00:00:00"),
                ValidityError::InvalidTime,
            );
        }
    }
}
