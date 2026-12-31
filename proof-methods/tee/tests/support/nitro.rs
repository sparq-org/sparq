//! The Nitro test harness of `sparq-attest` as an [`Attester`], shared by the TEE
//! tests here and by the envelope tests of `sparq-zk-answers`.

#![allow(dead_code)]

#[path = "../../../../crates/sparq-attest/tests/support/nitro.rs"]
mod harness;

pub use harness::*;
use sparq_vcq_tee::protocol::Attester;
use sparq_vcq_tee::{Rejected, TrustPolicy};

impl TestNitro {
    pub fn policy(&self) -> TrustPolicy {
        TrustPolicy {
            root: self.root.clone(),
            pcr0: vec![PCR0],
            max_age_ms: MAX_AGE_MS,
        }
    }
}

impl Attester for TestNitro {
    fn attest(&mut self, user_data: &[u8; 32], nonce: &[u8; 32]) -> Result<Vec<u8>, Rejected> {
        Ok(self.sign(&self.payload(user_data, nonce), -35))
    }
}
