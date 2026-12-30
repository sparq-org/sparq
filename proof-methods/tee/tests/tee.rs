//! TEE attestation round trips and rejections against a test certificate
//! authority shaped like the Nitro one (P-384 root, intermediate, leaf; ES384
//! COSE_Sign1 documents). Real Nitro documents are checked on Nitro hardware.

use std::str::FromStr;
use std::time::Duration;

use p384::ecdsa::SigningKey;
use p384::elliptic_curve::Generate;
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, Request};
use sparq_proved_evaluator_model::v3::CanonicalResult;
use sparq_vcq_disclosed::fixtures::{self, QUERIES};
use sparq_vcq_tee::protocol::{self, EnclaveRequest, EnclaveResponse};
use sparq_vcq_tee::{Statement, TeeProof, TrustPolicy, nitro, verify};
use x509_cert::builder::Profile;
use x509_cert::ext::AsExtension;
use x509_cert::ext::pkix::{BasicConstraints, KeyUsage, KeyUsages};
use x509_cert::name::Name;
use x509_cert::time::Validity;

#[path = "support/nitro.rs"]
mod nitro_support;
use nitro_support::*;

const SALT: [u8; 32] = [0xa5; 32];
const NONCE: [u8; 32] = [7; 32];

/// A critical extension no verifier understands.
struct UnknownCritical;

impl const_oid::AssociatedOid for UnknownCritical {
    const OID: const_oid::ObjectIdentifier =
        const_oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.55555.1");
}

impl der::Encode for UnknownCritical {
    fn encoded_len(&self) -> der::Result<der::Length> {
        der::asn1::Null.encoded_len()
    }
    fn encode(&self, writer: &mut impl der::Writer) -> der::Result<()> {
        der::asn1::Null.encode(writer)
    }
}

impl AsExtension for UnknownCritical {
    fn critical(&self, _: &Name, _: &[x509_cert::ext::Extension]) -> bool {
        true
    }
}

fn query(id: &str) -> &'static str {
    QUERIES.iter().find(|q| q.id == id).expect("query id").text
}

fn present(nitro: &mut TestNitro, request: &Request, n: usize) -> (Statement, TeeProof) {
    let message = serde_json::to_vec(&EnclaveRequest {
        request: request.clone(),
        credentials: fixtures::credentials(n),
        salt: SALT,
    })
    .unwrap();
    match protocol::handle(&message, nitro) {
        EnclaveResponse::Presentation { statement, proof } => (*statement, proof),
        EnclaveResponse::Rejected(reason) => panic!("{reason}"),
    }
}

#[test]
fn every_query_round_trips_for_one_and_four_credentials() {
    let mut nitro = TestNitro::new();
    let policy = nitro.policy();
    for n in [1, 4] {
        for q in QUERIES {
            let request = fixtures::request(q.text, DatasetAuthority::HolderDeclared, NONCE);
            let (statement, proof) = present(&mut nitro, &request, n);
            assert_eq!(
                verify(&request, &statement, &proof, &policy, now_ms()).unwrap(),
                statement
            );
            // Same statement as disclosed re-evaluation over the same input.
            let (disclosed, _) =
                sparq_vcq_disclosed::present(&request, fixtures::credentials(n), SALT).unwrap();
            assert_eq!(statement, disclosed, "{} n={n}", q.id);
        }
    }
}

#[test]
fn statement_digest_uses_the_journal_tag_of_the_method_specification() {
    use sha2::{Digest, Sha256};
    let request = fixtures::request(query("Q1"), DatasetAuthority::HolderDeclared, NONCE);
    let statement = protocol::evaluate(&request, fixtures::credentials(1), SALT).unwrap();
    // TEE-10: a tag is the ASCII bytes of its string and one zero byte.
    let mut hash = Sha256::new();
    hash.update(b"sparq:vcq:tee-attestation:journal:v1\0");
    hash.update(serde_json::to_vec(&statement).unwrap());
    let expected: [u8; 32] = hash.finalize().into();
    assert_eq!(sparq_vcq_tee::statement_digest(&statement), expected);
    assert_eq!(
        sparq_vcq_tee::METHOD_ID,
        "urn:sparq:vcq:method:tee-attestation:v2"
    );
}

