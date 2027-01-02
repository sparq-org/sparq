//! Which access control system decides requests on the Solid surface, and who is asking.
//!
//! Every path that authorizes goes through [`LdpState`](crate::ldp::handler::LdpState), which
//! holds one [`AccessControl`]. Web Access Control is the default and the only system a build
//! without the `acp` feature has, so no path can fall back from one system to the other.

#[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
use super::acp;
use super::mode::{acl_of, is_acl_resource};
use super::wac::{acl_candidates, AclCandidate, ResolvedAcl};
use crate::auth::VerifiedToken;
use crate::store::ReadPlan;

/// The access control system in force on the Solid surface.
#[derive(Default)]
pub enum AccessControl {
    /// Web Access Control: `.acl` documents.
    #[default]
    Wac,
    /// Access Control Policy: `.acr` documents, with the evaluated ones kept for reuse.
    #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
    Acp(acp::AcpViews),
}

impl AccessControl {
    /// The system an operator names: `wac` (also when empty) or `acp`, whose evaluated
    /// documents are cached under the parsed-ACL cache's `capacity` and `ttl_secs`. Any other
    /// value is an error, and so is `acp` in a build without that feature, so that a server
    /// never starts under another system than the one asked for.
    pub fn from_setting(name: &str, capacity: usize, ttl_secs: i64) -> Result<Self, String> {
        let _ = (capacity, ttl_secs);
        match name.trim() {
            "" | "wac" => Ok(Self::Wac),
            #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
            "acp" => Ok(Self::Acp(acp::AcpViews::new(capacity, ttl_secs))),
            #[cfg(not(all(feature = "acp", not(target_arch = "wasm32"))))]
            "acp" => Err("this server was built without the `acp` feature".into()),
            other => Err(format!(
                "unknown access control system `{other}`: use wac or acp"
            )),
        }
    }

    /// The name [`from_setting`](Self::from_setting) reads.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Wac => "wac",
            #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
            Self::Acp(_) => "acp",
        }
    }

    /// Whether `iri` names an access control document, which only Control may read or write. Under
    /// ACP that covers `.acl` as well: such a document decides nothing there, but it is what WAC
    /// would read if the operator switched back.
    pub fn is_control_document(&self, iri: &str) -> bool {
        match self {
            Self::Wac => is_acl_resource(iri),
            #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
            Self::Acp(_) => acp::is_control_document(iri),
        }
    }

    /// The control documents that can govern `target`, nearest first.
    pub(crate) fn candidates(&self, base_url: &str, target: &str) -> Vec<AclCandidate> {
        match self {
            Self::Wac => acl_candidates(base_url, target),
            #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
            Self::Acp(_) => acp::candidates(base_url, target),
        }
    }

    /// The IRI a resource's own rules are stored at, which go with it when it is deleted. Unlike
    /// [`control_document_of`](Self::control_document_of) it never names what `iri` is itself, or
    /// what another document governs, so deleting a control document takes nothing else along.
    pub(crate) fn own_rules(&self, iri: &str) -> String {
        match self {
            Self::Wac => acl_of(iri),
            #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
            Self::Acp(_) => format!("{iri}{}", acp::ACR_SUFFIX),
        }
    }

    /// The access control document advertised for `iri` (`Link: rel="acl"`). An `.acr` is
    /// governed by itself, so under ACP it is its own.
    pub fn control_document_of(&self, iri: &str) -> String {
        match self {
            Self::Wac => acl_of(iri),
            #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
            Self::Acp(_) => format!("{}{}", acp::protected_resource(iri), acp::ACR_SUFFIX),
        }
    }
}

/// Who asks, as far as an access control system can tell requesters apart. The WebID, client and
/// issuer come from the verified access token, never from the request; `origin` is the request's
/// `Origin` header, which only WAC reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct Caller<'a> {
    /// `None` for an anonymous request.
    pub web_id: Option<&'a str>,
    pub client: Option<&'a str>,
    pub issuer: Option<&'a str>,
    pub origin: Option<&'a str>,
}

impl<'a> Caller<'a> {
    pub fn new(token: &'a VerifiedToken, origin: Option<&'a str>) -> Self {
        Self {
            web_id: token.web_id.as_deref(),
            #[cfg(not(target_arch = "wasm32"))]
            client: token.client_id.as_deref(),
            #[cfg(target_arch = "wasm32")]
            client: None,
            #[cfg(not(target_arch = "wasm32"))]
            issuer: token.issuer.as_deref(),
            #[cfg(target_arch = "wasm32")]
            issuer: None,
            origin,
        }
    }
}

/// A requester remembered past the request that authenticated it: every later check for a
/// notification socket is made for the identity that subscribed, client and issuer included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscriber {
    pub web_id: String,
    pub client: Option<String>,
    pub issuer: Option<String>,
}

impl Subscriber {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn caller<'a>(&'a self, origin: Option<&'a str>) -> Caller<'a> {
        Caller {
            web_id: Some(&self.web_id),
            client: self.client.as_deref(),
            issuer: self.issuer.as_deref(),
            origin,
        }
    }
}

impl From<&str> for Subscriber {
    fn from(web_id: &str) -> Self {
        Self {
            web_id: web_id.to_string(),
            client: None,
            issuer: None,
        }
    }
}

/// The rules found for one resource. A notification of a delete keeps them, to decide who is told.
pub(crate) enum InForce {
    Wac(ResolvedAcl),
    /// `None` when no ACR governs the resource.
    #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
    Acp(Option<acp::Standing>),
}

/// One combined metadata round-trip for a decision: the control documents that can govern a
/// resource, and what the store said about them.
pub(crate) struct Planned {
    pub(crate) candidates: Vec<AclCandidate>,
    pub(crate) plan: ReadPlan,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_selects_the_system_it_names_or_none() {
        let name = |setting| AccessControl::from_setting(setting, 8, 300).map(|s| s.name());
        assert_eq!(name("wac"), Ok("wac"));
        assert_eq!(name(" "), Ok("wac"));
        for unknown in ["ACP", "acl", "none", "wac,acp"] {
            assert!(name(unknown).is_err(), "{unknown}");
        }
        let acp = name("acp");
        if cfg!(all(feature = "acp", not(target_arch = "wasm32"))) {
            assert_eq!(acp, Ok("acp"));
        } else {
            assert!(acp.unwrap_err().contains("without the `acp` feature"));
        }
    }
}
