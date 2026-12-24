//! Synthetic Confidential Space tokens: a fake launcher that signs RS256
//! tokens with the local test keys in `fixtures/`, shared by the TEE tests
//! here and by the envelope tests of `sparq-zk-answers`.

#![allow(dead_code)]

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair, RsaPublicKeyComponents};
use serde_json::{Value, json};
use sparq_vcq_tee::confidential_space::{
    self as cs, Jwks, TokenRequest, TokenTransport, TrustPolicy,
};

pub const AUDIENCE: &str = "https://verifier.example/vcq";
pub const DIGEST: &str = "sha256:4242424242424242424242424242424242424242424242424242424242424242";
pub const KID: &str = "test-key-a";

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

pub fn key(der: &[u8]) -> RsaKeyPair {
    RsaKeyPair::from_pkcs8(der).unwrap()
}

pub fn key_a() -> RsaKeyPair {
    key(include_bytes!("../fixtures/rs256-test-a.pk8"))
}

pub fn key_b() -> RsaKeyPair {
    key(include_bytes!("../fixtures/rs256-test-b.pk8"))
}

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn jwk(kid: &str, key: &RsaKeyPair) -> Value {
    let public = RsaPublicKeyComponents::<Vec<u8>>::from(key.public());
    json!({"kty": "RSA", "alg": "RS256", "use": "sig", "kid": kid,
           "n": b64(&public.n), "e": b64(&public.e)})
}

pub fn jwks() -> Jwks {
    Jwks::from_json(&serde_json::to_vec(&json!({"keys": [jwk(KID, &key_a())]})).unwrap()).unwrap()
}

pub fn policy() -> TrustPolicy {
    TrustPolicy::new(jwks(), AUDIENCE, vec![DIGEST.into()])
}

/// Signs `header.claims` with RS256 under `key`, whatever `header` says.
pub fn sign(key: &RsaKeyPair, header: &Value, claims: &Value) -> String {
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

pub fn header() -> Value {
    json!({"alg": "RS256", "kid": KID, "typ": "JWT"})
}

/// Claims shaped like a Confidential Space custom OIDC token.
pub fn claims(audience: &str, nonces: &[String], now_s: u64) -> Value {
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
pub struct FakeLauncher {
    pub bodies: Vec<Vec<u8>>,
}

impl TokenTransport for FakeLauncher {
    fn post_token(&mut self, body: &[u8]) -> Result<Vec<u8>, String> {
        self.bodies.push(body.to_vec());
        let request: TokenRequest = serde_json::from_slice(body).map_err(|e| e.to_string())?;
        let claims = claims(&request.audience, &request.nonces, now_ms() / 1000);
        Ok(format!("{}\n", sign(&key_a(), &header(), &claims)).into_bytes())
    }
}