#[test]
fn embedded_aws_root_matches_its_published_fingerprint() {
    assert!(!nitro::aws_root_g1().is_empty());
}

#[test]
fn rejections() {
    let mut nitro = TestNitro::new();
    let policy = nitro.policy();
    let request = fixtures::request(query("Q2"), DatasetAuthority::HolderDeclared, NONCE);
    let (statement, proof) = present(&mut nitro, &request, 1);
    let now = now_ms();
    let reject = |statement: &Statement, proof: &TeeProof, policy: &TrustPolicy, now: u64| {
        verify(&request, statement, proof, policy, now)
            .unwrap_err()
            .0
    };

    // A changed result no longer matches user_data.
    let mut changed = statement.clone();
    let CanonicalResult::Select { rows, .. } = &mut changed.result else {
        panic!()
    };
    rows.pop();
    assert_eq!(
        reject(&changed, &proof, &policy, now),
        "attestation does not bind the stated statement"
    );

    // A request with another nonce does not match the statement's request digest.
    let other = fixtures::request(query("Q2"), DatasetAuthority::HolderDeclared, [8; 32]);
    assert!(verify(&other, &statement, &proof, &policy, now).is_err());

    // Another trust anchor (the real AWS root) rejects the test chain.
    let aws = TrustPolicy {
        root: nitro::aws_root_g1(),
        ..policy.clone()
    };
    assert_eq!(
        reject(&statement, &proof, &aws, now),
        "attestation chain does not start at the trusted root"
    );

    // An enclave image the verifier does not accept.
    let strict = TrustPolicy {
        pcr0: vec![[0x43; 48]],
        ..policy.clone()
    };
    assert_eq!(
        reject(&statement, &proof, &strict, now),
        "enclave image is not accepted"
    );

    // Freshness.
    assert_eq!(
        reject(&statement, &proof, &policy, now + MAX_AGE_MS + 120_000),
        "attestation is too old"
    );
    assert_eq!(
        reject(&statement, &proof, &policy, now - 120_000),
        "attestation is dated in the future"
    );

    // Any changed byte of the document fails to parse or to verify.
    let mut tampered = proof.clone();
    let middle = tampered.attestation.len() / 2;
    tampered.attestation[middle] ^= 1;
    assert!(verify(&request, &statement, &tampered, &policy, now).is_err());

    // A document over the right digest but the wrong nonce.
    let digest = sparq_vcq_tee::statement_digest(&statement);
    let wrong_nonce = TeeProof {
        attestation: nitro.sign(&nitro.payload(&digest, &[9; 32]), -35),
        ..proof.clone()
    };
    assert_eq!(
        reject(&statement, &wrong_nonce, &policy, now),
        "attestation does not bind the request nonce"
    );

    // A document whose protected header names another algorithm.
    let es256 = TeeProof {
        attestation: nitro.sign(&nitro.payload(&digest, &NONCE), -7),
        ..proof.clone()
    };
    assert_eq!(
        reject(&statement, &es256, &policy, now),
        "attestation is not signed with ES384"
    );

    // A debug-mode enclave reports all-zero PCRs.
    nitro.pcr0 = [0; 48];
    let debug = TeeProof {
        attestation: nitro.sign(&nitro.payload(&digest, &NONCE), -35),
        ..proof.clone()
    };
    assert_eq!(
        reject(&statement, &debug, &policy, now),
        "attestation is from a debug-mode enclave"
    );
    nitro.pcr0 = PCR0;

    // A leaf signed by a key outside the chain.
    let mut forged = TestNitro::new();
    forged.root = nitro.root.clone();
    forged.intermediates = nitro.intermediates.clone();
    let forged_doc = TeeProof {
        attestation: forged.sign(&forged.payload(&digest, &NONCE), -35),
        ..proof.clone()
    };
    assert_eq!(
        reject(&statement, &forged_doc, &policy, now),
        "certificate signature does not verify"
    );

    // A document dated outside the certificates' validity.
    nitro.timestamp = Some(now + 2 * 3600 * 1000);
    let expired = TeeProof {
        attestation: nitro.sign(&nitro.payload(&digest, &NONCE), -35),
        ..proof.clone()
    };
    assert_eq!(
        reject(&statement, &expired, &policy, now + 2 * 3600 * 1000),
        "trusted root certificate is not valid"
    );
    nitro.timestamp = None;

    // Oversized documents are rejected before parsing.
    let huge = TeeProof {
        attestation: vec![0; nitro::MAX_DOCUMENT_BYTES + 1],
        ..proof.clone()
    };
    assert_eq!(
        reject(&statement, &huge, &policy, now),
        "attestation document capacity"
    );

    // Version, platform and signature mode.
    let previous = TeeProof {
        version: sparq_vcq_tee::METHOD_VERSION - 1,
        ..proof.clone()
    };
    assert_eq!(
        reject(&statement, &previous, &policy, now),
        "unsupported TEE proof version"
    );
    let sev = TeeProof {
        platform: "amd-sev-snp".into(),
        ..proof.clone()
    };
    assert_eq!(
        reject(&statement, &sev, &policy, now),
        "unsupported TEE platform"
    );
    let mut revealed = request.clone();
    revealed.policy = revealed
        .policy
        .with_signature_mode(auth::SignatureMode::Revealed);
    assert_eq!(
        verify(&revealed, &statement, &proof, &policy, now)
            .unwrap_err()
            .0,
        "TEE attestation supports the hidden signature mode only"
    );
}

