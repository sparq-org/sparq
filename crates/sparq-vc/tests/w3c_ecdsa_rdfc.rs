//! Published vc-di-ecdsa A.1 and A.3 proofs over the same alumni credential.
//! https://www.w3.org/TR/vc-di-ecdsa/#test-vectors
use sparq_vc::{verify_ecdsa, DataIntegrityProof, ProofConfig, ECDSA_RDFC_2019, PROOF_TYPE};

#[test]
fn published_ecdsa_proofs_require_the_correct_curve_document_and_options() {
    let doc = oxttl::NTriplesParser::new()
        .for_slice(include_bytes!(
            "../../sparq-zk/tests/fixtures/w3c-di-vectors/credential.nq"
        ))
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for (multikey, value) in [
        ("zDnaepBuvsQ8cpsWrVKw8fbpGpvPeNSjVPTWoq6cRqaYzBKVP",
         "zaHXrr7AQdydBk3ahpCDpWbxfLokDqmCToYm2dyWvpcFVyWooC2he63w1f7UNQoAMKdhaRtcnaE2KTo5o5vTCcfw"),
        ("z82LkuBieyGShVBhvtE2zoiD6Kma4tJGFtkAhxR5pfkp5QPw4LutoYWhvQCnGjdVn14kujQ",
         "z967Mvv5bxtmLNqTzPZ8KmJjFmFXaAKeQNzq7GWnQkMcLtaGSSmuozE5WtJ8PipMe178B1tE28K1vsJur9bGVJhz6jgSJsRHFSQeqgH8hhjcg8gZDFJC1b9FsR5ggNmDBqHv"),
    ] {
        let key = bs58::decode(&multikey[1..]).into_vec().unwrap()[2..].to_vec();
        let config = ProofConfig::new(format!("did:key:{multikey}#{multikey}"))
            .with_created("2023-02-24T23:36:38Z");
        let mut proof = DataIntegrityProof {
            proof_type: PROOF_TYPE.into(),
            cryptosuite: ECDSA_RDFC_2019.into(),
            config: config.clone(),
            proof_value: value.into(),
        };
        assert_eq!(verify_ecdsa(&doc, &proof, &key).unwrap().config, config);
        assert!(verify_ecdsa(&doc[1..], &proof, &key).is_err());
        let mut wrong = key.clone();
        wrong[0] ^= 1; // opposite y, still a valid SEC1 point
        assert!(verify_ecdsa(&doc, &proof, &wrong).is_err());
        proof.config.challenge = Some("altered".into());
        assert!(verify_ecdsa(&doc, &proof, &key).is_err());
        proof.config = config;
        proof.cryptosuite = sparq_vc::CRYPTOSUITE.into();
        assert!(verify_ecdsa(&doc, &proof, &key).is_err());
        proof.cryptosuite = ECDSA_RDFC_2019.into();
        let mut signature = bs58::decode(&value[1..]).into_vec().unwrap();
        signature[3] ^= 1;
        proof.proof_value = format!("z{}", bs58::encode(signature).into_string());
        assert!(verify_ecdsa(&doc, &proof, &key).is_err());
    }
}
