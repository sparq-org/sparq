//! Platform `gcp-confidential-space`: token requests, round trips and
//! rejections against synthetic RS256 tokens. The two RSA keys in `fixtures/`
//! were generated locally for these tests and sign nothing else. Real tokens
//! are checked on a Confidential Space VM.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair, RsaPublicKeyComponents};
use serde_json::{Value, json};
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_proved_evaluator_model::authenticated_rdf::{self as auth, Request};
use sparq_vcq_disclosed::fixtures::{self, QUERIES};
use sparq_vcq_tee::confidential_space::{
    self as cs, Jwks, TokenAttester, TokenRequest, TokenTransport, TrustPolicy,
};
use sparq_vcq_tee::protocol::{self, Attester, EnclaveRequest, EnclaveResponse};
use sparq_vcq_tee::{Rejected, Statement, TeeProof, http, statement_digest};

const SALT: [u8; 32] = [0xa5; 32];
const NONCE: [u8; 32] = [7; 32];
const AUDIENCE: &str = "https://verifier.example/vcq";
const DIGEST: &str = "sha256:4242424242424242424242424242424242424242424242424242424242424242";
const KID: &str = "test-key-a";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn key(der: &[u8]) -> RsaKeyPair {
    RsaKeyPair::from_pkcs8(der).unwrap()
}

fn key_a() -> RsaKeyPair {
    key(include_bytes!("fixtures/rs256-test-a.pk8"))
}

fn key_b() -> RsaKeyPair {
    key(include_bytes!("fixtures/rs256-test-b.pk8"))
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn jwk(kid: &str, key: &RsaKeyPair) -> Value {
    let public = RsaPublicKeyComponents::<Vec<u8>>::from(key.public());
    json!({"kty": "RSA", "alg": "RS256", "use": "sig", "kid": kid,
           "n": b64(&public.n), "e": b64(&public.e)})
}

fn jwks() -> Jwks {
    Jwks::from_json(&serde_json::to_vec(&json!({"keys": [jwk(KID, &key_a())]})).unwrap()).unwrap()
}

fn policy() -> TrustPolicy {
    TrustPolicy::new(jwks(), AUDIENCE, vec![DIGEST.into()])
}

/// Signs `header.claims` with RS256 under `key`, whatever `header` says.
fn sign(key: &RsaKeyPair, header: &Value, claims: &Value) -> String {
    let input = format!(
        "{}.{}",
        b64(&serde_json::to_vec(header).unwrap()),
        b64(&serde_json::to_vec(claims).unwrap())
    );
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut signature,
    )
    .unwrap();
    format!("{input}.{}", b64(&signature))
}

fn header() -> Value {
    json!({"alg": "RS256", "kid": KID, "typ": "JWT"})
}

/// Claims shaped like a Confidential Space custom OIDC token.
fn claims(audience: &str, nonces: &[String], now_s: u64) -> Value {
    json!({
        "aud": audience,
        "iss": cs::ISSUER,
        "sub": "https://www.googleapis.com/compute/v1/projects/p/zones/z/instances/i",
        "iat": now_s,
        "nbf": now_s,
        "exp": now_s + 3600,
        "eat_nonce": nonces,
        "eat_profile": "https://cloud.google.com/confidential-computing/confidential-space/docs/reference/token-claims",
        "secboot": true,
        "oemid": 11129,
        "hwmodel": "GCP_AMD_SEV",
        "swname": "CONFIDENTIAL_SPACE",
        "swversion": ["250101"],
        "dbgstat": "disabled-since-boot",
        "submods": {
            "confidential_space": {"support_attributes": ["LATEST", "STABLE", "USABLE"]},
            "container": {
                "image_reference": "europe-west2-docker.pkg.dev/p/r/i@sha256:42",
                "image_digest": DIGEST,
                "restart_policy": "Never",
                "image_id": DIGEST,
                "env": {},
                "args": ["/usr/local/bin/sparq-vcq-tee-cs"],
            },
            "gce": {"zone": "europe-west2-a", "project_id": "p", "instance_name": "i"},
        },
        "google_service_accounts": ["workload@p.iam.gserviceaccount.com"],
    })
}

/// The launcher, signing what it is asked for with key A.
#[derive(Default)]
struct FakeLauncher {
    bodies: Vec<Vec<u8>>,
}