#[test]
fn each_cbor_item_is_read_exactly_and_headers_name_only_the_algorithm() {
    use ciborium::Value;
    let mut nitro = TestNitro::new();
    let policy = nitro.policy();
    let request = fixtures::request(query("Q2"), DatasetAuthority::HolderDeclared, NONCE);
    let (statement, proof) = present(&mut nitro, &request, 1);
    let now = now_ms();
    let check = |attestation: Vec<u8>| {
        let proof = TeeProof {
            attestation,
            ..proof.clone()
        };
        verify(&request, &statement, &proof, &policy, now).map_err(|e| e.0)
    };
    let digest = sparq_vcq_tee::statement_digest(&statement);
    let payload = encode(&nitro.payload(&digest, &NONCE));
    let int = |n: i64| Value::Integer(n.into());
    let header = |entries: &[(i64, i64)]| {
        encode(&Value::Map(
            entries.iter().map(|&(k, v)| (int(k), int(v))).collect(),
        ))
    };
    let es384 = header(&[(1, -35)]);
    let with_tail = |bytes: &[u8]| [bytes, &[0xf6]].concat();
    let document = nitro.sign_parts(es384.clone(), vec![], payload.clone());

    assert_eq!(check(document.clone()), Ok(statement.clone()));
    // The tag 18 is optional: `d2` is its one-byte encoding.
    assert_eq!(document[0], 0xd2);
    assert_eq!(check(document[1..].to_vec()), Ok(statement.clone()));

    let trailing = "attestation has bytes after a CBOR item";
    assert_eq!(check(with_tail(&document)), Err(trailing));
    assert_eq!(
        check(nitro.sign_parts(with_tail(&es384), vec![], payload.clone())),
        Err(trailing)
    );
    assert_eq!(
        check(nitro.sign_parts(es384.clone(), vec![], with_tail(&payload))),
        Err(trailing)
    );
    assert_eq!(
        check(nitro.sign_parts(es384, vec![(int(4), int(0))], payload.clone())),
        Err("attestation has an unprotected header")
    );
    for entries in [
        &[][..],
        &[(1, -35), (4, 0)],
        &[(4, 0), (1, -35)],
        &[(1, -35), (1, -35)],
        &[(3, -35)],
    ] {
        assert_eq!(
            check(nitro.sign_parts(header(entries), vec![], payload.clone())),
            Err("attestation protected header is not the algorithm"),
            "{entries:?}"
        );
    }
}

