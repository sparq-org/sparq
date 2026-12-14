//! Quantum-Resistant Cryptosuites, FPWD 16 June 2026, examples 4, 8, 16, 20 and 21.
//! <https://www.w3.org/TR/2026/WD-vc-di-quantum-resistant-20260616/#test-vectors>
//! Only public vector material is included. Canonical RDF ends with LF.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use oxrdf::Triple;
use sha2::Sha256;
use sparq_vc::did::{
    decode_mldsa44_multikey, mldsa44_multikey, DidError, DidKeyResolver, MlDsa44Resolver,
};
use sparq_vc::{
    decode_mldsa44_proof_value, rdfc_hash_data, sign_mldsa44, sign_mldsa44_graph, verify_mldsa44,
    verify_mldsa44_graph, DataIntegrityProof, MlDsa44SigningKey, ProofConfig, VcError,
};

const DOCUMENT: &str = include_str!("fixtures/mldsa44/document.nq");
const CONFIG: &str = include_str!("fixtures/mldsa44/proof.nq");
const SIGNATURE: &str = include_str!("fixtures/mldsa44/signature.txt");

fn document() -> Vec<Triple> {
    oxttl::NTriplesParser::new()
        .for_slice(DOCUMENT.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn published_public_key_configuration_transform_hash_and_signature() {
    let raw: [u8; 1312] = hex::decode(include_str!("fixtures/mldsa44/public.hex").trim_end())
        .unwrap()
        .try_into()
        .unwrap();
    let method = format!("did:key:{}", mldsa44_multikey(&raw));
    assert_eq!(DidKeyResolver.resolve_mldsa44(&method).unwrap(), raw);
    let proof = DataIntegrityProof {
        proof_type: "DataIntegrityProof".into(),
        cryptosuite: "mldsa44-rdfc-2024".into(),
        config: ProofConfig::new(method).with_created("2023-02-24T23:36:38Z"),
        proof_value: SIGNATURE.trim_end().into(),
    };
    let cfg = proof.config.to_triples(&proof.cryptosuite).unwrap();
    let mut doc = document();
    doc.reverse();
    for (input, expected) in [(&doc, DOCUMENT), (&cfg, CONFIG)] {
        assert_eq!(
            sparq_canon::canonicalize_triples(input)
                .unwrap()
                .to_nquads(),
            expected
        );
    }
    let hash = rdfc_hash_data::<Sha256>(&doc, &cfg).unwrap();
    assert_eq!(
        hex::encode(hash),
        concat!(
            "fa074359f280ed66bd74b65c8f644175b2f413e24ef3b917d557b3bc261b28f2",
            "03f59e5b04ab575b1172cb684f22eede72f0e9033e0b5c67d0e2506768d6ce11"
        )
    );
    let bytes = decode_mldsa44_proof_value(&proof.proof_value).unwrap();
    assert_eq!(bytes.len(), 2420);
    assert_eq!(
        format!("u{}", URL_SAFE_NO_PAD.encode(bytes)),
        proof.proof_value
    );
    verify_mldsa44(&doc, &proof, &DidKeyResolver).unwrap();
}

#[test]
fn options_and_signature_are_bound_on_both_entry_points() {
    let key = MlDsa44SigningKey::from_seed(&[13; 32]);
    let id = mldsa44_multikey(&key.verifying_key());
    let config = ProofConfig::new(format!("{}#{id}", key.did_key()))
        .with_created("2026-02-25T00:00:00Z")
        .with_expires("2027-02-25T00:00:00Z")
        .with_domain("example.org")
        .with_challenge("n-1");
    let doc = document();
    let mut graph = sparq_core::Graph::new();
    for t in doc.iter().cloned() {
        graph
            .insert_triple(t.subject, t.predicate, t.object)
            .unwrap();
    }
    let proof = sign_mldsa44(&doc, &key, &config).unwrap();
    assert_eq!(sign_mldsa44_graph(&graph, &key, &config).unwrap(), proof);
    assert_eq!(
        verify_mldsa44_graph(&graph, &proof, &DidKeyResolver)
            .unwrap()
            .config,
        config
    );
    let cfg = config.to_triples(&proof.cryptosuite).unwrap();
    assert!(cfg.iter().any(
        |t| t.predicate.as_str() == "https://w3id.org/security#expiration"
            && t.object.to_string()
                == "\"2027-02-25T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime>"
    ));
    let verify = |proof: &DataIntegrityProof| verify_mldsa44(&doc, proof, &DidKeyResolver);
    verify(&proof).unwrap();
    struct WrongKey;
    impl MlDsa44Resolver for WrongKey {
        fn resolve_mldsa44(&self, _: &str) -> Result<[u8; 1312], DidError> {
            Ok(MlDsa44SigningKey::from_seed(&[14; 32]).verifying_key())
        }
    }
    assert!(matches!(
        verify_mldsa44_graph(&graph, &proof, &WrongKey),
        Err(VcError::SignatureInvalid)
    ));
    assert!(matches!(
        verify_mldsa44(&doc[1..], &proof, &DidKeyResolver),
        Err(VcError::SignatureInvalid)
    ));
    let edits: [fn(&mut ProofConfig); 6] = [
        |c| c.proof_purpose = "authentication".into(),
        |c| c.created = None,
        |c| c.expires = None,
        |c| c.domain = None,
        |c| c.challenge = None,
        |c| c.verification_method = MlDsa44SigningKey::from_seed(&[14; 32]).did_key(),
    ];
    for edit in edits {
        let mut changed = proof.clone();
        edit(&mut changed.config);
        assert!(matches!(verify(&changed), Err(VcError::SignatureInvalid)));
    }
    let mut changed = proof.clone();
    changed.proof_value.replace_range(
        1..2,
        if &proof.proof_value[1..2] == "A" {
            "B"
        } else {
            "A"
        },
    );
    assert!(matches!(verify(&changed), Err(VcError::SignatureInvalid)));
    changed.proof_value = format!("{}=", proof.proof_value);
    assert!(matches!(verify(&changed), Err(VcError::BadProofValue(_))));
    changed.cryptosuite = "mldsa44-jcs-2024".into();
    assert!(matches!(
        verify(&changed),
        Err(VcError::UnsupportedProof(_))
    ));
}

#[test]
fn multikey_requires_the_exact_codec_length_alphabet_and_fragment() {
    let key = MlDsa44SigningKey::generate();
    let id = mldsa44_multikey(&key.verifying_key());
    let mut raw = URL_SAFE_NO_PAD.decode(&id[1..]).unwrap();
    assert_eq!(&raw[..2], &[0x90, 0x24]);
    assert_eq!(raw.len(), 1314);
    raw[0] ^= 1;
    for bad in [
        format!("u{}", URL_SAFE_NO_PAD.encode(raw)),
        format!("z{}", &id[1..]),
        format!("{id}="),
        id[0..id.len() - 1].to_string(),
        format!("{id}AA"),
    ] {
        assert!(decode_mldsa44_multikey(&bad).is_err());
    }
    assert!(DidKeyResolver
        .resolve_mldsa44(&format!("did:key:{id}#other"))
        .is_err());
}
