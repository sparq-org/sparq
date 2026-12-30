//! Local attestation fixture for the routing and issuance drivers.
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair, RsaPublicKeyComponents};
use serde_json::{Value, json};
use sparq_vcq_tee::confidential_space::{
    self as cs, Jwks, TokenAttester, TokenRequest, TokenTransport, TrustPolicy,
};
use std::time::{SystemTime, UNIX_EPOCH};
const AUDIENCE: &str = "https://wineshop.example/";
const KID: &str = "local-test-key";
/// Stand-in for the approved image digest.
const DIGEST: &str = "sha256:4242424242424242424242424242424242424242424242424242424242424242";

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_millis() as u64
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn key() -> RsaKeyPair {
    RsaKeyPair::from_pkcs8(include_bytes!(
        "../../../../crates/sparq-attest/tests/fixtures/rs256-test-a.pk8"
    ))
    .expect("test key")
}

fn jwks(key: &RsaKeyPair) -> Jwks {
    let public = RsaPublicKeyComponents::<Vec<u8>>::from(key.public());
    let set = json!({"keys": [{"kty": "RSA", "alg": "RS256", "use": "sig", "kid": KID,
        "n": b64(&public.n), "e": b64(&public.e)}]});
    Jwks::from_json(&serde_json::to_vec(&set).expect("JSON")).expect("key set")
}

/// Claims shaped like a Confidential Space custom token on an AMD SEV VM.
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

/// Answers the token request by signing it locally.
pub struct LocalSigner {
    key: RsaKeyPair,
    rng: SystemRandom,
}

impl TokenTransport for LocalSigner {
    fn post_token(&mut self, body: &[u8]) -> Result<Vec<u8>, String> {
        let request: TokenRequest = serde_json::from_slice(body).map_err(|e| e.to_string())?;
        let header = json!({"alg": "RS256", "kid": KID, "typ": "JWT"});
        let claims = claims(&request.audience, &request.nonces, now_ms() / 1000);
        let input = format!(
            "{}.{}",
            b64(&serde_json::to_vec(&header).map_err(|e| e.to_string())?),
            b64(&serde_json::to_vec(&claims).map_err(|e| e.to_string())?)
        );
        let mut signature = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &self.rng,
                input.as_bytes(),
                &mut signature,
            )
            .map_err(|e| e.to_string())?;
        Ok(format!("{input}.{}\n", b64(&signature)).into_bytes())
    }
}

pub fn setup() -> (TrustPolicy, TokenAttester<LocalSigner>) {
    let policy = TrustPolicy::new(jwks(&key()), AUDIENCE, vec![DIGEST.into()]);
    let attester = TokenAttester::new(
        AUDIENCE,
        LocalSigner {
            key: key(),
            rng: SystemRandom::new(),
        },
    );
    (policy, attester)
}
