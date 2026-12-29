//! The Confidential Space test tokens of `sparq-attest` behind a fake launcher, shared
//! by the TEE tests here and by the envelope tests of `sparq-zk-answers`.

#![allow(dead_code)]

#[path = "../../../../crates/sparq-attest/tests/support/confidential_space.rs"]
mod harness;

pub use harness::*;
use sparq_vcq_tee::confidential_space::{TokenRequest, TokenTransport};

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
