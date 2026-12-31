// W3C Data Integrity ECDSA Cryptosuites v1.0, examples 75, 78, 82, 90 and
// 95, 98, 102, 110. https://www.w3.org/TR/vc-di-ecdsa/#test-vectors
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ciborium::Value;
use oxrdf::{Triple, vocab::rdf};
use serde::Deserialize;
use sparq_zk::vc_bridge_sd::{SdCryptosuite, SdPresentation, SelectiveDisclosureVerifier};
use sparq_zk_answers::sd::{BaseCredential, EcdsaSd2023};

#[derive(Deserialize)]
struct Vector {
    document: String,
    created: String,
    method: String,
    base: String,
    derived: String,
}

fn parse(s: &str) -> Vec<Triple> {
    oxttl::NTriplesParser::new()
        .for_slice(s.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn derive_and_verify_both_w3c_disclosures() {
    for v in serde_json::from_str::<Vec<Vector>>(include_str!("w3c.json")).unwrap() {
        let multikey = bs58::decode(v.method.split_once("#z").unwrap().1)
            .into_vec()
            .unwrap();
        let base = BaseCredential {
            document: parse(&v.document),
            verification_method: v.method,
            created: Some(v.created),
            proof_value: v.base,
        };
        let derived = base
            .derive(|t| {
                t.predicate == rdf::TYPE
                    && (t.object.to_string().ends_with("Person>")
                        || t.object.to_string().ends_with("PermanentResident>"))
                    || matches!(
                        t.predicate.as_str().split('#').next_back().unwrap(),
                        "validFrom" | "validUntil" | "credentialSubject" | "birthCountry"
                    )
            })
            .unwrap();
        let expected = URL_SAFE_NO_PAD.decode(&v.derived[1..]).unwrap();
        assert_eq!(derived.signature, expected);
        let doc = parse(&derived.document);
        let config = parse(&derived.proof_config);
        let p = SdPresentation {
            suite: SdCryptosuite::EcdsaSd2023,
            disclosed_credential: &doc,
            proof_config: &config,
            derived_proof_value: &expected,
            issuer_pk: &multikey[2..],
        };
        EcdsaSd2023.verify_derived_proof(&p).unwrap();
        let parts: Vec<Value> = ciborium::from_reader(&expected[3..]).unwrap();
        for i in 0..parts.len() {
            let mut changed = parts.clone();
            match &mut changed[i] {
                Value::Bytes(bytes) => bytes[4] ^= 1,
                Value::Array(items) => {
                    items.pop().unwrap();
                }
                Value::Map(labels) => {
                    if labels.is_empty() {
                        labels.push((0.into(), Value::Bytes(vec![0; 32])));
                    } else {
                        labels.push(labels[0].clone());
                    }
                }
                _ => panic!("unexpected component"),
            }
            let mut bad = expected[..3].to_vec();
            ciborium::into_writer(&changed, &mut bad).unwrap();
            assert!(
                EcdsaSd2023
                    .verify_derived_proof(&SdPresentation {
                        derived_proof_value: &bad,
                        ..p
                    })
                    .is_err(),
                "altered component {i}"
            );
        }
        let mut bad = expected.clone();
        bad.push(0);
        assert!(
            EcdsaSd2023
                .verify_derived_proof(&SdPresentation {
                    derived_proof_value: &bad,
                    ..p
                })
                .is_err()
        );
    }
}

// W3C vc-di-bbs baseline A.1 and A.2. Expanded disclosures are the published
// HMAC-ordered statements at combinedIndexes. Proof values are unchanged.
// https://www.w3.org/TR/vc-di-bbs/#test-vectors (W3C Software and Document License).
#[test]
fn published_bbs_baseline_disclosures_and_base_proof() {
    use sparq_zk_answers::sd::Bbs2023;
    #[derive(Deserialize)]
    struct Derived {
        document: String,
        derived: String,
    }
    #[derive(Deserialize)]
    struct BbsVectors {
        config: String,
        public_key: Vec<u8>,
        vectors: [Derived; 2],
        document: String,
        base: String,
    }
    let v: BbsVectors = serde_json::from_str(include_str!("w3c-bbs.json")).unwrap();
    let ph = [0x11, 0x33, 0x77, 0xaa];
    let verifier = Bbs2023 {
        presentation_header: &ph,
    };
    let config = parse(&v.config);
    let check = |document: &str, proof: &[u8], issuer_pk: &[u8]| {
        verifier.verify_derived_proof(&SdPresentation {
            suite: SdCryptosuite::Bbs2023,
            disclosed_credential: &parse(document),
            proof_config: &config,
            derived_proof_value: proof,
            issuer_pk,
        })
    };
    let verify = |doc: &str, proof: &[u8]| check(doc, proof, &v.public_key);
    let wrong_key = sparq_zkrdf::bbs::SecretKey::generate()
        .public_key()
        .to_bytes();
    for vector in v.vectors {
        let proof = URL_SAFE_NO_PAD.decode(&vector.derived[1..]).unwrap();
        verify(&vector.document, &proof).unwrap();
        assert!(check(&vector.document, &proof, &wrong_key).is_err());
        let changed = vector
            .document
            .replacen("https://", "https://different.example/", 1);
        assert_ne!(changed, vector.document);
        assert!(verify(&changed, &proof).is_err());
        let parts: Vec<Value> = ciborium::from_reader(&proof[3..]).unwrap();
        for i in 0..parts.len() {
            let mut changed = parts.clone();
            match &mut changed[i] {
                Value::Bytes(bytes) => bytes[0] ^= 1,
                Value::Array(items) => {
                    items.pop().unwrap();
                }
                Value::Map(labels) => labels.push(labels[0].clone()),
                _ => panic!("unexpected BBS component"),
            }
            let mut bad = proof[..3].to_vec();
            ciborium::into_writer(&changed, &mut bad).unwrap();
            assert!(
                verify(&vector.document, &bad).is_err(),
                "altered component {i}"
            );
        }
    }
    let base = BaseCredential {
        document: parse(&v.document),
        verification_method: config
            .iter()
            .find(|t| t.predicate.as_str().ends_with("#verificationMethod"))
            .unwrap()
            .object
            .to_string()
            .trim_matches(['<', '>'])
            .into(),
        created: Some("2023-08-15T23:36:38Z".into()),
        proof_value: v.base,
    };
    let derived = base
        .derive_bbs(&ph, |t| t.predicate.as_str().ends_with("#validFrom"))
        .unwrap();
    verify(&derived.document, &derived.signature).unwrap();
}

#[test]
fn issuer_pointer_includes_nested_blank_nodes_in_both_suites() {
    use sparq_zk_answers::sd::{Bbs2023, issue, issue_bbs};
    let doc = parse(concat!(
        "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:i> .\n",
        "<urn:vc> <urn:private> \"omit\" .\n",
        "_:region <urn:name> \"England\" .\n",
        "_:address <urn:city> \"London\" .\n",
        "_:address <urn:region> _:region .\n",
        "<urn:i> <urn:address> _:address .\n",
    ));
    let issuer = p256::ecdsa::SigningKey::from_slice(&[7; 32]).unwrap();
    let bbs = sparq_zkrdf::bbs::SecretKey::generate();
    let mut ec_base = issue(&doc, "urn:key", None, &issuer).unwrap();
    let mut bbs_base = issue_bbs(&doc, "urn:key", None, &bbs).unwrap();
    let ec_derived = ec_base.derive(|_| false).unwrap();
    let bbs_derived = bbs_base.derive_bbs(b"request", |_| false).unwrap();
    assert_eq!(ec_derived.document, bbs_derived.document);
    assert!(ec_derived.document.contains("London"));
    assert!(ec_derived.document.contains("England"));
    assert!(!ec_derived.document.contains("omit"));
    let issuer_pk = issuer.verifying_key().to_sec1_point(true);
    for document in [
        ec_derived.document.clone(),
        ec_derived.document.replace("London", "Paris"),
    ] {
        let expected = document == ec_derived.document;
        let disclosed = parse(&document);
        let ec = SdPresentation {
            suite: SdCryptosuite::EcdsaSd2023,
            disclosed_credential: &disclosed,
            proof_config: &parse(&ec_derived.proof_config),
            derived_proof_value: &ec_derived.signature,
            issuer_pk: issuer_pk.as_bytes(),
        };
        assert_eq!(EcdsaSd2023.verify_derived_proof(&ec).is_ok(), expected);
        let bbs_proof = SdPresentation {
            suite: SdCryptosuite::Bbs2023,
            disclosed_credential: &disclosed,
            proof_config: &parse(&bbs_derived.proof_config),
            derived_proof_value: &bbs_derived.signature,
            issuer_pk: &bbs.public_key().to_bytes(),
        };
        let verifier = Bbs2023 {
            presentation_header: b"request",
        };
        assert_eq!(verifier.verify_derived_proof(&bbs_proof).is_ok(), expected);
    }
    // Shared subjects, cycles and described IRI descendants lose pointer
    // boundaries on expansion. Reject these before calculating either proof.
    use sparq_zk_answers::Rejection::Credential;
    for extra in [
        "<urn:vc> <urn:other> _:address .\n",
        "_:region <urn:cycle> _:address .\n",
        "_:address <urn:country> <urn:uk> .\n<urn:uk> <urn:name> \"UK\" .\n",
    ] {
        let mut ambiguous = doc.clone();
        ambiguous.extend(parse(extra));
        assert!(matches!(
            issue(&ambiguous, "urn:key", None, &issuer),
            Err(Credential)
        ));
        assert!(matches!(
            issue_bbs(&ambiguous, "urn:key", None, &bbs),
            Err(Credential)
        ));
        ec_base.document = ambiguous.clone();
        bbs_base.document = ambiguous;
        assert!(matches!(ec_base.derive(|_| false), Err(Credential)));
        assert!(matches!(
            bbs_base.derive_bbs(b"request", |_| false),
            Err(Credential)
        ));
    }
}

#[test]
fn rdfc_issuers_sign_escaped_bytes_for_v5() {
    use sha2::{Digest, Sha256};
    use sparq_proved_evaluator_model::authenticated_rdf as auth;
    use sparq_zk_answers::{sign_ed25519, sign_mldsa44, sign_p256};

    let canonical = concat!(
        "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:i> .\n",
        "<urn:vc> <urn:p> \"\\uFFFE\\uFFFF\" .\n",
    );
    let doc = parse(canonical);
    let ed = sparq_vc::SigningKey::from_seed(&[3; 32]);
    let ec = p256::ecdsa::SigningKey::from_slice(&[5; 32]).unwrap();
    let ml = sparq_vc::MlDsa44SigningKey::from_seed(&[7; 32]);
    for (suite, public_key, credential) in [
        (
            auth::Cryptosuite::EddsaRdfc2022,
            ed.verifying_key().to_bytes().to_vec(),
            sign_ed25519(&doc, "urn:key", &ed).unwrap(),
        ),
        (
            auth::Cryptosuite::EcdsaRdfc2019,
            ec.verifying_key().to_sec1_point(true).as_bytes().to_vec(),
            sign_p256(&doc, "urn:key", &ec).unwrap(),
        ),
        (
            auth::Cryptosuite::Mldsa44Rdfc2024,
            ml.verifying_key().to_vec(),
            sign_mldsa44(&doc, "urn:key", &ml).unwrap(),
        ),
    ] {
        let config_hash = Sha256::digest(&credential.proof_config);
        let data = [config_hash, Sha256::digest(canonical)].concat();
        match suite {
            auth::Cryptosuite::EcdsaRdfc2019 => {
                sparq_vc::verify_ecdsa_hash_data(&public_key, &data, &credential.signature)
                    .unwrap();
            }
            auth::Cryptosuite::Mldsa44Rdfc2024 => {
                assert!(sparq_vc::mldsa::verify(
                    &public_key,
                    &data,
                    &credential.signature
                ));
            }
            auth::Cryptosuite::EddsaRdfc2022 => ed
                .verifying_key()
                .verify_strict(
                    &data,
                    &ed25519_dalek::Signature::from_slice(&credential.signature).unwrap(),
                )
                .unwrap(),
            auth::Cryptosuite::EddsaSha256Merkle2026
            | auth::Cryptosuite::VcJwtEs256
            | auth::Cryptosuite::EcdsaSd2023
            | auth::Cryptosuite::Bbs2023 => unreachable!("only RDFC issuers above"),
        }
        let policy = auth::Policy::new(vec![auth::AuthorizedKey {
            issuer: "urn:i".into(),
            verification_method: "urn:key".into(),
            public_key,
        }])
        .with_cryptosuite(suite);
        let dataset = auth::PrivateCredentials {
            credentials: vec![credential],
            salt: [9; 32],
        };
        auth::dataset_commitment(&dataset, &policy).unwrap();
    }
}

// The two HMAC-SHA-256 identifiers for c14n0 and c14n1 with a zero test key,
// calculated independently. Their lexical ranks give BBS labels b1 and b0.
const HMAC_IDS: [&str; 2] = [
    "uwwvlFDP5KbFJb4FLMF35iFGKuE2-9oxjBCNgkB6yr6M",
    "urxdf30xaFXGc6yGN9Q1lMvpeSVo6Hc-0ZXSvzPCwfWU",
];

// Sign literal, sorted messages without calling either selective adapter.
fn signed_label_fixture(
    suite: SdCryptosuite,
    literal: &str,
    x: usize,
) -> (BaseCredential, Vec<u8>) {
    use p256::ecdsa::{Signature, SigningKey, signature::Signer};
    use sha2::{Digest, Sha256};
    use sparq_zkrdf::bbs;

    const MANDATORY: &str = concat!(
        "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:i> .\n",
    );
    let ec = SigningKey::from_slice(&[3; 32]).unwrap();
    let scoped = SigningKey::from_slice(&[5; 32]).unwrap();
    let bbs = bbs::SecretKey::generate();
    let is_bbs = suite == SdCryptosuite::Bbs2023;
    let labels = if is_bbs { ["b1", "b0"] } else { HMAC_IDS };
    let issuer_pk = if is_bbs {
        bbs.public_key().to_bytes().to_vec()
    } else {
        ec.verifying_key().to_sec1_point(true).as_bytes().to_vec()
    };
    let config = sparq_vc::ProofConfig::new("urn:key")
        .to_triples(suite.token())
        .unwrap();
    let config = sparq_canon::canonicalize_triples(&config)
        .unwrap()
        .to_nquads();
    let claims = |a: &str, b: &str| {
        [
            format!("<urn:vc> <urn:claim> _:{a} .\n"),
            format!("<urn:vc> <urn:claim> _:{b} .\n"),
            format!("_:{a} <urn:p> \"1\" .\n"),
            format!("_:{b} <urn:p> \"{literal}\" .\n"),
        ]
    };
    let doc = parse(&format!("{MANDATORY}{}", claims("x", "y").concat()));
    let mut lines = claims(labels[x], labels[1 - x]);
    lines.sort();
    let hmac = Value::Bytes(vec![0; 32]);
    let pointers = Value::Array(vec!["/issuer".into()]);
    let mut header = Sha256::digest(&config).to_vec();
    let mut base = vec![0xd9, 0x5d, if is_bbs { 2 } else { 0 }];
    let parts = if is_bbs {
        header.extend(Sha256::digest(MANDATORY));
        let messages = lines.each_ref().map(|line| line.as_bytes());
        let sig = bbs::sign(&bbs, &header, &messages).unwrap();
        [
            Value::Bytes(sig.to_vec()),
            Value::Bytes(header),
            Value::Bytes(issuer_pk.clone()),
            hmac,
            pointers,
        ]
    } else {
        let sign = |key: &SigningKey, data: &[u8]| {
            let sig: Signature = key.sign(data);
            Value::Bytes(sig.to_bytes().to_vec())
        };
        let mut pk = vec![0x80, 0x24];
        pk.extend(scoped.verifying_key().to_sec1_point(true).as_bytes());
        header.extend(&pk);
        header.extend(Sha256::digest(MANDATORY));
        let signatures = lines
            .iter()
            .map(|line| sign(&scoped, line.as_bytes()))
            .collect();
        [
            sign(&ec, &header),
            Value::Bytes(pk),
            hmac,
            Value::Array(signatures),
            pointers,
        ]
    };
    ciborium::into_writer(&parts, &mut base).unwrap();
    let credential = BaseCredential {
        document: doc,
        verification_method: "urn:key".into(),
        created: None,
        proof_value: format!("u{}", URL_SAFE_NO_PAD.encode(base)),
    };
    (credential, issuer_pk)
}

fn appendix_a_disclosures(suite: SdCryptosuite) {
    let bbs = sparq_zk_answers::sd::Bbs2023 {
        presentation_header: b"request",
    };
    let is_bbs = suite == SdCryptosuite::Bbs2023;
    let verifier: &dyn SelectiveDisclosureVerifier = if is_bbs { &bbs } else { &EcdsaSd2023 };
    let values = if is_bbs {
        [Value::from(1), Value::from(0)]
    } else {
        HMAC_IDS.map(|id| Value::Bytes(URL_SAFE_NO_PAD.decode(&id[1..]).unwrap()))
    };
    // Independently sorted SHA-256 first-degree hashes put x ("1") before
    // either escaped literal, but after "0". Never ask the adapter for this order.
    for (literal, x) in [("0", 1), ("\\uFFFE", 0), ("\\uFFFF", 0)] {
        let (credential, issuer_pk) = signed_label_fixture(suite, literal, x);
        // Revealing x alone also tests the original pseudonym assignment:
        // x must keep its signed label even when its disclosure index changes.
        for both in [true, false] {
            let select = |t: &Triple| {
                both || t.subject.to_string() == "_:x" || t.object.to_string() == "_:x"
            };
            let derived = if is_bbs {
                credential
                    .derive_bbs(bbs.presentation_header, select)
                    .unwrap()
            } else {
                credential.derive(select).unwrap()
            };
            let proof = &derived.signature;
            let parts: Vec<Value> = ciborium::from_reader(&proof[3..]).unwrap();
            let slot = if is_bbs { 1 } else { 3 };
            let mut expected = if both {
                vec![(0.into(), values[0].clone()), (1.into(), values[1].clone())]
            } else {
                vec![(0.into(), values[x].clone())]
            };
            assert_eq!(parts[slot], Value::Map(expected.clone()), "{literal}");
            let doc = parse(&derived.document);
            let config = parse(&derived.proof_config);
            let check = |disclosed: &[Triple], bytes: &[u8]| {
                verifier.verify_derived_proof(&SdPresentation {
                    suite,
                    disclosed_credential: disclosed,
                    proof_config: &config,
                    derived_proof_value: bytes,
                    issuer_pk: &issuer_pk,
                })
            };
            check(&doc, proof).unwrap();
            if both {
                // Repeat a statement and use the original input labels and order.
                let mut repeated = credential.document.clone();
                repeated.push(repeated.last().unwrap().clone());
                check(&repeated, proof).unwrap();
                let altered = |map: Vec<(Value, Value)>| {
                    let mut parts = parts.clone();
                    parts[slot] = Value::Map(map);
                    let mut bytes = proof[..3].to_vec();
                    ciborium::into_writer(&parts, &mut bytes).unwrap();
                    check(&doc, &bytes)
                };
                let mut swapped = expected.clone();
                swapped[0].1 = values[1].clone();
                swapped[1].1 = values[0].clone();
                assert!(altered(swapped).is_err(), "{literal}");
                expected[1].0 = 2.into();
                assert!(altered(expected).is_err(), "unknown disclosure identifier");
            }
        }
    }
}

#[test]
fn ecdsa_sd_uses_appendix_a_identifiers() {
    appendix_a_disclosures(SdCryptosuite::EcdsaSd2023);
}

#[test]
fn bbs_uses_appendix_a_identifiers() {
    appendix_a_disclosures(SdCryptosuite::Bbs2023);
}

#[test]
fn json_and_v5_bind_the_same_mldsa44_verification_method() {
    use sparq_proved_evaluator_model::authenticated_rdf as auth;
    use sparq_zk::vc_bridge::VcBridgeError;
    use sparq_zk::vc_bridge_json::verify_vc_json;

    let url = "https://www.w3.org/ns/credentials/v2";
    let contexts = [(
        url,
        include_str!("../../../crates/sparq-vc/tests/api-fixtures/contexts/credentials-v2.jsonld"),
    )];
    let doc = parse(concat!(
        "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n",
    ));
    let key = sparq_vc::MlDsa44SigningKey::from_seed(&[6; 32]);
    let method = "urn:one";
    let credential = sparq_zk_answers::sign_mldsa44(&doc, method, &key).unwrap();
    let mut vc = serde_json::json!({
        "@context": [url, {"alias": {"@id": "urn:", "@prefix": true}}],
        "id": "urn:vc", "type": "VerifiableCredential", "issuer": "urn:issuer",
        "credentialSubject": {"id": "urn:subject"},
        "proof": {
            "type": "DataIntegrityProof", "cryptosuite": sparq_vc::MLDSA44_RDFC_2024,
            "verificationMethod": method, "proofPurpose": "assertionMethod",
            "proofValue": format!("u{}", URL_SAFE_NO_PAD.encode(&credential.signature))
        }
    });
    let dataset = auth::PrivateCredentials {
        credentials: vec![credential],
        salt: [8; 32],
    };
    let lookup = |name: &str| {
        let policy = auth::Policy::new(vec![auth::AuthorizedKey {
            issuer: "urn:issuer".into(),
            verification_method: name.into(),
            public_key: key.verifying_key().to_vec(),
        }])
        .with_cryptosuite(auth::Cryptosuite::Mldsa44Rdfc2024);
        auth::dataset_commitment(&dataset, &policy)
    };
    let verify =
        |vc: &serde_json::Value| verify_vc_json(&vc.to_string(), &contexts, &key.verifying_key());
    let (_, verified) = verify(&vc).unwrap();
    assert_eq!(verified.verification_method, method);
    assert_eq!(verified.issuer.as_deref(), Some("urn:issuer"));
    lookup(&verified.verification_method).unwrap();
    assert!(lookup("alias:one").is_err());
    vc["proof"]["verificationMethod"] = "alias:one".into();
    assert!(matches!(
        verify(&vc),
        Err(VcBridgeError::MalformedVcJson(_))
    ));
}

#[test]
fn derived_json_documents_verify_in_both_suites() {
    use sparq_zk::vc_bridge_json::parse_sd_vc_json;
    use sparq_zk::vc_bridge_sd::ingest_disclosed_vc;
    use sparq_zk_answers::sd::{Bbs2023, issue, issue_bbs};

    let url = "https://www.w3.org/ns/credentials/v2";
    let contexts = [(
        url,
        include_str!("../../../crates/sparq-vc/tests/api-fixtures/contexts/credentials-v2.jsonld"),
    )];
    let doc = parse(concat!(
        "<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:subject> .\n",
        "<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .\n",
        "<urn:subject> <urn:city> \"London\" .\n",
        "<urn:subject> <urn:birthDate> \"1990-01-01\" .\n",
    ));
    let shown = |t: &Triple| {
        matches!(
            t.predicate.as_str().rsplit(['#', ':']).next(),
            Some("city" | "credentialSubject")
        )
    };
    let (method, created) = ("urn:issuer#key", Some("2026-01-01T00:00:00Z"));
    let ecdsa = p256::ecdsa::SigningKey::from_slice(&[7; 32]).unwrap();
    let bbs = sparq_zkrdf::bbs::SecretKey::generate();
    let bbs_verifier = Bbs2023 {
        presentation_header: b"request",
    };
    let ecdsa_base = issue(&doc, method, created, &ecdsa).unwrap();
    let bbs_base = issue_bbs(&doc, method, created, &bbs).unwrap();
    let ecdsa_key = ecdsa.verifying_key().to_sec1_point(true);
    for (suite, verifier, key, derived, base) in [
        (
            SdCryptosuite::EcdsaSd2023,
            &EcdsaSd2023 as &dyn SelectiveDisclosureVerifier,
            ecdsa_key.as_bytes().to_vec(),
            ecdsa_base.derive(shown).unwrap().signature,
            &ecdsa_base.proof_value,
        ),
        (
            SdCryptosuite::Bbs2023,
            &bbs_verifier,
            bbs.public_key().to_bytes().to_vec(),
            bbs_base.derive_bbs(b"request", shown).unwrap().signature,
            &bbs_base.proof_value,
        ),
    ] {
        // The holder's document has the disclosed statements only.
        let vc = serde_json::json!({
            "@context": [url, {"city": "urn:city"}],
            "id": "urn:vc", "type": "VerifiableCredential", "issuer": "urn:issuer",
            "credentialSubject": {"id": "urn:subject", "city": "London"},
            "proof": {
                "type": "DataIntegrityProof", "cryptosuite": suite.token(),
                "created": created, "verificationMethod": method,
                "proofPurpose": "assertionMethod",
                "proofValue": format!("u{}", URL_SAFE_NO_PAD.encode(&derived))
            }
        });
        let ingest = |vc: &serde_json::Value| {
            let envelope = parse_sd_vc_json(&vc.to_string(), &contexts).unwrap();
            assert_eq!(envelope.verification_method, method);
            ingest_disclosed_vc(
                oxrdf::NamedNode::new("urn:vc").unwrap(),
                &envelope.presentation(&key),
                verifier,
                1u64.into(),
            )
        };
        let ingested = ingest(&vc).unwrap();
        assert_eq!(ingested.source_cryptosuite, suite);
        assert_eq!(ingested.commitment.leaves.len(), 4);
        for (path, value) in [
            ("/credentialSubject/city", "Paris"),
            ("/proof/created", "2026-01-02T00:00:00Z"),
            // The issuer's base proof also decodes, and the verifier refuses it.
            ("/proof/proofValue", base),
        ] {
            let mut changed = vc.clone();
            *changed.pointer_mut(path).unwrap() = value.into();
            assert!(ingest(&changed).is_err(), "{suite:?} {path}");
        }
    }
}

#[test]
fn rdfc_and_jwt_signature_bytes() {
    let key = p256::ecdsa::SigningKey::from_slice(&[7; 32]).unwrap();
    let document = parse("<urn:s> <urn:p> <urn:o> .\n");
    let rdf = sparq_zk_answers::sign_p256(&document, "urn:key", &key).unwrap();
    let jwt = sparq_zk_answers::sign_vc_jwt(r#"{"iss":"urn:i"}"#, "urn:key", &key).unwrap();
    assert_eq!(
        URL_SAFE_NO_PAD.encode(&rdf.signature),
        "ChlpGfxTphpdgL-E7wV12HszaGIE41CCsnqaTURZ6OUP0Xx2xvB19u_1zD5CufVlpQc2sbu53a0TUDywBYsOMw"
    );
    assert_eq!(
        format!(
            "{}.{}.{}",
            jwt.proof_config,
            jwt.document,
            URL_SAFE_NO_PAD.encode(&jwt.signature)
        ),
        concat!(
            "eyJhbGciOiJFUzI1NiIsImtpZCI6InVybjprZXkiLCJ0eXAiOiJ2Yytqd3QifQ.",
            "eyJpc3MiOiJ1cm46aSJ9.",
            "8g16WSniAAkener57ks3RSYMz9QuXzJSMwEigT-WsSkZgM8BFyT5dZwkLRBQr42WHm5_hItYtfw06Lc43BmlKg",
        )
    );
}