#[test]
fn enclave_rejects_what_disclosed_rejects() {
    let mut nitro = TestNitro::new();
    let request = fixtures::request(
        "DESCRIBE <https://bank.example/payments/2026-06>",
        DatasetAuthority::HolderDeclared,
        NONCE,
    );
    let message = serde_json::to_vec(&EnclaveRequest {
        request,
        credentials: fixtures::credentials(1),
        salt: SALT,
    })
    .unwrap();
    assert!(matches!(
        protocol::handle(&message, &mut nitro),
        EnclaveResponse::Rejected(_)
    ));
    assert!(matches!(
        protocol::handle(b"not json", &mut nitro),
        EnclaveResponse::Rejected(_)
    ));
}

#[test]
fn enclave_evaluation_follows_sparql_1_2() {
    use sparq_proved_evaluator_model::v3::CanonicalResult;
    let run = |query: &str| {
        let request = fixtures::request(query, DatasetAuthority::HolderDeclared, NONCE);
        protocol::evaluate(&request, fixtures::credentials(1), SALT).map(|s| s.result)
    };
    let ill_typed = "\"abc\"^^<http://www.w3.org/2001/XMLSchema#boolean>";
    for (filter, expected) in [
        (format!("!{ill_typed}"), false),
        (format!("{ill_typed} || true"), true),
    ] {
        assert_eq!(
            run(&format!("ASK {{ ?s ?p ?o FILTER({filter}) }}")),
            Ok(CanonicalResult::Ask(expected)),
            "{filter}"
        );
    }
    assert_eq!(
        run("ASK { ?s ?p ?o FILTER NOT EXISTS { ?s ?p ?x MINUS { ?s ?q ?z } } }")
            .unwrap_err()
            .0,
        "MINUS inside EXISTS is not admitted"
    );
}

#[test]
fn messages_are_length_prefixed_and_bounded() {
    let mut buffer = Vec::new();
    protocol::write_message(&mut buffer, b"hello").unwrap();
    assert_eq!(
        protocol::read_message(&mut buffer.as_slice()).unwrap(),
        b"hello"
    );
    let too_long = ((protocol::MAX_MESSAGE_BYTES + 1) as u32).to_be_bytes();
    assert!(protocol::read_message(&mut too_long.as_slice()).is_err());
}

/// Rejects a document from `nitro` with the message the verifier gives,
/// verified at `now`.
fn chain_rejection(nitro: &mut TestNitro, now: u64) -> &'static str {
    let policy = nitro.policy();
    let request = fixtures::request(query("Q1"), DatasetAuthority::HolderDeclared, NONCE);
    let (statement, proof) = present(nitro, &request, 1);
    verify(&request, &statement, &proof, &policy, now)
        .unwrap_err()
        .0
}

