//! The TEE attestation method on the routing set
//! (`sparq_vcq_disclosed::fixtures::licence`), run natively on an ordinary
//! machine: the relation the Confidential Space workload and the Nitro
//! enclave run ([`protocol::evaluate`]), then a `gcp-confidential-space`
//! token for the statement digest and request nonce, then the verifier's
//! check ([`cs::verify_attested`]).
//!
//! No attestation service is involved. The token is signed locally with the
//! RS256 test key in `tests/fixtures/` and carries the claims of a
//! Confidential Space token, so the verifier does the work it does on a real
//! token; the token request to the launcher, which dominates the holder's time
//! on a Confidential VM, is not measured here. Use this driver for the
//! evaluation and verification costs and for the methods' admission, not for
//! end-to-end TEE latency.
//!
//! `cargo run --release -p sparq-vcq-tee --example measure_routing_native -- [reps]`
//!
//! Prints one `SPARQ-BENCH-RESULT ` line per query: `evaluation` (the
//! relation), `token_sign` (the local stand-in for the token request),
//! `holder` (their sum per repetition), `verifier` (token and statement
//! checks) in milliseconds, and `presentation_bytes` (statement and proof as
//! JSON) and `attestation_bytes`. A query the relation rejects is reported
//! with `admitted: false` and the reason. `REPS` (default 21) and
//! `SPARQ_BENCH_LABEL` as in the other drivers.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair, RsaPublicKeyComponents};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_vcq_disclosed::fixtures::licence::{self, Variant};
use sparq_vcq_tee::confidential_space::{
    self as cs, Jwks, TokenAttester, TokenRequest, TokenTransport, TrustPolicy,
};
use sparq_vcq_tee::protocol;

const RESULT_MARKER: &str = "SPARQ-BENCH-RESULT ";
const AUDIENCE: &str = "https://wineshop.example/";
const KID: &str = "local-test-key";
/// Stand-in for the approved image digest.
const DIGEST: &str = "sha256:4242424242424242424242424242424242424242424242424242424242424242";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_millis() as u64
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn key() -> RsaKeyPair {
    RsaKeyPair::from_pkcs8(include_bytes!("../tests/fixtures/rs256-test-a.pk8")).expect("test key")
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
struct LocalSigner {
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

fn stats(mut v: Vec<f64>) -> Value {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    json!({"median": at(0.5), "q1": at(0.25), "q3": at(0.75)})
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

fn main() {
    let reps: usize = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("REPS").ok())
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(21);
    let label = std::env::var("SPARQ_BENCH_LABEL").ok();
    let policy = TrustPolicy::new(jwks(&key()), AUDIENCE, vec![DIGEST.into()]);
    let mut attester = TokenAttester::new(
        AUDIENCE,
        LocalSigner {
            key: key(),
            rng: SystemRandom::new(),
        },
    );
    let mut counter = 0u64;
    for q in &licence::QUERIES {
        let credentials = vec![licence::credential(q.variant)];
        let mut line = json!({
            "set": "routing",
            "method": sparq_vcq_tee::METHOD_ID,
            "method_name": "tee-native",
            "platform": cs::PLATFORM,
            "attestation": "local RS256 test key (no attestation service)",
            "suite": "eddsa-rdfc-2022",
            "query": q.query.id,
            "question": q.question,
            "variant": match q.variant {
                Variant::Base => "base",
                Variant::AgeFlag => "age-flag",
            },
            "query_text": q.query.text,
            "credentials": 1,
            "issuers": 1,
        });
        let probe = licence::request(q.query.text, DatasetAuthority::HolderDeclared, [7; 32]);
        let salt = protocol::draw_salt().expect("draws a salt");
        match protocol::evaluate(&probe, credentials.clone(), salt) {
            Err(e) => {
                line["admitted"] = false.into();
                line["reason"] = e.0.into();
            }
            Ok(statement) => {
                let (mut evaluation, mut token_sign, mut holder, mut verifier) =
                    (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                let mut sizes = (0, 0);
                for _ in 0..reps {
                    counter += 1;
                    let nonce: [u8; 32] = Sha256::digest(counter.to_le_bytes()).into();
                    let request =
                        licence::request(q.query.text, DatasetAuthority::HolderDeclared, nonce);
                    let credentials = credentials.clone();
                    let salt = protocol::draw_salt().expect("draws a salt");
                    let start = Instant::now();
                    let statement =
                        protocol::evaluate(&request, credentials, salt).expect("evaluates");
                    let evaluated = ms(start);
                    let start = Instant::now();
                    let proof = protocol::attest(cs::PLATFORM, &request, &statement, &mut attester)
                        .expect("attests");
                    let signed = ms(start);
                    evaluation.push(evaluated);
                    token_sign.push(signed);
                    holder.push(evaluated + signed);
                    let statement_json = serde_json::to_vec(&statement).expect("JSON").len();
                    let proof_json = serde_json::to_vec(&proof).expect("JSON").len();
                    sizes = (statement_json + proof_json, proof.attestation.len());
                    let start = Instant::now();
                    let checked = std::hint::black_box(
                        cs::verify_attested(&request, &statement, &proof, &policy, now_ms())
                            .expect("verifies"),
                    );
                    verifier.push(ms(start));
                    drop(checked);
                }
                line["admitted"] = true.into();
                line["reps"] = reps.into();
                line["unit"] = "milliseconds".into();
                line["evaluation"] = stats(evaluation);
                line["token_sign"] = stats(token_sign);
                line["holder"] = stats(holder);
                line["verifier"] = stats(verifier);
                line["presentation_bytes"] = sizes.0.into();
                line["attestation_bytes"] = sizes.1.into();
                line["result"] = serde_json::to_value(&statement.result).expect("result");
            }
        }
        if let Some(label) = &label {
            line["label"] = label.as_str().into();
        }
        println!("{RESULT_MARKER}{line}");
    }
}
