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
