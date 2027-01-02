// MS-G2 (sq-8wbn): make `// SAFETY:` mandatory on every first-party unsafe block.
#![warn(clippy::undocumented_unsafe_blocks)]
//! # sparq-zk-compose: host side of the shared Noir circuits
//!
//! The circuits are in `zk/compose/`. This crate makes their inputs, runs nargo and
//! bb, and checks results:
//!
//! - [`driver`] compiles a package, proves and verifies it with nargo and bb.
//! - `result` (feature `successful-results`) proves the whole answer of a query over
//!   signed credentials in one circuit, and checks such a proof. [`planner`] says what
//!   the answer discloses.
//! - [`derivation`], [`sameas`] and [`n3`] are the host side of the inference circuits.
//!   The crate `sparq-zk-inference` makes their inputs from proofs of the reasoner.
//! - [`issuer`], [`holder`] and [`revocation`] build the Merkle roots and witnesses of
//!   issuer keys, holder keys and status lists. [`method_auth`] recovers the commitment
//!   method that an issuer signed, and [`nonce`] keeps single-use nonces.
//!
//! Core and default builds and the lean wasm package do not depend on this crate. The
//! driver is native only. Result preparation and reconstruction also compile for wasm32.
//!
//! The older verifier, which joined one proof per query part through a manifest, is in
//! <https://github.com/sparq-org/sparq-zk-compose-archive>.

pub mod derivation;
#[cfg(not(target_arch = "wasm32"))]
pub mod driver;
pub mod holder;
pub mod issuer;
pub mod method_auth;
pub mod n3;
pub mod nonce;
pub mod planner;
#[cfg(feature = "successful-results")]
pub mod result;
pub mod revocation;
pub mod sameas;
// beadzkp-13.5: private exact pinned-toolchain version matcher.
#[cfg(not(target_arch = "wasm32"))]
mod toolchain;
pub mod types;

#[cfg(not(target_arch = "wasm32"))]
pub use nonce::FileSeenNonces;
pub use nonce::{InMemorySeenNonces, SeenNonces, VerifierNonce};

// The LIVE-toolchain gate for the `#[cfg(test)]` tests that live in `src/` (the
// prover-backed ones in `driver.rs` and `result.rs`). A `src` test module cannot
// reach `tests/support`, so the SAME FILE is compiled in here with `#[path]` rather
// than copied: there is one gate source for this crate and it cannot drift.
// `scripts/check-zk-toolchain-gate.py` enforces this exact declaration.
#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