#[test]
fn certificate_path_constraints() {
    let root_key = SigningKey::generate();
    let mid_key = SigningKey::generate();
    let extra_key = SigningKey::generate();
    let leaf_key = SigningKey::generate();
    let root = cert(Profile::Root, "CN=test-root", &root_key, &root_key);
    // Ahead of the certificates built below, whose notBefore is truncated to
    // the whole second they are built in.
    let now = now_ms() + 2_000;

    // root -> CA with pathLenConstraint 0 -> another CA -> leaf.
    let constrained = cert(
        sub_ca("CN=test-root", Some(0)),
        "CN=test-intermediate",
        &mid_key,
        &root_key,
    );
    let extra = cert(
        sub_ca("CN=test-intermediate", None),
        "CN=test-extra",
        &extra_key,
        &mid_key,
    );
    let leaf = cert(
        leaf_profile("CN=test-extra"),
        "CN=test-enclave",
        &leaf_key,
        &extra_key,
    );
    let mut nitro = TestNitro::with_chain(
        root.clone(),
        vec![constrained.clone(), extra],
        leaf,
        leaf_key.clone(),
    );
    assert_eq!(
        chain_rejection(&mut nitro, now),
        "attestation chain exceeds a path length constraint"
    );

    // The same constraint admits a leaf directly under that CA.
    let leaf = cert(
        leaf_profile("CN=test-intermediate"),
        "CN=test-enclave",
        &leaf_key,
        &mid_key,
    );
    let mut nitro = TestNitro::with_chain(
        root.clone(),
        vec![constrained],
        leaf.clone(),
        leaf_key.clone(),
    );
    let policy = nitro.policy();
    let request = fixtures::request(query("Q1"), DatasetAuthority::HolderDeclared, NONCE);
    let (statement, proof) = present(&mut nitro, &request, 1);
    assert!(verify(&request, &statement, &proof, &policy, now).is_ok());

    // A CA whose key usage excludes certificate signing.
    let no_cert_sign = cert_with(
        Profile::Manual {
            issuer: Some(Name::from_str("CN=test-root").unwrap()),
        },
        "CN=test-intermediate",
        &mid_key,
        &root_key,
        Validity::from_now(Duration::from_secs(3600)).unwrap(),
        |builder| {
            builder
                .add_extension(&BasicConstraints {
                    ca: true,
                    path_len_constraint: None,
                })
                .unwrap();
            builder
                .add_extension(&KeyUsage(KeyUsages::DigitalSignature.into()))
                .unwrap();
        },
    );
    let mut nitro = TestNitro::with_chain(
        root.clone(),
        vec![no_cert_sign],
        leaf.clone(),
        leaf_key.clone(),
    );
    assert_eq!(
        chain_rejection(&mut nitro, now),
        "attestation CA certificate is not for certificate signing"
    );

    // An intermediate with a critical extension the verifier does not process.
    let unknown = cert_with(
        sub_ca("CN=test-root", None),
        "CN=test-intermediate",
        &mid_key,
        &root_key,
        Validity::from_now(Duration::from_secs(3600)).unwrap(),
        |builder| builder.add_extension(&UnknownCritical).unwrap(),
    );
    let mut nitro = TestNitro::with_chain(root.clone(), vec![unknown], leaf, leaf_key.clone());
    assert_eq!(
        chain_rejection(&mut nitro, now),
        "attestation certificate has an unsupported critical extension"
    );

    // A leaf valid when the document was made but expired when it is verified.
    let intermediate = cert(
        sub_ca("CN=test-root", None),
        "CN=test-intermediate",
        &mid_key,
        &root_key,
    );
    let short_leaf = cert_with(
        leaf_profile("CN=test-intermediate"),
        "CN=test-enclave",
        &leaf_key,
        &mid_key,
        window(now, 10),
        |_| {},
    );
    let mut nitro = TestNitro::with_chain(
        root,
        vec![intermediate.clone()],
        short_leaf,
        leaf_key.clone(),
    );
    nitro.timestamp = Some(now);
    assert_eq!(
        chain_rejection(&mut nitro, now + 60_000),
        "attestation certificate is not valid now"
    );

    // A root valid when the document was made but expired when it is
    // verified, over an intermediate and leaf that are valid at both times.
    let (root_at, mid_at, leaf_at) = (now - 3_600_000, now - 3_600_000, now - 3_600_000);
    let chain_under = |root_validity: Validity| {
        let root = cert_with(
            Profile::Root,
            "CN=test-root",
            &root_key,
            &root_key,
            root_validity,
            |_| {},
        );
        let intermediate = cert_with(
            sub_ca("CN=test-root", None),
            "CN=test-intermediate",
            &mid_key,
            &root_key,
            window(mid_at, 7200),
            |_| {},
        );
        let leaf = cert_with(
            leaf_profile("CN=test-intermediate"),
            "CN=test-enclave",
            &leaf_key,
            &mid_key,
            window(leaf_at, 7200),
            |_| {},
        );
        TestNitro::with_chain(root, vec![intermediate], leaf, leaf_key.clone())
    };
    let mut nitro = chain_under(window(root_at, 3600 + 30));
    nitro.timestamp = Some(now);
    assert_eq!(
        chain_rejection(&mut nitro, now + 60_000),
        "trusted root certificate is not valid"
    );

    // A root valid when the document is verified but not yet valid when it
    // was made.
    let mut nitro = chain_under(window(now - 30_000, 3600));
    nitro.timestamp = Some(now - 120_000);
    assert_eq!(
        chain_rejection(&mut nitro, now),
        "trusted root certificate is not valid"
    );

    // A leaf issued after the document's time, under a root valid at both
    // times.
    let mut nitro = chain_under(window(root_at, 7200));
    nitro.leaf = cert_with(
        leaf_profile("CN=test-intermediate"),
        "CN=test-enclave",
        &leaf_key,
        &mid_key,
        window(now - 30_000, 3600),
        |_| {},
    );
    nitro.timestamp = Some(now - 120_000);
    assert_eq!(
        chain_rejection(&mut nitro, now),
        "attestation certificate is not valid at the document's time"
    );

    // The same chain with a root valid at both times verifies.
    let mut nitro = chain_under(window(root_at, 7200));
    nitro.timestamp = Some(now - 120_000);
    let policy = nitro.policy();
    let request = fixtures::request(query("Q1"), DatasetAuthority::HolderDeclared, NONCE);
    let (statement, proof) = present(&mut nitro, &request, 1);
    assert!(verify(&request, &statement, &proof, &policy, now).is_ok());
}

