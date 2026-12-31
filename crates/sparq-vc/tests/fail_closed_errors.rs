//! Public verification and `did:web` resolution reject malformed inputs with the
//! documented error variants. These are authentication/error-behavior checks, not
//! broader cryptographic-soundness claims.

use oxrdf::{Literal, NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_vc::{
    did::{did_key_for, DidKeyResolver},
    sign, verify, DataIntegrityProof, ProofConfig, SigningKey, VcError, VerifiedProof,
};

fn signed_fixture() -> (Vec<Triple>, DataIntegrityProof) {
    let key = SigningKey::from_seed(&[23_u8; 32]);
    let config = ProofConfig::new(did_key_for(&key.verifying_key()));
    let triples = vec![Triple::new(
        NamedOrBlankNode::NamedNode(NamedNode::new_unchecked("https://example.test/subject")),
        NamedNode::new_unchecked("https://example.test/predicate"),
        Term::Literal(Literal::new_simple_literal("object")),
    )];
    let proof = sign(&triples, &key, &config).expect("fixture signs");
    (triples, proof)
}

fn assert_bad_proof_value(result: Result<VerifiedProof, VcError>, expected_message: &str) {
    match result {
        Err(VcError::BadProofValue(message)) => assert_eq!(message, expected_message),
        other => panic!("expected BadProofValue({expected_message:?}), got {other:?}"),
    }
}

#[test]
fn verification_rejects_proof_value_without_multibase_z_prefix() {
    let (triples, mut proof) = signed_fixture();
    proof.proof_value = "not-multibase".to_string();

    assert_bad_proof_value(
        verify(&triples, &proof, &DidKeyResolver),
        "not multibase-z: not-multibase",
    );
}

#[test]
fn verification_rejects_invalid_base58_proof_value() {
    let (triples, mut proof) = signed_fixture();
    proof.proof_value = "z0".to_string();

    let result = verify(&triples, &proof, &DidKeyResolver);
    match result {
        Err(VcError::BadProofValue(message)) => assert!(
            message.starts_with("base58: "),
            "unexpected BadProofValue detail: {message}"
        ),
        other => panic!("expected a base58 BadProofValue, got {other:?}"),
    }
}

#[test]
fn verification_rejects_non_64_byte_proof_values() {
    let (triples, proof) = signed_fixture();

    for length in [0_usize, 63, 65] {
        let mut malformed = proof.clone();
        malformed.proof_value = format!("z{}", bs58::encode(vec![7_u8; length]).into_string());
        let expected = format!("expected 64-byte signature: {}", malformed.proof_value);

        assert_bad_proof_value(verify(&triples, &malformed, &DidKeyResolver), &expected);
    }
}

#[cfg(feature = "did-web")]
mod did_web {
    use sparq_vc::did::{DidDocumentFetcher, DidError, DidResolver, DidWebResolver};

    const DID: &str = "did:web:example.test";
    const METHOD: &str = "did:web:example.test#key";

    struct StubFetcher(Result<&'static str, &'static str>);

    impl DidDocumentFetcher for StubFetcher {
        fn fetch(&self, url: &str) -> Result<String, String> {
            assert_eq!(url, "https://example.test/.well-known/did.json");
            self.0.map(str::to_owned).map_err(str::to_owned)
        }
    }

    #[test]
    fn resolver_preserves_fetch_failures() {
        let resolver = DidWebResolver::new(StubFetcher(Err("transport unavailable")));

        assert_eq!(
            resolver.resolve_str(METHOD).unwrap_err(),
            DidError::FetchFailed("transport unavailable".to_string())
        );
    }

    #[test]
    fn resolver_rejects_malformed_and_keyless_documents() {
        let malformed = DidWebResolver::new(StubFetcher(Ok("not JSON")));
        match malformed.resolve_str(METHOD) {
            Err(DidError::NoIssuerKey(message)) => assert!(
                message.starts_with(DID),
                "malformed document error omitted DID: {message}"
            ),
            other => panic!("expected NoIssuerKey for malformed JSON, got {other:?}"),
        }

        let keyless = DidWebResolver::new(StubFetcher(Ok(
            r#"{"id": "did:web:example.test", "verificationMethod": []}"#,
        )));
        assert!(matches!(
            keyless.resolve_str(METHOD),
            Err(DidError::NoIssuerKey(message)) if message.starts_with(DID)
        ));
    }

    #[test]
    fn resolver_rejects_unsupported_did_methods_before_fetching() {
        let resolver = DidWebResolver::new(StubFetcher(Ok("{}")));

        assert_eq!(
            resolver.resolve_str("did:key:z6MkUnsupported").unwrap_err(),
            DidError::UnsupportedMethod("key".to_string())
        );
    }
}

#[test]
fn ecdsa_requires_the_suite_and_the_complete_hash_pair() {
    use p256::ecdsa::{signature::Signer, Signature};
    use sparq_vc::ecdsa::{p256_key, verify_p256, Error};
    use sparq_vc::{verify_ecdsa, verify_ecdsa_hash_data};

    let signing = p256::ecdsa::SigningKey::from_slice(&[17; 32]).unwrap();
    let point = signing.verifying_key().to_sec1_point(true);
    let key = p256_key(point.as_bytes()).unwrap();
    let (triples, ed_proof) = signed_fixture();
    assert!(matches!(
        verify_ecdsa(&triples, &ed_proof, point.as_bytes()),
        Err(VcError::UnsupportedProof(_))
    ));

    // The signature is valid ECDSA even for a truncated message. DI must reject it.
    for len in [63, 64, 65] {
        let message = vec![9; len];
        let sig: Signature = signing.sign(&message);
        let raw = sig.to_bytes();
        let expected = if len == 64 {
            Ok(())
        } else {
            Err(Error::VerificationFailed)
        };
        assert_eq!(verify_p256(&key, &message, &raw), expected);
        assert_eq!(
            verify_ecdsa_hash_data(point.as_bytes(), &message, &raw),
            expected
        );
        assert_eq!(
            verify_p256(&key, &message, &raw[..63]),
            Err(Error::MalformedSignature)
        );
    }
}

#[test]
fn compressed_p256_key_distinguishes_encodings_of_the_same_point() {
    use p256::ecdsa::VerifyingKey;
    use sparq_vc::ecdsa::{compressed_p256_key, p256_key, Error};

    let mut bytes =
        hex::decode("0360fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6").unwrap();
    let key = compressed_p256_key(&bytes).unwrap();
    let uncompressed = key.to_sec1_point(false);
    assert_eq!(p256_key(uncompressed.as_bytes()).unwrap(), key);
    assert_eq!(
        compressed_p256_key(uncompressed.as_bytes()),
        Err(Error::MalformedPublicKey)
    );
    bytes[0] = 5;
    assert_eq!(VerifyingKey::from_sec1_bytes(&bytes).unwrap(), key);
    assert_eq!(compressed_p256_key(&bytes), Err(Error::MalformedPublicKey));
    assert_eq!(p256_key(&bytes), Err(Error::MalformedPublicKey));
    bytes[0] = 2;
    bytes[1..].fill(0xff);
    assert_eq!(compressed_p256_key(&bytes), Err(Error::MalformedPublicKey));
}

#[test]
fn a_p384_key_has_one_of_the_two_sec1_encodings() {
    use p384::ecdsa::{signature::Signer, Signature, SigningKey, VerifyingKey};
    use sparq_vc::{ecdsa::Error, verify_ecdsa_hash_data};

    let signing = SigningKey::from_slice(&[17; 48]).unwrap();
    let key = signing.verifying_key();
    let message = [9; 96];
    let signature: Signature = signing.sign(&message);
    let verify = |key: &[u8]| verify_ecdsa_hash_data(key, &message, &signature.to_bytes());
    let mut compressed = key.to_sec1_point(true).as_bytes().to_vec();
    assert_eq!(verify(&compressed), Ok(()));
    assert_eq!(verify(key.to_sec1_point(false).as_bytes()), Ok(()));
    // The compact encoding leaves out the sign of y. The library reads it, Multikey has none.
    compressed[0] = 5;
    assert!(VerifyingKey::from_sec1_bytes(&compressed).is_ok());
    assert_eq!(verify(&compressed), Err(Error::MalformedPublicKey));
}

/// Zero is not a value that `r` or `s` can have, so the proof is malformed, not just wrong.
#[test]
fn verification_tells_a_malformed_ecdsa_signature_from_a_wrong_one() {
    use sparq_vc::{verify_ecdsa, ECDSA_RDFC_2019};

    let signing = p256::ecdsa::SigningKey::from_slice(&[17; 32]).unwrap();
    let point = signing.verifying_key().to_sec1_point(true);
    let (triples, mut proof) = signed_fixture();
    proof.cryptosuite = ECDSA_RDFC_2019.into();
    let mut verify = |signature: [u8; 64]| {
        proof.proof_value = format!("z{}", bs58::encode(signature).into_string());
        verify_ecdsa(&triples, &proof, point.as_bytes())
    };
    assert_bad_proof_value(verify([0; 64]), "invalid r || s");
    assert!(matches!(verify([1; 64]), Err(VcError::SignatureInvalid)));
}
