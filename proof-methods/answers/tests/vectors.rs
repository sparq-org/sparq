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
