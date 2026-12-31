//! Verifiers for platform attestation evidence.
//!
//! Each module checks who signed the evidence, when, and what it measures, and returns
//! the verified facts. What the evidence must bind (a nonce, a public key, a statement)
//! is the caller's to compare. Nothing here uses the network, reads a clock or consumes
//! evidence: a document verifies again until it is too old, so a caller that needs
//! single use issues a fresh nonce and accepts it once.
//!
//! Not externally audited.

#![forbid(unsafe_code)]

use std::fmt;

#[cfg(feature = "nitro")]
pub mod certificate;
#[cfg(feature = "confidential-space")]
pub mod confidential_space;
#[cfg(feature = "nitro")]
pub mod nitro;

/// Evidence was refused, with the check that failed. The text holds no part of the evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejected(pub &'static str);

impl fmt::Display for Rejected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for Rejected {}