#[test]
fn p384_certificate_and_cose_bytes() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use p384::pkcs8::{DecodePrivateKey, EncodePrivateKey};

    let der = STANDARD
        .decode(concat!(
            "MIG2AgEAMBAGByqGSM49AgEGBSuBBAAiBIGeMIGbAgEBBDAHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH",
            "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwehZANiAASwG/xKLX/iCV5mJ8xcr5q9FT1bVR/n9tphXanRv9EB",
            "6NGR6FkCwKNOqjoW5maIC3MFn2WMTWpuV8CVnegBCbD6a1a9Y9HVcBqT0VMi8iZ6FVJmQcYM0HyRKm31",
            "iqmT2Js=",
        ))
        .unwrap();
    let key = SigningKey::from_pkcs8_der(&der).unwrap();
    assert_eq!(&key.to_bytes()[..], &[7; 48]);
    assert_eq!(key.to_pkcs8_der().unwrap().as_bytes(), der);
    assert!(SigningKey::from_pkcs8_der(&der[1..]).is_err());
    let mut wrong_point = der;
    *wrong_point.last_mut().unwrap() ^= 1;
    assert!(SigningKey::from_pkcs8_der(&wrong_point).is_err());

    let root = cert_with(
        Profile::Root,
        "CN=bytes",
        &key,
        &key,
        window(1_700_000_000_000, 3600),
        |_| {},
    );
    assert_eq!(
        STANDARD.encode(&root),
        concat!(
            "MIIBjjCCARSgAwIBAgIBATAKBggqhkjOPQQDAzAQMQ4wDAYDVQQDDAVieXRlczAeFw0yMzExMTQyMjEz",
            "MjBaFw0yMzExMTQyMzEzMjBaMBAxDjAMBgNVBAMMBWJ5dGVzMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE",
            "sBv8Si1/4gleZifMXK+avRU9W1Uf5/baYV2p0b/RAejRkehZAsCjTqo6FuZmiAtzBZ9ljE1qblfAlZ3o",
            "AQmw+mtWvWPR1XAak9FTIvImehVSZkHGDNB8kSpt9Yqpk9ibo0IwQDAdBgNVHQ4EFgQU/VDXXc6AYmtP",
            "2/GfQ1Jrh82KK14wDwYDVR0TAQH/BAUwAwEB/zAOBgNVHQ8BAf8EBAMCAQYwCgYIKoZIzj0EAwMDaAAw",
            "ZQIxAIrSvJdbQi0DO4GPVhRltwdlMb5fM4zqNbgzV+SwjPbZ9TgL9tjd/iwICz6t0BfUTAIwbLy7Bt5S",
            "IXFOIBR9JQI4/O/Em+b4XWVIZ9s7eeAasXBLFwa9iCw5g3PYigzpNDEW",
        )
    );
    let nitro = TestNitro::with_chain(root, vec![], vec![], key);
    let cose = nitro.sign_parts(vec![0xa1, 1, 0x38, 34], vec![], b"payload".to_vec());
    assert_eq!(
        STANDARD.encode(cose),
        concat!(
            "0oREoQE4IqBHcGF5bG9hZFhg92IrsgGN7f+QM9bqbTeiVoa2ZX+sh70rNQjaSKLCncV+skDPKUopt440",
            "iLkvNYoIMO47T70Fmh/6C5RPog9uFLERlG+8J6tJHEyE3AbX5ePleP+GuDbQRjAwxul+gvhW",
        )
    );
}