impl TokenTransport for FakeLauncher {
    fn post_token(&mut self, body: &[u8]) -> Result<Vec<u8>, String> {
        self.bodies.push(body.to_vec());
        let request: TokenRequest = serde_json::from_slice(body).map_err(|e| e.to_string())?;
        let claims = claims(&request.audience, &request.nonces, now_ms() / 1000);
        Ok(format!("{}\n", sign(&key_a(), &header(), &claims)).into_bytes())
    }
}

/// Records what the Nitro path asks the Nitro Secure Module to attest.
#[derive(Default)]
struct RecordingNsm(Vec<([u8; 32], [u8; 32])>);

impl Attester for RecordingNsm {
    fn attest(&mut self, user_data: &[u8; 32], nonce: &[u8; 32]) -> Result<Vec<u8>, Rejected> {
        self.0.push((*user_data, *nonce));
        Ok(vec![0])
    }
}

fn query(id: &str) -> &'static str {
    QUERIES.iter().find(|q| q.id == id).expect("query id").text
}

fn present(request: &Request, n: usize) -> (Statement, TeeProof) {
    let mut attester = TokenAttester::new(AUDIENCE, FakeLauncher::default());
    let statement = protocol::evaluate(request, fixtures::credentials(n), SALT).unwrap();
    let proof = protocol::attest(cs::PLATFORM, request, &statement, &mut attester).unwrap();
    (statement, proof)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn every_query_round_trips_for_one_and_four_credentials() {
    let policy = policy();
    for n in [1, 4] {
        for q in QUERIES {
            let request = fixtures::request(q.text, DatasetAuthority::HolderDeclared, NONCE);
            let (statement, proof) = present(&request, n);
            assert_eq!(proof.platform, "gcp-confidential-space");
            let (verified, attestation) =
                cs::verify_attested(&request, &statement, &proof, &policy, now_ms()).unwrap();
            assert_eq!(verified, statement);
            assert_eq!(attestation.key_id, KID);
            assert_eq!(attestation.hardware_model, "GCP_AMD_SEV");
            assert_eq!(attestation.image_digest, DIGEST);
            // Same statement as disclosed re-evaluation over the same input.
            let (disclosed, _) =
                sparq_vcq_disclosed::present(&request, fixtures::credentials(n), SALT).unwrap();
            assert_eq!(statement, disclosed, "{} n={n}", q.id);
        }
    }
}

#[test]
fn token_request_binds_what_the_nitro_path_binds() {
    for q in ["Q1", "Q4"] {
        let request = fixtures::request(query(q), DatasetAuthority::HolderDeclared, [0x3c; 32]);
        // Nitro: what the enclave hands the Nitro Secure Module.
        let mut nsm = RecordingNsm::default();
        let message = serde_json::to_vec(&EnclaveRequest {
            request: request.clone(),
            credentials: fixtures::credentials(1),
            salt: SALT,
        })
        .unwrap();
        let EnclaveResponse::Presentation { statement, proof } =
            protocol::handle(&message, &mut nsm)
        else {
            panic!("enclave rejected {q}");
        };
        assert_eq!(proof.platform, "aws-nitro");
        let [(user_data, nonce)] = nsm.0.as_slice() else {
            panic!("one attestation per request")
        };
        assert_eq!(*user_data, statement_digest(&statement));
        assert_eq!(*nonce, request.nonce);

        // Confidential Space: the body the workload posts to the launcher.
        let mut attester = TokenAttester::new(AUDIENCE, FakeLauncher::default());
        let cs_statement = protocol::evaluate(&request, fixtures::credentials(1), SALT).unwrap();
        assert_eq!(cs_statement, *statement);
        protocol::attest(cs::PLATFORM, &request, &cs_statement, &mut attester).unwrap();
        let [body] = attester.transport.bodies.as_slice() else {
            panic!("one token request per presentation")
        };
        let expected = format!(
            r#"{{"audience":"{AUDIENCE}","token_type":"OIDC","nonces":["{}","{}"]}}"#,
            hex(user_data),
            hex(nonce)
        );
        assert_eq!(std::str::from_utf8(body).unwrap(), expected);
        // Within the custom-token API's nonce bounds.
        let body: TokenRequest = serde_json::from_slice(body).unwrap();
        assert!(body.nonces.len() <= 6);
        assert!(body.nonces.iter().all(|n| (10..=74).contains(&n.len())));
    }
}

#[test]
fn rejections() {
    let policy = policy();
    let request = fixtures::request(query("Q2"), DatasetAuthority::HolderDeclared, NONCE);
    let (statement, proof) = present(&request, 1);
    let now = now_ms();
    let now_s = now / 1000;
    let nonces: Vec<String> = cs::token_nonces(&statement_digest(&statement), &NONCE).into();
    let good = claims(AUDIENCE, &nonces, now_s);
    let reject_at = |token: String, policy: &TrustPolicy, now: u64| {
        let proof = TeeProof {
            attestation: token.into_bytes(),
            ..proof.clone()
        };
        cs::verify(&request, &statement, &proof, policy, now)
            .unwrap_err()
            .0
    };
    let reject = |token: String| reject_at(token, &policy, now);
    let with = |path: &[&str], value: Value| {
        let mut claims = good.clone();
        let mut slot = &mut claims;
        for key in path {
            slot = &mut slot[*key];
        }
        *slot = value;
        sign(&key_a(), &header(), &claims)
    };
    let without = |name: &str| {
        let mut claims = good.clone();
        claims.as_object_mut().unwrap().remove(name);
        sign(&key_a(), &header(), &claims)
    };

    // The untouched token verifies, so each rejection below is its own.
    let valid = sign(&key_a(), &header(), &good);
    let accepted = TeeProof {
        attestation: valid.clone().into_bytes(),
        ..proof.clone()
    };
    assert_eq!(
        cs::verify(&request, &statement, &accepted, &policy, now).unwrap(),
        statement
    );

    // Algorithms other than RS256, including none and HMAC.
    for alg in ["none", "HS256", "RS512", "PS256", "ES256", "rs256"] {
        let header = json!({"alg": alg, "kid": KID});
        assert_eq!(
            reject(sign(&key_a(), &header, &good)),
            "attestation token is not signed with RS256",
            "{alg}"
        );
    }
    let unsigned = format!(
        "{}.{}.",
        b64(br#"{"alg":"none"}"#),
        b64(&serde_json::to_vec(&good).unwrap())
    );
    assert_eq!(
        reject(unsigned),
        "attestation token is not signed with RS256"
    );

    // Signatures: another key under the trusted key id, and a flipped bit.
    assert_eq!(
        reject(sign(&key_b(), &header(), &good)),
        "attestation token signature does not verify"
    );
    let mut flipped = valid.clone().into_bytes();
    let last = flipped.len() - 3;
    flipped[last] = if flipped[last] == b'A' { b'B' } else { b'A' };
    assert_eq!(
        reject(String::from_utf8(flipped).unwrap()),
        "attestation token signature does not verify"
    );
    // Claims changed after signing.
    let mut parts: Vec<String> = valid.split('.').map(str::to_owned).collect();
    let mut tampered = good.clone();
    tampered["hwmodel"] = json!("GCP_INTEL_TDX");
    parts[1] = b64(&serde_json::to_vec(&tampered).unwrap());
    assert_eq!(
        reject(parts.join(".")),
        "attestation token signature does not verify"
    );

    // Key ids: unknown, missing; and a critical header.
    let unknown = json!({"alg": "RS256", "kid": "test-key-b"});
    assert_eq!(
        reject(sign(&key_b(), &unknown, &good)),
        "attestation token key is not trusted"
    );
    assert_eq!(
        reject(sign(&key_a(), &json!({"alg": "RS256"}), &good)),
        "attestation token key is not trusted"
    );
    let critical = json!({"alg": "RS256", "kid": KID, "crit": ["exp"]});
    assert_eq!(
        reject(sign(&key_a(), &critical, &good)),
        "attestation token has a critical header"
    );

    // Issuer and audience.
    assert_eq!(
        reject(with(&["iss"], json!("https://accounts.google.com"))),
        "attestation token is from another issuer"
    );
    assert_eq!(
        reject(without("iss")),
        "attestation token is from another issuer"
    );
    assert_eq!(
        reject(with(&["aud"], json!("https://other.example"))),
        "attestation token is for another audience"
    );
    assert_eq!(
        reject(with(&["aud"], json!(["https://other.example"]))),
        "attestation token is for another audience"
    );
    assert!(
        cs::verify(
            &request,
            &statement,
            &TeeProof {
                attestation: with(&["aud"], json!(["https://other.example", AUDIENCE]))
                    .into_bytes(),
                ..proof.clone()
            },
            &policy,
            now
        )
        .is_ok()
    );

    // Validity window and freshness.
    assert_eq!(
        reject(with(&["exp"], json!(now_s - 1))),
        "attestation token has expired"
    );
    assert_eq!(
        reject_at(valid.clone(), &policy, (now_s + 3600) * 1000),
        "attestation token has expired"
    );
    assert_eq!(
        reject(with(&["nbf"], json!(now_s + 600))),
        "attestation token is not yet valid"
    );
    assert_eq!(
        reject(with(&["iat"], json!(now_s + 600))),
        "attestation is dated in the future"
    );
    assert_eq!(
        reject_at(valid.clone(), &policy, now + policy.max_age_ms + 120_000),
        "attestation is too old"
    );
    assert_eq!(
        reject(without("nbf")),
        "attestation token lacks iat, nbf or exp"
    );

    // Software, hardware, secure boot.
    assert_eq!(
        reject(with(&["swname"], json!("GCE"))),
        "attestation is not from Confidential Space"
    );
    assert_eq!(
        reject(with(&["hwmodel"], json!("GCP_SHIELDED_VM"))),
        "attestation hardware model is not accepted"
    );
    assert_eq!(
        reject(without("hwmodel")),
        "attestation hardware model is not accepted"
    );
    for model in ["GCP_AMD_SEV_ES", "GCP_INTEL_TDX"] {
        let token = with(&["hwmodel"], json!(model));
        let proof = TeeProof {
            attestation: token.into_bytes(),
            ..proof.clone()
        };
        let (_, attestation) =
            cs::verify_attested(&request, &statement, &proof, &policy, now).unwrap();
        assert_eq!(attestation.hardware_model, model);
    }
    let sev_only = TrustPolicy {
        hardware_models: vec!["GCP_AMD_SEV".into()],
        ..policy.clone()
    };
    assert_eq!(
        reject_at(with(&["hwmodel"], json!("GCP_INTEL_TDX")), &sev_only, now),
        "attestation hardware model is not accepted"
    );
    assert_eq!(
        reject(with(&["secboot"], json!(false))),
        "attestation is not from a secure-booted VM"
    );

    // The debug image: debugging enabled and no production support attribute.
    let mut debug = good.clone();
    debug["dbgstat"] = json!("enabled");
    debug["submods"]["confidential_space"]["support_attributes"] = json!([]);
    let debug = sign(&key_a(), &header(), &debug);
    assert_eq!(
        reject(debug.clone()),
        "attestation is from a VM with debugging enabled"
    );
    assert_eq!(
        reject(with(
            &["submods", "confidential_space", "support_attributes"],
            json!(["EXPERIMENTAL"])
        )),
        "attestation is not from a production Confidential Space image"
    );
    assert_eq!(
        reject(with(&["submods", "confidential_space"], json!({}))),
        "attestation is not from a production Confidential Space image"
    );
    let testing = TrustPolicy {
        allow_debug_image: true,
        ..policy.clone()
    };
    let debug_proof = TeeProof {
        attestation: debug.into_bytes(),
        ..proof.clone()
    };
    assert!(cs::verify(&request, &statement, &debug_proof, &testing, now).is_ok());

    // The workload image.
    let other_digest = format!("sha256:{}", "43".repeat(32));
    assert_eq!(
        reject(with(
            &["submods", "container", "image_digest"],
            json!(other_digest)
        )),
        "workload image is not accepted"
    );
    assert_eq!(
        reject(with(&["submods", "container"], json!({}))),
        "workload image is not accepted"
    );

    // Nonces: wrong, missing, swapped, a single string, extra.
    let wrong_digest = vec![hex(&[9; 32]), nonces[1].clone()];
    assert_eq!(
        reject(with(&["eat_nonce"], json!(wrong_digest))),
        "attestation does not bind the stated statement"
    );
    let wrong_nonce = vec![nonces[0].clone(), hex(&[9; 32])];
    assert_eq!(
        reject(with(&["eat_nonce"], json!(wrong_nonce))),
        "attestation does not bind the request nonce"
    );
    assert_eq!(
        reject(with(&["eat_nonce"], json!([nonces[1], nonces[0]]))),
        "attestation does not bind the stated statement"
    );
    for shape in [
        json!(nonces[0]),
        json!([nonces[0]]),
        json!([nonces[0], nonces[1], nonces[1]]),
        json!([]),
    ] {
        assert_eq!(
            reject(with(&["eat_nonce"], shape)),
            "attestation does not carry the statement and request nonces"
        );
    }
    assert_eq!(
        reject(without("eat_nonce")),
        "attestation does not carry the statement and request nonces"
    );
    // A changed statement no longer matches the first nonce.
    let mut changed = statement.clone();
    let sparq_proved_evaluator_model::v3::CanonicalResult::Select { rows, .. } =
        &mut changed.result
    else {
        panic!()
    };
    rows.pop();
    assert_eq!(
        cs::verify(&request, &changed, &accepted, &policy, now)
            .unwrap_err()
            .0,
        "attestation does not bind the stated statement"
    );

    // Framing.
    assert_eq!(reject("a.b".into()), "attestation is not a JWT");
    assert_eq!(reject(format!("{valid}.extra")), "attestation is not a JWT");
    assert_eq!(
        reject("x".repeat(cs::MAX_TOKEN_BYTES + 1)),
        "attestation token capacity"
    );
    assert_eq!(
        reject(format!("{}.e30.AA", b64(b"not json"))),
        "malformed attestation token header"
    );

    // Version, platform and signature mode; neither platform's verifier
    // accepts the other's proof.
    let v2 = TeeProof {
        version: 2,
        ..accepted.clone()
    };
    assert_eq!(
        cs::verify(&request, &statement, &v2, &policy, now)
            .unwrap_err()
            .0,
        "unsupported TEE proof version"
    );
    let nitro = TeeProof {
        platform: sparq_vcq_tee::PLATFORM.into(),
        ..accepted.clone()
    };
    assert_eq!(
        cs::verify(&request, &statement, &nitro, &policy, now)
            .unwrap_err()
            .0,
        "unsupported TEE platform"
    );
    let nitro_policy = sparq_vcq_tee::TrustPolicy {
        root: sparq_vcq_tee::nitro::aws_root_g1(),
        pcr0: vec![[0x42; 48]],
        max_age_ms: 300_000,
    };
    assert_eq!(
        sparq_vcq_tee::verify(&request, &statement, &accepted, &nitro_policy, now)
            .unwrap_err()
            .0,
        "unsupported TEE platform"
    );
    let mut revealed = request.clone();
    revealed.policy = revealed
        .policy
        .with_signature_mode(auth::SignatureMode::Revealed);
    assert_eq!(
        cs::verify(&revealed, &statement, &accepted, &policy, now)
            .unwrap_err()
            .0,
        "TEE attestation supports the hidden signature mode only"
    );
}

#[test]
fn launcher_failures_are_rejections() {
    struct Refusing;
    impl TokenTransport for Refusing {
        fn post_token(&mut self, _: &[u8]) -> Result<Vec<u8>, String> {
            Err("launcher answered 500: no token".into())
        }
    }
    struct Empty;
    impl TokenTransport for Empty {
        fn post_token(&mut self, _: &[u8]) -> Result<Vec<u8>, String> {
            Ok(b" \n".to_vec())
        }
    }
    let mut refusing = TokenAttester::new(AUDIENCE, Refusing);
    assert_eq!(
        refusing.attest(&[1; 32], &[2; 32]).unwrap_err().0,
        "Confidential Space launcher refused the token request"
    );
    assert_eq!(
        refusing.last_error.as_deref(),
        Some("launcher answered 500: no token")
    );
    let mut empty = TokenAttester::new(AUDIENCE, Empty);
    assert_eq!(
        empty.attest(&[1; 32], &[2; 32]).unwrap_err().0,
        "Confidential Space launcher returned no usable token"
    );
}

#[test]
fn key_sets_and_discovery() {
    let a = jwk(KID, &key_a());
    let b = jwk("test-key-b", &key_b());
    let parse =
        |keys: Value| Jwks::from_json(&serde_json::to_vec(&json!({ "keys": keys })).unwrap());

    let both = parse(json!([a, b])).unwrap();
    assert_eq!(both.key_ids().collect::<Vec<_>>(), [KID, "test-key-b"]);
    // Keys that cannot verify RS256 are skipped.
    let mut encryption = b.clone();
    encryption["use"] = json!("enc");
    let mut ps256 = b.clone();
    ps256["alg"] = json!("PS256");
    let ec = json!({"kty": "EC", "kid": "ec", "crv": "P-256", "x": "AA", "y": "AA"});
    let set = parse(json!([a, encryption, ps256, ec])).unwrap();
    assert_eq!(set.key_ids().collect::<Vec<_>>(), [KID]);
    // A key set that rotated key A out no longer verifies A's tokens.
    let request = fixtures::request(query("Q1"), DatasetAuthority::HolderDeclared, NONCE);
    let (statement, proof) = present(&request, 1);
    let rotated = TrustPolicy::new(parse(json!([b])).unwrap(), AUDIENCE, vec![DIGEST.into()]);
    assert_eq!(
        cs::verify(&request, &statement, &proof, &rotated, now_ms())
            .unwrap_err()
            .0,
        "attestation token key is not trusted"
    );

    assert_eq!(
        parse(json!([a, a])).unwrap_err().0,
        "JSON Web Key Set repeats a key id"
    );
    assert_eq!(
        parse(json!([])).unwrap_err().0,
        "JSON Web Key Set has no RS256 key"
    );
    let mut no_kid = a.clone();
    no_kid.as_object_mut().unwrap().remove("kid");
    assert_eq!(
        parse(json!([no_kid])).unwrap_err().0,
        "JSON Web Key lacks kid, n or e"
    );
    let mut padded = a.clone();
    padded["e"] = json!("AQAB==");
    assert_eq!(
        parse(json!([padded])).unwrap_err().0,
        "malformed JSON Web Key"
    );

    // The published discovery document's shape.
    let discovery = br#"{
      "issuer": "https://confidentialcomputing.googleapis.com",
      "jwks_uri": "https://www.googleapis.com/service_accounts/v1/metadata/jwk/signer@confidentialspace-sign.iam.gserviceaccount.com",
      "subject_types_supported": ["public"],
      "response_types_supported": ["id_token"],
      "id_token_signing_alg_values_supported": ["RS256"],
      "scopes_supported": ["openid"]
    }"#;
    assert_eq!(
        cs::jwks_uri(discovery).unwrap(),
        "https://www.googleapis.com/service_accounts/v1/metadata/jwk/signer@confidentialspace-sign.iam.gserviceaccount.com"
    );
    assert_eq!(
        cs::jwks_uri(br#"{"issuer":"https://accounts.google.com","jwks_uri":"https://x"}"#)
            .unwrap_err()
            .0,
        "OIDC discovery document is for another issuer"
    );
    assert_eq!(
        cs::jwks_uri(
            br#"{"issuer":"https://confidentialcomputing.googleapis.com","jwks_uri":"http://x"}"#
        )
        .unwrap_err()
        .0,
        "OIDC key set is not served over HTTPS"
    );
}

#[test]
fn http_framing() {
    assert_eq!(
        http::request(
            "POST",
            "localhost",
            "/v1/token",
            Some(("application/json", b"{}"))
        ),
        b"POST /v1/token HTTP/1.1\r\nHost: localhost\r\nUser-Agent: sparq-vcq-tee\r\n\
          Accept: application/json\r\nConnection: close\r\n\
          Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"
    );
    assert_eq!(
        http::parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabcdef").unwrap(),
        (200, b"abc".to_vec())
    );
    assert_eq!(
        http::parse_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\na;x=y\r\n0123456789\r\n0\r\n\r\n"
        )
        .unwrap(),
        (200, b"abc0123456789".to_vec())
    );
    assert_eq!(
        http::parse_response(b"HTTP/1.0 500 Internal Server Error\r\n\r\nno token").unwrap(),
        (500, b"no token".to_vec())
    );
    for broken in [
        &b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc"[..],
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
        b"SSH-2.0-OpenSSH\r\n\r\n",
        b"HTTP/1.1 2000 OK\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 3",
    ] {
        assert!(http::parse_response(broken).is_err());
    }
}
