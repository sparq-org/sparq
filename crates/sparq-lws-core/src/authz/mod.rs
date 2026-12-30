// AUTHORED-BY Claude Opus 4.8
//! Web Access Control (WAC) authorization.
//!
//! The local, in-Rust WAC engine — a semantic port of prod-solid-server `src/authz/` (NOT a code
//! copy). It supersedes the interim pre-WAC posture in [`crate::ldp::handler`] with real per-resource
//! `.acl` evaluation:
//!
//! - [`mode`] — the four access modes + the HTTP-method → required-mode mapping (`.acl` ⇒ Control).
//! - [`acl`] — rule-matching: a parsed `.acl` graph (`oxrdf::Triple`s, parsed via `oxttl`/`sparq-jsonld`,
//!   NEVER hand-parsed) → the modes granted to a requester under an `accessTo`/`default` scope.
//! - [`wac`] — the authorizer: own-ACL-else-nearest-ancestor-`acl:default` resolution (child→root,
//!   fail-closed), the allow/deny [`Decision`] with the 401-vs-403 split, and the
//!   effective-permissions computation for `WAC-Allow`.
//! - [`system`] — which system decides ([`AccessControl`]: WAC, or ACP behind the `acp` feature) and
//!   who asks ([`Caller`]).
//! - `acp` (feature `acp`) — Access Control Policy: loads the `.acr` documents that can govern a
//!   resource and asks `sparq-solid` to decide.
//! - [`wac_allow`] — the `WAC-Allow` response-header serialiser.
//!
//! ## Architecture note (the maintainer's directive)
//! In the production architecture WAC evaluation is SPARQ-authoritative (the ACL graph in SPARQ is the
//! source of truth, gated on `sparq#992`). In this slice — which runs on the in-memory store doubles —
//! the engine reads each `.acl` resource THROUGH the [`Store`](crate::store::Store) seam and evaluates
//! it locally. When the SPARQ access-control design lands, the per-resource decision moves behind the
//! same [`WacAuthorizer`] seam (ask SPARQ for the decision instead of reading +
//! evaluating the `.acl` here) with no change to the handler wiring.

pub mod acl;
// Access Control Policy over `.acr` documents (`acp`). Native-only: the wasm request core keeps
// the policy engine out.
#[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
pub mod acp;
pub mod mode;
// The opt-in ODRL policy gate seam on the read/query path (`odrl-authz`, sq-elg47) — see the
// module's own docs. Native-only: the wasm request core keeps the policy layer out.
#[cfg(all(feature = "odrl-authz", not(target_arch = "wasm32")))]
pub mod odrl;
pub mod system;
// sq-hed3q: the opt-in trust-graph admission seam (`trust-graph`) — a PURE library
// function, deliberately NOT wired into the LDP handler, so enabling the feature changes no
// request's outcome. Native-only, mirroring the ODRL gate: the wasm request core keeps the
// trust-graph estate out of its dependency graph.
#[cfg(all(feature = "trust-graph", not(target_arch = "wasm32")))]
pub mod trust_admit;
pub mod wac;
pub mod wac_allow;

pub use acl::{AclScope, Requester};
pub use mode::{
    is_acl_resource, mode_for_operation, names_control_document, write_also_requires_control,
    AccessMode,
};
pub use system::{AccessControl, Caller, Subscriber};
pub use wac::{AclCandidate, Decision, ReadDecision, WacAuthorizer};
pub use wac_allow::{wac_allow_header, EffectivePermissions};

/// Tells the operator that the stored access control or group document `iri` does not parse, so
/// that it grants nothing: once for each document, and for at most 1,024 of them, because every
/// request that needs it gets here. Returns whether it was told now.
fn report_unparsed(iri: &str, error: &crate::error::ServerError) -> bool {
    static TOLD: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    let first = told.len() < 1024 && told.insert(iri.to_owned());
    if first {
        let error = error.to_string();
        eprintln!("  WARNING: {iri:?} does not parse, so it grants no access: {error:?}");
    }
    first
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_document_that_does_not_parse_is_reported_once() {
        let error = crate::error::ServerError::NotFound;
        assert!(super::report_unparsed("https://pod.example/told/.acl", &error));
        assert!(!super::report_unparsed("https://pod.example/told/.acl", &error));
        assert!(super::report_unparsed("https://pod.example/told/2.acl", &error));
    }
}
