//! The evaluator model needs only the ECDSA module in the proof-methods workspace.
#![no_std]

#[cfg(feature = "ecdsa")]
pub use upstream::ecdsa;
