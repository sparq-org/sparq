//! Inputs for native and actual V5 guest checks.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use sparq_proved_evaluator_model::{DatasetAuthority, authenticated_rdf::*};

fn witness(
    suite: Cryptosuite,
    issuer: String,
    verification_method: String,
    public_key: Vec<u8>,
    credential: SignedCredential,
) -> Witness {
    let policy = Policy::new(vec![AuthorizedKey {
        issuer,
        verification_method,
        public_key,
    }])
    .with_cryptosuite(suite);
    Witness {
        request: Request {
            version: VERSION,
            nonce: [5; 32],
            policy,
            authority: DatasetAuthority::HolderDeclared,
            query: "ASK { ?c <https://www.w3.org/2018/credentials#credentialSubject> ?s }".into(),
        },
        dataset: PrivateCredentials {
            salt: [6; 32],
            credentials: vec![credential],
        },
    }
}

// VC-JOSE-COSE examples omit the protected typ required here. Use an
// independently serialized header and a VC v2 object with an issuer object.
pub fn compact(typ: &str, claims: serde_json::Value) -> Witness {
    let key = SigningKey::from_slice(&[7; 32]).unwrap();
    let mut payload = serde_json::json!({
        "@context":["https://www.w3.org/ns/credentials/v2"],
        "issuer":{"id":"urn:authority"}, "type":"VerifiableCredential",
        "credentialSubject":{"id":"urn:subject","name":"Alex"}
    });
    payload
        .as_object_mut()
        .unwrap()
        .extend(claims.as_object().unwrap().clone());
    let header = format!(r#"{{ "kid":"urn:key","alg":"ES256","typ":"{typ}"}}"#);
    let document = B64.encode(payload.to_string());
    let proof_config = B64.encode(header);
    let signature: Signature = key.sign(format!("{proof_config}.{document}").as_bytes());
    witness(
        Cryptosuite::VcJwtEs256,
        "urn:authority".into(),
        "urn:key".into(),
        key.verifying_key()
            .to_encoded_point(true)
            .as_bytes()
            .to_vec(),
        SignedCredential {
            document,
            proof_config,
            signature: signature.to_bytes().to_vec(),
        },
    )
}

pub const EXPIRY_QUERY: &str = r#"ASK {
    ?c <https://www.w3.org/2018/credentials#validUntil> ?end .
    FILTER (?end > "2029-12-31T23:59:59Z"^^<http://www.w3.org/2001/XMLSchema#dateTime>)
}"#;

// Reuse the published vc-di-ecdsa and vc-di-bbs examples and their original
// base proof bytes from the answer adapter's vector corpus.
pub fn cases() -> Vec<Witness> {
    let mut jwt = compact("vc+jwt", serde_json::json!({"exp": 1_893_456_000}));
    jwt.request.query = EXPIRY_QUERY.into();
    let mut cases = vec![jwt];
    let vectors: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../../../../proof-methods/answers/tests/w3c.json"
    ))
    .unwrap();
    let bbs: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../proof-methods/answers/tests/w3c-bbs.json"
    ))
    .unwrap();
    let config = bbs["config"].as_str().unwrap();
    let bbs_method = config
        .split("verificationMethod> <")
        .nth(1)
        .unwrap()
        .split('>')
        .next()
        .unwrap();
    for v in vectors.iter().chain([&bbs]) {
        let document = v["document"].as_str().unwrap();
        let issuer = document
            .split("credentials#issuer> <")
            .nth(1)
            .unwrap()
            .split('>')
            .next()
            .unwrap();
        let (suite, method, public_key) = if let Some(method) = v["method"].as_str() {
            let hex = "0360fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6";
            let public = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            (Cryptosuite::EcdsaSd2023, method, public)
        } else {
            (
                Cryptosuite::Bbs2023,
                bbs_method,
                serde_json::from_value(bbs["public_key"].clone()).unwrap(),
            )
        };
        let proof_config = config
            .replace(bbs_method, method)
            .replace("bbs-2023", suite.name());
        let signature = B64
            .decode(v["base"].as_str().unwrap().strip_prefix('u').unwrap())
            .unwrap();
        cases.push(witness(
            suite,
            issuer.into(),
            method.into(),
            public_key,
            SignedCredential {
                document: document.into(),
                proof_config,
                signature,
            },
        ));
    }
    cases
}

#[allow(dead_code)] // Only some of the including tests use it.
pub fn controls(valid: &Witness) -> [Witness; 3] {
    let suite = valid.request.policy.cryptosuite;
    let mut changed = valid.clone();
    let document = &mut changed.dataset.credentials[0].document;
    *document = if suite == Cryptosuite::VcJwtEs256 {
        B64.encode(
            String::from_utf8(B64.decode(&*document).unwrap())
                .unwrap()
                .replace("Alex", "Alice"),
        )
    } else {
        document.replace("schema.org/image", "schema.org/photo")
    };
    assert_ne!(*document, valid.dataset.credentials[0].document);
    let mut altered = valid.clone();
    altered.dataset.credentials[0].signature[12] ^= 1;
    let mut wrong = valid.clone();
    wrong.request.policy.authorization[0].public_key[0] ^=
        if suite == Cryptosuite::Bbs2023 { 32 } else { 1 };
    validate_request(&wrong.request).unwrap();
    [changed, altered, wrong]
}
