//! issue #992 Phase-1 — the per-resource WAC **decision** layer
//! (beads sq-snopa.1 / .2 / .3). Where the rest of this crate filters *graphs* (the
//! authorization *oracle*: `accessible` / `query_as` / `update_as`), this module answers
//! the one question an LDP resource server asks per request: **"may principal X do mode M
//! on resource R?"** — as a typed [`WacDecision`], with the governing ACL + scope and a
//! fail-closed load/error [`AclStatus`].
//!
//! It builds ENTIRELY on the existing machinery — [`crate::AuthIndex::accessible`] for the
//! verdict, the loader's container-chain walk (`loader::parent_iri`) for ACL discovery —
//! and adds no dependency, so it is an always-present public API (no cargo gate), mirroring
//! [`crate::PodStore::wac_allow`].
//!
//! # Stability — **API tier-1 (proposed-stable)**
//!
//! The per-resource decision surface ([`crate::PodStore::decide`] / `decide_batch` /
//! `resolve_acl` / [`crate::PodStore::wac_allow`], with [`WacDecision`] / [`AclStatus`] /
//! [`AclScope`] / [`EffectiveAcl`]) is proposed **tier-1** (semver-stable) in the [API
//! stability & deprecation policy]. The freeze is **pending maintainer ratification**
//! (issue #1346 P0 / #1248); the marker asserts a *proposal*, not an active guarantee.
//! This is the authorization-**decision** surface only — it does not authenticate and makes
//! no cryptographic claim (a `Session` is a caller-asserted claim; see the crate README).
//!
//! [API stability & deprecation policy]: https://github.com/sparq-org/sparq/blob/main/docs/api-stability.md
//!
//! # Security posture — fail-CLOSED, never fail-OPEN (FR-6, sq-snopa.2)
//!
//! This is authorization decision logic; the cardinal rule is **any uncertainty ⇒ deny**.
//! Every error/absence path resolves to `allow == false`, with a typed [`AclStatus`] the
//! server maps to an HTTP status — but the deny is independent of the status, so a caller
//! that ignores the status STILL fails closed. The grant verdict reuses
//! [`crate::AuthIndex::accessible`], which is itself fail-closed (an un-materialized view,
//! a grant-less session, or a reserved-encoding session value all degrade to the empty
//! set), so a `decide` allow can never be wider than the oracle would grant.

use crate::authindex::Mode;
use crate::loader::{parent_iris, ACL_SUFFIX, ACR_SUFFIX};
use crate::{AuthIndex, Session, AUTH_GRAPH};
use oxrdf::{NamedNode, Term};
use sparq_core::Graph;

/// Where a governing ACL grant applies relative to the resource it governs — the WAC
/// `acl:accessTo` / `acl:default` distinction (FR-7, sq-snopa.3), surfaced for
/// debuggability ([`AclScope::as_acl_predicate`]) and the `Link: rel="acl"` surface
/// ([`WacDecision::acl_link_header`], FR-5, sq-snopa.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AclScope {
    /// The resource has its **own** access-control document (`<R> + ".acl"`/`".acr"`),
    /// and authorizations there target it directly (WAC `acl:accessTo <R>`).
    AccessTo,
    /// No own ACL; the governing document is the **nearest ancestor container's** ACL,
    /// inherited via WAC `acl:default` (Solid container-`default` inheritance).
    Default,
}

impl AclScope {
    /// The WAC predicate IRI this scope corresponds to — `acl:accessTo` for
    /// [`AclScope::AccessTo`], `acl:default` for [`AclScope::Default`] (FR-5, sq-snopa.4).
    /// Surfaced for debuggability and structured logs: a server can record *why* an ACL
    /// governs a resource (its own vs an inherited container default) by the exact WAC term.
    pub fn as_acl_predicate(self) -> &'static str {
        match self {
            AclScope::AccessTo => "http://www.w3.org/ns/auth/acl#accessTo",
            AclScope::Default => "http://www.w3.org/ns/auth/acl#default",
        }
    }
}

/// The typed fail-closed load/error contract for a decision (FR-6, sq-snopa.2).
///
/// Carries over the hard-won fail-OPEN lessons: it lets a resource server distinguish a
/// *definitive* deny (map to **403**) from a *retryable* one (map to **503**) —
/// **without ever failing open**. The [`WacDecision::allow`] flag is `false` for every
/// status except [`AclStatus::Resolved`], and `Resolved` only ever carries the verdict
/// the materialized auth view actually supports. A server that ignores `status` entirely
/// still gets the correct allow/deny; `status` only refines the *HTTP code*.
///
/// # The uniform **403**: a known limitation, NOT a permitted stricter choice (sq-qonip)
///
/// `AclStatus` deliberately carries **no** authentication state — this crate takes an
/// already-resolved [`crate::Session`] and answers a graph-set question, leaving the
/// 401-vs-403 split to the HTTP shell (`research/sparq-solid-scope.md` § *Scope boundary —
/// what stays in PSS no matter what*). The shipped shell (`sparq-server`'s `solid-authz`
/// `deny_status_code`) accordingly maps every definitive deny to a **403**, whether or not
/// the requester presented a WebID.
///
/// That uniform 403 is fine for its current caller, `POST /authz/decide`, which *reports* a
/// decision rather than serving a protected resource (the API caller's own authentication is
/// gated separately and does answer 401 + `WWW-Authenticate`). It is **not** conformant on an
/// LDP resource-serving path: the [Solid Protocol](https://solidproject.org/TR/protocol)
/// § *Authentication* requires a server to answer a request that lacks the credentials a
/// protected resource needs with **401** (unless 404 is preferred for security reasons), and
/// Solid-OIDC requires the accompanying `WWW-Authenticate` challenge so the client can start
/// authentication. A resource server built on this crate MUST add that lane from its own
/// authentication state; reusing `deny_status_code` unchanged there is a known
/// non-conformance, not a stricter-but-permitted alternative.
///
/// Fail-closed is orthogonal and unaffected: the HTTP code only ever refines a deny that is
/// already `allow == false`, so withholding the challenge cannot widen a deny into a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AclStatus {
    /// A governing ACL was discovered and the auth view is loaded: the decision is
    /// **authoritative**. `allow` is the real verdict. (An authoritative *deny* — the
    /// principal simply lacks the mode — is also `Resolved`; map it to **403**.)
    Resolved,
    /// No governing ACL is available: the resource name exceeds the view's byte or
    /// depth cap, or no ACL exists anywhere up the container chain (the resource is
    /// **un-protected by any discoverable ACL**). Fail-closed ⇒ `allow == false`. A
    /// Solid server treats this as a definitive deny — the shipped shell maps it to **403**
    /// for every requester, though an LDP resource server owes an *anonymous* one the
    /// Solid-required **401** challenge instead (see the enum docs).
    NoAcl,
    /// A governing ACL was discovered, but the authorization view is **not loaded**
    /// (`materialize_wac` / `materialize_acp` has not been run, so no verdict can be
    /// computed). Fail-closed ⇒ `allow == false`. This is a *transient/operational*
    /// condition, not a permission denial — map to a **retryable 503**.
    Unloaded,
    /// A **typed transient error** occurred while deciding (e.g. a malformed resource
    /// IRI the server passed in). Fail-closed ⇒ `allow == false`. Map to a **retryable
    /// 503** — the request is not necessarily forbidden, the decision just could not be
    /// computed *this time*.
    Transient,
}

impl AclStatus {
    /// Whether this status denotes a **retryable** (operational/transient) condition a
    /// server should map to **503**, rather than a definitive permission outcome (the
    /// shipped shell's **403**; see the enum docs for the **401** an LDP resource server
    /// owes an anonymous requester instead). Convenience for the resource-server status
    /// mapping; `Unloaded` and `Transient` are retryable, `Resolved` and `NoAcl` are
    /// definitive. Fail-closed is orthogonal — every non-`Resolved` status still carries
    /// `allow == false`.
    pub fn is_retryable(self) -> bool {
        matches!(self, AclStatus::Unloaded | AclStatus::Transient)
    }
}

/// The effective governing ACL for a resource: the discovered ACL document IRI plus the
/// scope by which it governs (FR-7, sq-snopa.3). Produced by
/// [`crate::PodStore::resolve_acl`] in ONE indexed pass over the dataset's named graphs —
/// no per-ancestor round-trips.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EffectiveAcl {
    /// The discovered access-control document IRI (`<R>.acl` for an own ACL, or the
    /// nearest ancestor container's `<C>.acl` for an inherited one).
    pub acl: NamedNode,
    /// Whether the ACL governs `R` directly (`acl:accessTo`) or by container inheritance
    /// (`acl:default`).
    pub scope: AclScope,
}

/// A per-request access-control decision for one `(principal, resource, mode)` (FR-1,
/// sq-snopa.1).
///
/// The point-query analogue of the graph-filtering oracle: a Solid resource server hands
/// this straight to its request pipeline. It is **fail-closed by construction** — see the
/// module docs and [`AclStatus`]. The grant verdict reuses
/// [`crate::AuthIndex::accessible`] (the same `∪ allow ∖ ∪ deny` per-mode set), so a
/// `decide` allow is never wider than what `accessible` / `query_as` would grant.
///
/// **API tier-1 (proposed-stable)** — the return type of the proposed semver-stable
/// per-resource decision surface; see the module docs and the [API stability policy].
///
/// [API stability policy]: https://github.com/sparq-org/sparq/blob/main/docs/api-stability.md
///
/// # Examples
///
/// ```
/// use sparq_solid::{AclScope, AclStatus, Mode, PodStore, Session};
///
/// let nquads = r#"
/// <https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello" <https://pod.ex/notes/n1> .
/// <https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
/// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
/// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
/// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
/// "#;
/// let mut store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
/// store.materialize_wac()?;
///
/// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
/// let d = store.decide(&alice, "https://pod.ex/notes/n1", Mode::Read);
/// assert!(d.allow);
/// assert_eq!(d.status, AclStatus::Resolved);
/// assert_eq!(d.scope, Some(AclScope::Default)); // inherited from the root `.acl`
/// assert!(d.granted_modes.contains(&Mode::Read));
/// // alice has only Read — Write is an authoritative deny, NOT a transient one.
/// let dw = store.decide(&alice, "https://pod.ex/notes/n1", Mode::Write);
/// assert!(!dw.allow);
/// assert_eq!(dw.status, AclStatus::Resolved);
/// # Ok::<(), String>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WacDecision {
    /// The verdict for the requested mode. **Fail-closed**: `false` for every non-`Resolved`
    /// status, and `false` whenever the principal lacks the mode.
    pub allow: bool,
    /// Every mode the principal holds on the resource (sorted, deduped) — so the server can
    /// build a `WAC-Allow` advertisement or a 403 body from one decision. Empty unless
    /// `status == Resolved`.
    pub granted_modes: Vec<Mode>,
    /// The governing ACL document IRI, when one was discovered (FR-7). `None` when
    /// `status == NoAcl` (no ACL anywhere in the chain), or on a `Transient` error.
    pub governing_acl: Option<NamedNode>,
    /// How the governing ACL applies — `AccessTo` (own ACL) or `Default` (inherited).
    /// `Some` exactly when `governing_acl` is `Some`.
    pub scope: Option<AclScope>,
    /// The typed fail-closed load/error status (FR-6). Drives the server's HTTP mapping;
    /// the allow/deny itself is already correct regardless of it.
    pub status: AclStatus,
}

impl WacDecision {
    /// A fail-closed deny with the given status and no governing ACL — the single
    /// constructor for every uncertainty path, so deny-by-default is impossible to forget.
    fn deny(status: AclStatus) -> WacDecision {
        WacDecision { allow: false, granted_modes: Vec::new(), governing_acl: None, scope: None, status }
    }

    /// The Solid [`Link: rel="acl"`](https://solidproject.org/TR/protocol#acl-resource)
    /// response-header **value** advertising the governing ACL document, as an RFC 8288
    /// link-value: `<acl-iri>; rel="acl"` (FR-5, sq-snopa.4). This is the discoverability
    /// surface a resource server emits alongside [`crate::PodStore::wac_allow`] so a client
    /// can fetch/edit the effective ACL — built straight from the provenance FR-1 already
    /// puts on the decision, so it can never point at a document discovery did not find.
    ///
    /// **`None` when no governing ACL was discovered** (`status == NoAcl`, or a `Transient`
    /// error): there is no ACL to advertise, so nothing is emitted. Fail-closed — the link
    /// surfaces *where* the governing ACL is, never a verdict, so it is safe on a deny.
    /// `Some` exactly when [`WacDecision::governing_acl`] is `Some` (including `Unloaded`,
    /// where the ACL was discovered but the view is not yet materialized).
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{Mode, PodStore, Session};
    ///
    /// let nquads = r#"
    /// <https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hi" <https://pod.ex/notes/n1> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
    /// "#;
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
    /// store.materialize_wac()?;
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// let d = store.decide(&alice, "https://pod.ex/notes/n1", Mode::Read);
    /// assert_eq!(d.acl_link_header().as_deref(), Some(r#"<https://pod.ex/.acl>; rel="acl""#));
    /// // No ACL anywhere ⇒ no link to advertise.
    /// let none = store.decide(&alice, "https://other.ex/x", Mode::Read);
    /// assert!(none.acl_link_header().is_none());
    /// # Ok::<(), String>(())
    /// ```
    pub fn acl_link_header(&self) -> Option<String> {
        // POSITIONAL format args (CodeQL rust/unused-variable false positive).
        self.governing_acl
            .as_ref()
            .map(|acl| format!("<{}>; rel=\"acl\"", acl.as_str()))
    }
}

/// A read-only structural index of a dataset's named graphs: which IRIs are control
/// documents (`.acl`/`.acr`), keyed by target IRI, and whether the auth view is loaded.
/// Prepared once per materialized view and reused by point and batch decisions;
/// unmaterialized stores build it lazily.
pub(crate) struct AclIndex {
    /// Name caps captured with this view, independently of the next build's budget.
    budget: crate::AuthBudget,
    /// Control targets within the view's resource name caps, with `.acl` precedence.
    control: rustc_hash::FxHashMap<String, NamedNode>,
    /// Longest target of a stored control document, excluding its suffix.
    max_target_len: usize,
    /// Deepest indexed target, measured in the resource enumeration's containers.
    max_target_depth: usize,
    #[cfg(test)]
    lookup_bytes: std::sync::atomic::AtomicUsize,
    /// Whether the materialized auth view (`<urn:sparq:auth>`) is present in the dataset.
    materialized: bool,
}

impl AclIndex {
    /// Index the dataset's named-graph names in one pass.
    pub(crate) fn build(graph: &Graph, budget: crate::AuthBudget) -> AclIndex {
        let mut control = rustc_hash::FxHashMap::default();
        let mut max_target_len = 0;
        let mut max_target_depth = 0;
        let mut materialized = false;
        for (name, _) in graph.named() {
            let Term::NamedNode(n) = name else { continue };
            let iri = n.as_str();
            if iri == AUTH_GRAPH {
                materialized = true;
            } else if let Some(target) = iri
                .strip_suffix(ACL_SUFFIX)
                .or_else(|| iri.strip_suffix(ACR_SUFFIX))
            {
                // A resource admitted to this view cannot name a longer target.
                if target.len() > budget.max_resource_iri_bytes {
                    continue;
                }
                let depth = parent_iris(target)
                    .take(budget.max_resource_path_depth.saturating_add(1))
                    .count();
                if depth > budget.max_resource_path_depth {
                    continue;
                }
                max_target_depth = max_target_depth.max(depth);
                max_target_len = max_target_len.max(target.len());
                // Own .acl precedes .acr, independently of named-graph iteration order.
                if iri.ends_with(ACL_SUFFIX) || !control.contains_key(target) {
                    control.insert(target.to_owned(), n.clone());
                }
            }
        }
        AclIndex {
            budget,
            control,
            max_target_len,
            max_target_depth,
            materialized,
            #[cfg(test)]
            lookup_bytes: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// A dropped view stays unavailable even if storage refused to remove its slot.
    pub(crate) fn mark_unmaterialized(&mut self) {
        self.materialized = false;
    }

    pub(crate) fn validate_resource_iri(&self, resource: &str) -> Result<(), String> {
        self.budget.validate_resource_iri(resource)
    }

    /// The control-document IRI governing `resource`, if one exists in the dataset
    /// (`<resource>.acl` / `<resource>.acr`).
    fn own_acl(&self, resource: &str) -> Option<&NamedNode> {
        // No longer prefix can name a stored control target. Borrow the target key:
        // suffix construction and ownership happen only when the index is built.
        if resource.len() > self.max_target_len {
            return None;
        }
        #[cfg(test)]
        self.lookup_bytes
            .fetch_add(resource.len(), std::sync::atomic::Ordering::Relaxed);
        self.control.get(resource)
    }

    /// FR-7 (sq-snopa.3) — resolve the EFFECTIVE governing ACL for `resource` in ONE
    /// indexed call: the up-the-container-chain `.acl`/`.acr` discovery + `acl:default`
    /// inheritance, returning the governing ACL IRI + `accessTo`-vs-`default` scope.
    ///
    /// Mirrors the materialize-time nearest-ancestor walk in `rules/wac.n3` /
    /// `rules/common.n3`: the resource's own ACL (`acl:accessTo`) wins; otherwise the
    /// nearest ancestor container that HAS an ACL governs by `acl:default`. `None` when no
    /// ACL exists anywhere up to the pod root (the resource is un-protected ⇒ the caller
    /// fails closed). The container-prefix walk is exactly the loader's `parent_iri`
    /// slash-semantics walk for names admitted by the view's resource caps.
    pub(crate) fn resolve_acl(&self, resource: &str) -> Option<EffectiveAcl> {
        if self.control.is_empty() {
            return None;
        }
        // Count in a linear borrowed walk, then skip prefixes deeper than any
        // admitted target. At most D + 1 lookup keys in total reach the table,
        // where D is the view's container-depth cap.
        let mut depth = parent_iris(resource).count();
        // Own ACL → accessTo scope.
        if let Some(acl) = (depth <= self.max_target_depth)
            .then(|| self.own_acl(resource))
            .flatten()
        {
            return Some(EffectiveAcl {
                acl: acl.clone(),
                scope: AclScope::AccessTo,
            });
        }
        // Walk up the container chain; the nearest ancestor with an ACL governs by default.
        for parent in parent_iris(resource) {
            depth -= 1;
            if depth > self.max_target_depth {
                continue;
            }
            if let Some(acl) = self.own_acl(parent) {
                return Some(EffectiveAcl {
                    acl: acl.clone(),
                    scope: AclScope::Default,
                });
            }
        }
        None
    }
}

/// Compute the decision for one `(session, resource, mode)` against a prebuilt index +
/// auth index. Shared by [`crate::PodStore::decide`] and `decide_batch` (the batch path
/// reuses the same [`AclIndex`]).
pub(crate) fn decide_one(
    index: &AclIndex,
    auth: &AuthIndex,
    session: &Session,
    resource: &str,
    mode: Mode,
) -> WacDecision {
    // Refused names have no discoverable ACL in this view. Keep the refusal
    // definitive and independent of whether an ancestor happens to have an ACL.
    if index.validate_resource_iri(resource).is_err() {
        return WacDecision::deny(AclStatus::NoAcl);
    }
    // A malformed resource IRI is a typed transient error — fail closed, retryable.
    let Ok(res_node) = NamedNode::new(resource) else {
        return WacDecision::deny(AclStatus::Transient);
    };

    // FR-7: discover the governing ACL up the container chain in one indexed pass.
    let Some(effective) = index.resolve_acl(resource) else {
        // No ACL anywhere ⇒ the resource is un-protected by any discoverable ACL ⇒ deny.
        return WacDecision::deny(AclStatus::NoAcl);
    };

    // FR-6: a governing ACL exists but the view is not loaded ⇒ retryable deny.
    if !index.materialized {
        return WacDecision {
            allow: false,
            granted_modes: Vec::new(),
            governing_acl: Some(effective.acl),
            scope: Some(effective.scope),
            status: AclStatus::Unloaded,
        };
    }

    // Authoritative: ask the (fail-closed) oracle for every mode the session holds on R.
    let granted_modes = held_modes(auth, session, &res_node);
    let allow = granted_modes.contains(&mode);
    WacDecision {
        allow,
        granted_modes,
        governing_acl: Some(effective.acl),
        scope: Some(effective.scope),
        status: AclStatus::Resolved,
    }
}

/// How many percent-decoding rounds [`is_control_document_name`] will unwrap before it
/// gives up and refuses. A legitimate child name is at a fixpoint within one round; a
/// name still decoding after this many is a deliberately obfuscated one, and refusing it
/// is the fail-closed direction.
const DECODE_ROUNDS: usize = 8;

/// sq-gg0qq.5 (issue #2571) — whether `name`, a single child-name path segment a
/// create request would MINT inside a container, names an access-control document
/// (`.acl` / `.acr`) and so must never be created through the child-minting path.
///
/// # Why this exists (the POST-`Slug` privilege-escalation class)
///
/// Creating a child of a container requires only `acl:Append`, but an access-control
/// document is governed by `acl:Control`. If the name a create request mints is taken at
/// face value, an Append-only principal can POST `Slug: secret.acl` and have the server
/// mint `<container>/secret.acl` — which the ACL resolver will afterwards consult as
/// `<container>/secret`'s own governing ACL. The principal has then authored access rules
/// it holds no `acl:Control` over. The mode check on the container is *correct* and still
/// misses this, because the escalation is in the NAME, not the mode.
///
/// So the guard lives in the decision engine ([`crate::PodStore::decide_create`]), not
/// only at an HTTP handler's mint site: any resource server that delegates its
/// authorization decision to this crate inherits the refusal instead of having to
/// re-derive it. This predicate is public so a server can apply the SAME rule at its own
/// mint chokepoint and the two can never drift.
///
/// # What it refuses
///
/// The check is deliberately BROADER than the exact-case `.acl` the resolver derives, so
/// no spelling of the same intent slips past:
///
/// - case variants — `secret.ACL`, `secret.Acl`;
/// - a container child — `secret.acl/` (one trailing slash is stripped first);
/// - the bare own-ACL name — `.acl`, `.acr`;
/// - percent-encoded spellings — `secret%2Eacl`, `secret.ac%6C`, and a name that only
///   reveals the suffix after several decoding rounds. Each round re-extracts the final
///   path segment, so a smuggled `%2F` cannot hide the suffix behind a slash either.
///
/// It does NOT refuse a `.acl` appearing only MID-path (`x.acl/child` mints `child`), nor
/// a name that merely contains `acl` (`aclremap`) — those have no security effect.
///
/// # Scope: `.acl`/`.acr` only, deliberately
///
/// These are the two suffixes this crate's ACL discovery actually consults
/// ([`crate::PodStore::resolve_acl`]). `.meta` and friends are not load-bearing here, so
/// guarding them would cost create-path compatibility for no security gain. **Forward
/// invariant:** if another auxiliary ever becomes load-bearing for discovery, it must be
/// added HERE (the discovery side and the create side must name the same set).
///
/// # Examples
///
/// ```
/// use sparq_solid::is_control_document_name;
///
/// assert!(is_control_document_name("secret.acl"));
/// assert!(is_control_document_name("secret.ACL"));   // case variant
/// assert!(is_control_document_name("secret.acl/"));  // container child
/// assert!(is_control_document_name(".acl"));         // a container's own ACL
/// assert!(is_control_document_name("secret%2Eacl")); // percent-encoded dot
/// assert!(is_control_document_name("policy.acr"));   // the ACP spelling
///
/// assert!(!is_control_document_name("note.ttl"));
/// assert!(!is_control_document_name("aclremap"));
/// ```
pub fn is_control_document_name(name: &str) -> bool {
    let mut form = name.to_owned();
    for _ in 0..DECODE_ROUNDS {
        if has_control_suffix(&form) {
            return true;
        }
        match percent_decode_once(&form) {
            // The name changed — re-check the decoded spelling.
            Some(next) => form = next,
            // A fixpoint with no match: the name is genuinely not a control document.
            None => return false,
        }
    }
    // Still decoding after the bound: obfuscated past any legitimate use — refuse.
    true
}

/// Whether the FINAL path segment of `s` ends in `.acl`/`.acr`, matched case-insensitively.
/// One trailing `/` is stripped first so a CONTAINER child (`secret.acl/`) is caught, and
/// only the leaf segment is examined so a mid-path `.acl` cannot false-positive.
fn has_control_suffix(s: &str) -> bool {
    let trimmed = s.strip_suffix('/').unwrap_or(s);
    let segment = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let lower = segment.to_ascii_lowercase();
    lower.ends_with(ACL_SUFFIX) || lower.ends_with(ACR_SUFFIX)
}

/// One round of RFC 3986 percent-decoding. `None` when nothing decoded (a fixpoint), so
/// the caller can stop. Invalid escapes are left verbatim rather than rejected — this is
/// a normaliser for a REFUSAL predicate, so the only effect of decoding more is refusing
/// more, and a decoding disagreement with the server can never open a hole here.
///
/// Decoding is UTF-8-lossy: a non-UTF-8 byte sequence becomes U+FFFD, which cannot end in
/// `.acl`/`.acr` any more than the bytes could, and cannot mask a suffix that follows it.
fn percent_decode_once(s: &str) -> Option<String> {
    if !s.contains('%') {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut decoded_any = false;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                decoded_any = true;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    if !decoded_any {
        return None;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Whether `name` is a usable SINGLE child-name segment: non-empty, not a path-traversal
/// dot segment, and containing no path separator in any decoded spelling. Fail-closed —
/// anything this cannot vouch for is refused, because a create request whose minted name
/// is ambiguous is a request whose governing ACL is ambiguous.
fn is_safe_child_segment(name: &str) -> bool {
    let mut form = name.to_owned();
    for _ in 0..DECODE_ROUNDS {
        let trimmed = form.strip_suffix('/').unwrap_or(&form);
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." || trimmed.contains('/') {
            return false;
        }
        match percent_decode_once(&form) {
            Some(next) => form = next,
            None => return true,
        }
    }
    false
}

/// The decision for "may `session` MINT a child named `child_name` inside `container`?"
/// Shared by [`crate::PodStore::decide_create`].
pub(crate) fn decide_create_one(
    index: &AclIndex,
    auth: &AuthIndex,
    session: &Session,
    container: &str,
    child_name: &str,
    mode: Mode,
) -> WacDecision {
    // The NAME guard runs FIRST and its refusal is DEFINITIVE (map to 403), never
    // retryable: it does not depend on the ACL state, so it must not be reported as
    // `Unloaded`/`Transient` — a client retrying an escalation attempt must keep losing.
    // Ordering matters: checking the container's ACL first would let a transient ACL
    // condition downgrade a permanent refusal into "try again".
    if !container.ends_with('/')
        || !is_safe_child_segment(child_name)
        || is_control_document_name(child_name)
    {
        // The governing ACL is still surfaced (when discoverable) so the refusal can
        // carry the `Link: rel="acl"` provenance; `granted_modes` stays EMPTY because no
        // mode grants this operation.
        let (governing_acl, scope) = match index.resolve_acl(container) {
            Some(e) => (Some(e.acl), Some(e.scope)),
            None => (None, None),
        };
        return WacDecision {
            allow: false,
            granted_modes: Vec::new(),
            governing_acl,
            scope,
            status: AclStatus::Resolved,
        };
    }
    // The name is benign: the decision is exactly the container's own mode decision.
    decide_one(index, auth, session, container, mode)
}

/// The sorted set of modes `session` holds on `resource`, via the fail-closed oracle.
/// The point-query analogue of `PodStore::modes_held`, over the index directly (no
/// per-session cache here — `decide` is a single index walk).
///
/// sq-b7k7u (issue #1571): the accessibility check is restricted to
/// `resource`'s OWN origin ([`AuthIndex::accessible_in_origin`]) instead of building the
/// whole-store accessible set four times. Since `resource` has exactly that origin,
/// membership is identical to the full [`AuthIndex::accessible`] check, but a per-request
/// decision now pays only that origin's grants — not every tenant's — so post-write
/// decision latency no longer scales with the whole store.
fn held_modes(auth: &AuthIndex, session: &Session, resource: &NamedNode) -> Vec<Mode> {
    const MODES: [Mode; 4] = [Mode::Read, Mode::Write, Mode::Append, Mode::Control];
    let origin = crate::loader::iri_origin(resource.as_str());
    MODES
        .into_iter()
        .filter(|&m| auth.accessible_in_origin(session, m, origin).iter().any(|g| g == resource))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(nquads: &str) -> Graph {
        Graph::load_dataset(nquads, "nquads").expect("loads")
    }

    // A root `.acl` granting alice Read by `acl:default`, plus a doc under /notes/.
    const ROOT_ACL: &str = r#"
<https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello" <https://pod.ex/notes/n1> .
<https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
"#;

    #[test]
    fn acl_resolution_skips_hashing_long_prefixes() {
        use std::sync::atomic::Ordering;
        let ix = AclIndex::build(
            &graph(ROOT_ACL),
            crate::default_auth_budget(),
        );
        let resource = format!(
            "https://pod.ex/{}{}",
            format!("{}/", "x".repeat(1023)).repeat(63),
            "x".repeat(1024)
        );
        assert_eq!(parent_iris(&resource).count(), 64);
        assert!(resource.len() >= 64 << 10);
        let effective = ix.resolve_acl(&resource).unwrap();
        assert_eq!(effective.acl.as_str(), "https://pod.ex/.acl");
        assert_eq!(effective.scope, AclScope::Default);
        // Every deep prefix exceeds the longest stored control target. Only the
        // root reaches the hash table, independent of those segments' lengths.
        assert_eq!(
            ix.lookup_bytes.load(Ordering::Relaxed),
            "https://pod.ex/".len()
        );
        assert!(ix.lookup_bytes.load(Ordering::Relaxed) <= 64 * ix.max_target_len);
    }

    #[test]
    fn acl_resolution_work_observes_the_view_iri_cap() {
        use std::sync::atomic::Ordering;
        let budget = crate::default_auth_budget();
        let resource = format!(
            "https://pod.ex/{}leaf",
            "a/".repeat(budget.max_resource_path_depth - 1)
        );
        for target_bytes in [
            budget.max_resource_iri_bytes,
            budget.max_resource_iri_bytes + 1,
            1 << 20,
        ] {
            let target = format!(
                "https://pod.ex/{}",
                "x".repeat(target_bytes - "https://pod.ex/".len())
            );
            let mut g = graph(ROOT_ACL);
            g.add_named(
                Term::NamedNode(NamedNode::new_unchecked(format!("{target}.acl"))),
                Graph::default(),
            )
            .unwrap();
            let deep_target = format!(
                "https://pod.ex/{}b",
                "b/".repeat((budget.max_resource_iri_bytes - 16) / 2)
            );
            g.add_named(
                Term::NamedNode(NamedNode::new_unchecked(format!("{deep_target}.acl"))),
                Graph::default(),
            )
            .unwrap();
            let admitted_target = format!(
                "https://pod.ex/{}last",
                "c/".repeat(budget.max_resource_path_depth - 1)
            );
            g.add_named(
                Term::NamedNode(NamedNode::new_unchecked(format!("{admitted_target}.acl"))),
                Graph::default(),
            )
            .unwrap();
            let ix = AclIndex::build(&g, budget);
            // Exercise both an admitted chain and a long chain whose trailing
            // segments must be skipped before consulting a stored ancestor.
            for r in [
                &resource,
                &format!("https://pod.ex/{}leaf", "a/".repeat(4096)),
                &format!(
                    "https://pod.ex/{}leaf",
                    format!("{}/", "a".repeat(4095)).repeat(63)
                ),
            ] {
                ix.lookup_bytes.store(0, Ordering::Relaxed);
                let effective = ix.resolve_acl(r).unwrap();
                assert_eq!(effective.acl.as_str(), "https://pod.ex/.acl");
                assert!(
                    ix.lookup_bytes.load(Ordering::Relaxed)
                        <= budget.max_resource_path_depth * budget.max_resource_iri_bytes
                );
            }
        }
    }

    #[test]
    fn acl_resolution_counts_the_own_target_with_custom_depth_caps() {
        use std::sync::atomic::Ordering;
        for depth in [0, 1, 2, 64] {
            let mut budget = crate::default_auth_budget();
            budget.max_resource_iri_bytes = 256;
            budget.max_resource_path_depth = depth;
            // A long authority keeps even the root probe near the byte cap.
            let root = format!("https://{}/", "h".repeat(256 - 2 * depth - 9));
            let resource = format!("{root}{}", "a/".repeat(depth));
            assert_eq!(resource.len(), budget.max_resource_iri_bytes);
            let mut g = Graph::default();
            // The other target admits probes at every depth without matching.
            for target in [&root, &resource.replace('h', "j")] {
                g.add_named(
                    Term::NamedNode(NamedNode::new_unchecked(format!("{target}.acl"))),
                    Graph::default(),
                )
                .unwrap();
            }
            let ix = AclIndex::build(&g, budget);
            let effective = ix.resolve_acl(&resource).unwrap();
            assert_eq!(effective.acl.as_str(), format!("{root}.acl"));
            assert_eq!(
                effective.scope,
                if depth == 0 {
                    AclScope::AccessTo
                } else {
                    AclScope::Default
                }
            );
            // Independently total the full borrowed keys presented to the table,
            // including the resource itself and its ancestor containers.
            let expected_bytes = (0..=depth).map(|d| root.len() + 2 * d).sum::<usize>();
            let bytes = ix.lookup_bytes.load(Ordering::Relaxed);
            assert_eq!(bytes, expected_bytes);
            assert!(bytes <= (depth + 1) * budget.max_resource_iri_bytes);
        }
    }

    #[test]
    fn acl_resolution_skips_the_own_probe_beyond_the_deepest_target() {
        use std::sync::atomic::Ordering;
        let mut budget = crate::default_auth_budget();
        budget.max_resource_iri_bytes = 256;
        budget.max_resource_path_depth = 1;
        let root = format!("https://{}/", "h".repeat(240));
        let other = format!("https://{}/1234567", "j".repeat(240));
        let resource = format!("{root}a/b");
        assert_eq!(parent_iris(&resource).count(), 2);
        assert_eq!(other.len(), 256);
        let mut g = Graph::default();
        for target in [&root, &other] {
            g.add_named(
                Term::NamedNode(NamedNode::new_unchecked(format!("{target}.acl"))),
                Graph::default(),
            )
            .unwrap();
        }
        let ix = AclIndex::build(&g, budget);
        assert_eq!(ix.max_target_depth, 1);
        let effective = ix.resolve_acl(&resource).unwrap();
        assert_eq!(effective.acl.as_str(), format!("{root}.acl"));
        assert_eq!(effective.scope, AclScope::Default);
        let bytes = ix.lookup_bytes.load(Ordering::Relaxed);
        assert_eq!(bytes, root.len() + format!("{root}a/").len());
        assert!(bytes <= (budget.max_resource_path_depth + 1) * budget.max_resource_iri_bytes);
    }

    #[test]
    fn acl_index_preserves_inclusive_target_name_caps() {
        let mut budget = crate::default_auth_budget();
        budget.max_resource_iri_bytes = 64;
        budget.max_resource_path_depth = 2;
        let at_bytes = format!(
            "https://pod.ex/{}",
            "x".repeat(budget.max_resource_iri_bytes - "https://pod.ex/".len())
        );
        let over_bytes = format!("{at_bytes}x");
        let at_depth = "https://pod.ex/a/b";
        let over_depth = "https://pod.ex/a/b/c";
        let mut g = Graph::default();
        for target in [&at_bytes, &over_bytes, at_depth, over_depth] {
            g.add_named(
                Term::NamedNode(NamedNode::new_unchecked(format!("{target}.acl"))),
                Graph::default(),
            )
            .unwrap();
        }
        let ix = AclIndex::build(&g, budget);
        for target in [&at_bytes, at_depth] {
            let effective = ix.resolve_acl(target).unwrap();
            assert_eq!(effective.acl.as_str(), format!("{target}.acl"));
            assert_eq!(effective.scope, AclScope::AccessTo);
        }
        assert!(ix.resolve_acl(&over_bytes).is_none());
        assert!(ix.resolve_acl(over_depth).is_none());
    }

    #[test]
    fn resolve_inherited_default_scope() {
        let g = graph(ROOT_ACL);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let eff = ix
            .resolve_acl("https://pod.ex/notes/n1")
            .expect("inherited acl");
        assert_eq!(eff.acl.as_str(), "https://pod.ex/.acl");
        assert_eq!(eff.scope, AclScope::Default);
    }

    #[test]
    fn resolve_own_acl_access_to_scope() {
        // A doc with its OWN .acl → accessTo scope, even though the root also has one.
        let nquads = format!(
            "{ROOT_ACL}\
             <https://pod.ex/notes/n1.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/notes/n1.acl> .\n"
        );
        let g = graph(&nquads);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let eff = ix.resolve_acl("https://pod.ex/notes/n1").expect("own acl");
        assert_eq!(eff.acl.as_str(), "https://pod.ex/notes/n1.acl");
        assert_eq!(eff.scope, AclScope::AccessTo);
    }

    #[test]
    fn resolve_no_acl_is_none() {
        // A pod with NO control document anywhere.
        let nquads = "<https://pod.ex/d#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/d> .\n";
        let g = graph(nquads);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        assert!(ix.resolve_acl("https://pod.ex/d").is_none());
    }

    #[test]
    fn resolve_walks_nearest_ancestor_not_root() {
        // Both a deep container AND the root have ACLs → the NEAREST (deep) one governs.
        let nquads = format!(
            "{ROOT_ACL}\
             <https://pod.ex/notes/.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/notes/.acl> .\n"
        );
        let g = graph(&nquads);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let eff = ix
            .resolve_acl("https://pod.ex/notes/n1")
            .expect("nearest acl");
        assert_eq!(
            eff.acl.as_str(),
            "https://pod.ex/notes/.acl",
            "nearest ancestor, not root"
        );
        assert_eq!(eff.scope, AclScope::Default);
    }

    #[test]
    fn unmaterialized_with_acl_is_unloaded_deny() {
        // The view was never materialized: governing ACL is discovered, but we cannot
        // decide → Unloaded, deny, retryable. FR-6 present-but-unloaded path.
        let g = graph(ROOT_ACL);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let empty_auth = AuthIndex::default();
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let d = decide_one(
            &ix,
            &empty_auth,
            &alice,
            "https://pod.ex/notes/n1",
            Mode::Read,
        );
        assert!(!d.allow, "fail-closed");
        assert_eq!(d.status, AclStatus::Unloaded);
        assert!(d.status.is_retryable());
        assert!(
            d.governing_acl.is_some(),
            "ACL still discovered for the Link: rel=acl surface"
        );
    }

    #[test]
    fn malformed_resource_iri_is_transient_deny() {
        let g = graph(ROOT_ACL);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let auth = AuthIndex::default();
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let d = decide_one(&ix, &auth, &alice, "not a valid iri", Mode::Read);
        assert!(!d.allow);
        assert_eq!(d.status, AclStatus::Transient);
        assert!(d.status.is_retryable());
        assert!(d.governing_acl.is_none());
    }

    #[test]
    fn acl_scope_predicate_iris() {
        // FR-5: the scope maps to the exact WAC predicate term for structured logs.
        assert_eq!(
            AclScope::AccessTo.as_acl_predicate(),
            "http://www.w3.org/ns/auth/acl#accessTo"
        );
        assert_eq!(
            AclScope::Default.as_acl_predicate(),
            "http://www.w3.org/ns/auth/acl#default"
        );
    }

    #[test]
    fn acl_link_header_built_from_governing_acl() {
        // FR-5: the resolved decision advertises the governing ACL as a rel=acl Link value.
        let g = graph(ROOT_ACL);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let auth = AuthIndex::default(); // unmaterialized → Unloaded, but ACL still discovered
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let d = decide_one(&ix, &auth, &alice, "https://pod.ex/notes/n1", Mode::Read);
        // Unloaded still discovers the ACL, so the link surfaces (the resource server can
        // still tell the client WHERE the ACL is even on a retryable 503).
        assert_eq!(d.status, AclStatus::Unloaded);
        assert_eq!(
            d.acl_link_header().as_deref(),
            Some(r#"<https://pod.ex/.acl>; rel="acl""#)
        );
    }

    #[test]
    fn acl_link_header_none_when_no_governing_acl() {
        // FR-5 fail-closed: NoAcl and Transient have no governing ACL ⇒ no link to emit.
        let nquads = "<https://pod.ex/d#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/d> .\n";
        let g = graph(nquads);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let auth = AuthIndex::default();
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let no_acl = decide_one(&ix, &auth, &alice, "https://pod.ex/d", Mode::Read);
        assert_eq!(no_acl.status, AclStatus::NoAcl);
        assert!(no_acl.acl_link_header().is_none());

        let transient = decide_one(&ix, &auth, &alice, "not a valid iri", Mode::Read);
        assert_eq!(transient.status, AclStatus::Transient);
        assert!(transient.acl_link_header().is_none());
    }

    // ── the control-document create guard (the POST-`Slug` escalation class) ──────────

    #[test]
    fn control_document_names_are_refused_in_every_spelling() {
        // Exact-case, the two suffixes the resolver consults.
        assert!(is_control_document_name("secret.acl"));
        assert!(is_control_document_name("policy.acr"));
        // A container's OWN control document (the bare suffix as the whole name).
        assert!(is_control_document_name(".acl"));
        assert!(is_control_document_name(".acr"));
        // Case variants.
        assert!(is_control_document_name("secret.ACL"));
        assert!(is_control_document_name("secret.Acl"));
        assert!(is_control_document_name("secret.AcR"));
        // A CONTAINER child minted from the slug (one trailing slash).
        assert!(is_control_document_name("secret.acl/"));
        assert!(is_control_document_name("secret.ACL/"));
        // Percent-encoded spellings: the dot, the suffix letters, and a smuggled slash
        // that would otherwise hide the suffix behind a path separator.
        assert!(is_control_document_name("secret%2Eacl"));
        assert!(is_control_document_name("secret%2eacl"));
        assert!(is_control_document_name("secret.ac%6C"));
        assert!(is_control_document_name("secret%2Facl%2Ex.acl"));
        assert!(is_control_document_name("secret.acl%2F"));
        // Double-encoded — unwrapped over successive rounds.
        assert!(is_control_document_name("secret%252Eacl"));
    }

    #[test]
    fn benign_names_are_not_refused() {
        assert!(!is_control_document_name("note.ttl"));
        assert!(!is_control_document_name("note1"));
        assert!(!is_control_document_name("photo.jpg"));
        assert!(!is_control_document_name("child/"));
        // Merely CONTAINING "acl" is not the suffix.
        assert!(!is_control_document_name("aclremap"));
        assert!(!is_control_document_name("acl"));
        assert!(!is_control_document_name("myacl"));
        // A `.acl` only MID-path: the leaf segment (`child`) is what gets minted.
        assert!(!is_control_document_name("x.acl/child"));
        // `.meta` is not load-bearing for discovery in this crate, so it is not guarded.
        assert!(!is_control_document_name("secret.meta"));
    }

    #[test]
    fn a_name_that_never_stops_decoding_is_refused() {
        // Nine rounds of encoding outlasts the eight-round bound; the fail-closed branch
        // refuses rather than giving up and allowing. Built by re-encoding `%` each round.
        let mut name = String::from("secret.acl");
        for _ in 0..DECODE_ROUNDS + 1 {
            name = name.replace('%', "%25").replace('.', "%2E");
        }
        assert!(
            is_control_document_name(&name),
            "a name still decoding past the bound must be refused, not allowed"
        );
    }

    #[test]
    fn unsafe_child_segments_are_rejected() {
        assert!(!is_safe_child_segment(""));
        assert!(!is_safe_child_segment("/"));
        assert!(!is_safe_child_segment("."));
        assert!(!is_safe_child_segment(".."));
        assert!(!is_safe_child_segment("a/b"));
        assert!(!is_safe_child_segment("a%2Fb")); // encoded separator
        assert!(!is_safe_child_segment("%2E%2E")); // encoded dot segment
        // Benign single segments, with or without the container trailing slash.
        assert!(is_safe_child_segment("note1"));
        assert!(is_safe_child_segment("note.ttl"));
        assert!(is_safe_child_segment("child/"));
        assert!(is_safe_child_segment("a%20b")); // an encoded SPACE is fine
    }

    #[test]
    fn percent_decode_once_reports_its_fixpoint() {
        // No `%` at all, and a `%` that is not a valid escape, are both fixpoints.
        assert_eq!(percent_decode_once("plain"), None);
        assert_eq!(percent_decode_once("100%"), None);
        assert_eq!(percent_decode_once("%zz"), None);
        // A valid escape decodes exactly once, leaving the rest verbatim.
        assert_eq!(percent_decode_once("a%2Fb").as_deref(), Some("a/b"));
        assert_eq!(percent_decode_once("%252E").as_deref(), Some("%2E"));
    }

    #[test]
    fn create_refusal_is_definitive_and_carries_the_acl_link() {
        let g = graph(ROOT_ACL);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let auth = AuthIndex::default();
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let d = decide_create_one(
            &ix,
            &auth,
            &alice,
            "https://pod.ex/notes/",
            "secret.acl",
            Mode::Append,
        );
        assert!(!d.allow);
        assert!(d.granted_modes.is_empty(), "no mode grants this operation");
        assert_eq!(d.status, AclStatus::Resolved);
        assert!(
            !d.status.is_retryable(),
            "the name refusal is permanent — a client must not be told to retry"
        );
        // The governing ACL is still advertised so the refusal can carry Link: rel="acl".
        assert_eq!(
            d.acl_link_header().as_deref(),
            Some(r#"<https://pod.ex/.acl>; rel="acl""#)
        );
    }

    #[test]
    fn create_refusal_outranks_an_unloaded_view() {
        // The view is NOT materialized, so the container decision alone would be the
        // retryable `Unloaded`. The name refusal must still win and stay definitive —
        // otherwise a 503 invites the escalation attempt to be retried until it lands.
        let g = graph(ROOT_ACL);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        assert!(!ix.materialized, "fixture is deliberately unmaterialized");
        let auth = AuthIndex::default();
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let benign = decide_create_one(
            &ix,
            &auth,
            &alice,
            "https://pod.ex/notes/",
            "note1",
            Mode::Append,
        );
        assert_eq!(benign.status, AclStatus::Unloaded, "control: retryable");

        let refused = decide_create_one(
            &ix,
            &auth,
            &alice,
            "https://pod.ex/notes/",
            "secret.acl",
            Mode::Append,
        );
        assert_eq!(refused.status, AclStatus::Resolved);
        assert!(!refused.status.is_retryable());
    }

    #[test]
    fn create_into_a_non_container_is_refused() {
        let g = graph(ROOT_ACL);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let auth = AuthIndex::default();
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        // `notes/n1` is a document, not a slash-terminated container.
        let d = decide_create_one(
            &ix,
            &auth,
            &alice,
            "https://pod.ex/notes/n1",
            "child",
            Mode::Append,
        );
        assert!(!d.allow);
        assert_eq!(d.status, AclStatus::Resolved);
    }

    #[test]
    fn no_acl_is_definitive_deny_not_retryable() {
        let nquads = "<https://pod.ex/d#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/d> .\n";
        let g = graph(nquads);
        let ix = AclIndex::build(&g, crate::default_auth_budget());
        let auth = AuthIndex::default();
        let alice = Session {
            agent: Some("https://alice.ex/card#me"),
            client: None,
            issuer: None,
            now: None,
        };
        let d = decide_one(&ix, &auth, &alice, "https://pod.ex/d", Mode::Read);
        assert!(!d.allow);
        assert_eq!(d.status, AclStatus::NoAcl);
        assert!(
            !d.status.is_retryable(),
            "absent ACL is a definitive (403) deny, not a retry"
        );
    }
}

#[cfg(test)]
mod fail_closed_exhaustive_tests {
    //! sq-sqtk2.1, property A-1 of research/mechanized-proof-program.md, EXHAUSTIVELY TESTED
    //! over a bounded domain (a test, not a proof): only a `Resolved` decision allows or
    //! carries modes, and it allows exactly the modes it carries.
    //!
    //! THE DOMAIN: every choice of control documents on a resource, its container and the
    //! root; the view present or missing; a name within or past the view's length cap; every
    //! set of allowed modes against four sets of denied ones; three sessions; the resource,
    //! a malformed name and a resource of another host; and the four requested modes.
    use super::*;

    const R: &str = "https://pod.ex/c/r";
    const ALICE: &str = "https://alice.ex/card#me";
    const MODES: [(Mode, &str); 4] = [
        (Mode::Read, "Read"),
        (Mode::Write, "Write"),
        (Mode::Append, "Append"),
        (Mode::Control, "Control"),
    ];

    /// The auth index of a view that allows and denies Alice the modes in two bit sets.
    fn auth(allow: usize, deny: usize) -> AuthIndex {
        let mut nq = String::new();
        for (bits, prefix) in [(allow, ""), (deny, "deny")] {
            for (i, (_, name)) in MODES.iter().enumerate() {
                if bits >> i & 1 == 1 {
                    let p = if prefix.is_empty() {
                        name.to_lowercase()
                    } else {
                        format!("{prefix}{name}")
                    };
                    nq += &format!(
                        "<{ALICE}> <https://sparq.dev/ns/auth#{p}> <{R}> <{AUTH_GRAPH}> .\n"
                    );
                }
            }
        }
        AuthIndex::from_graph(&Graph::load_dataset(&nq, "nquads").expect("loads"))
    }

    #[test]
    fn only_a_resolved_decision_carries_access() {
        let deny_sets = [0b0000, 0b0001, 0b0011, 0b1111];
        let auths: Vec<_> = (0..16)
            .flat_map(|allow| deny_sets.map(|deny| (allow & !deny, auth(allow, deny))))
            .collect();
        let owners = [
            (R, AclScope::AccessTo),
            ("https://pod.ex/c/", AclScope::Default),
            ("https://pod.ex/", AclScope::Default),
        ];
        let reserved = crate::pair_principal(ALICE, "https://app.ex");
        let sessions = [Some(ALICE), None, Some(reserved.as_str())];
        let mut seen = [0usize; 4];
        let mut allowed = 0;
        for docs in 0..8usize {
            for materialized in [true, false] {
                let governing = (0..3).find(|i| docs >> i & 1 == 1).map(|i| owners[i]);
                let mut nq: String = (0..3)
                    .filter(|i| docs >> i & 1 == 1)
                    .map(|i| format!("<urn:s> <urn:p> <urn:o> <{}.acl> .\n", owners[i].0))
                    .collect();
                if materialized {
                    nq += &format!("<urn:s> <urn:p> <urn:o> <{AUTH_GRAPH}> .\n");
                }
                let graph = Graph::load_dataset(&nq, "nquads").expect("loads");
                for capped in [false, true] {
                    let mut budget = crate::default_auth_budget();
                    if capped {
                        budget.max_resource_iri_bytes = R.len() - 1;
                    }
                    let index = AclIndex::build(&graph, budget);
                    for (held, auth) in &auths {
                        for agent in sessions {
                            let session = Session {
                                agent,
                                ..Session::default()
                            };
                            for resource in [R, "https://pod.ex/ ", "https://else.ex/r"] {
                                // The first condition that holds decides.
                                let status = if capped && resource.len() >= R.len() {
                                    AclStatus::NoAcl
                                } else if resource.ends_with(' ') {
                                    AclStatus::Transient
                                } else if resource != R || governing.is_none() {
                                    AclStatus::NoAcl
                                } else if !materialized {
                                    AclStatus::Unloaded
                                } else {
                                    AclStatus::Resolved
                                };
                                let holds = status == AclStatus::Resolved && agent == Some(ALICE);
                                let modes: Vec<Mode> = (0..4)
                                    .filter(|i| holds && held >> i & 1 == 1)
                                    .map(|i| MODES[i].0)
                                    .collect();
                                for (mode, _) in MODES {
                                    let d = decide_one(&index, auth, &session, resource, mode);
                                    let case = format!("{docs} {materialized} {capped} {held} {agent:?} {resource} {mode:?}");
                                    assert_eq!(d.status, status, "{case}");
                                    assert_eq!(d.granted_modes, modes, "{case}");
                                    assert_eq!(d.allow, modes.contains(&mode), "{case}");
                                    let found =
                                        matches!(status, AclStatus::Resolved | AclStatus::Unloaded);
                                    let governed_by = d.governing_acl.as_ref().zip(d.scope);
                                    assert_eq!(
                                        governed_by
                                            .map(|(acl, scope)| (acl.as_str().to_owned(), scope)),
                                        governing
                                            .filter(|_| found)
                                            .map(|(r, scope)| (format!("{r}.acl"), scope)),
                                        "{case}"
                                    );
                                    seen[status as usize] += 1;
                                    allowed += usize::from(d.allow);
                                }
                            }
                        }
                    }
                }
            }
        }
        // Every status is reached, and the property is not one about denials only.
        assert_eq!(seen.iter().sum::<usize>(), 8 * 2 * 2 * 64 * 3 * 3 * 4);
        assert!(
            seen.iter().all(|n| *n > 0) && allowed > 0,
            "{seen:?} {allowed}"
        );
    }
}

#[cfg(kani)]
mod kani_proofs {
    //! sq-sqtk2.1: the part of A-1 the solver finishes. The decision paths themselves are
    //! `fail_closed_exhaustive_tests` above.
    use super::*;

    /// Complete over `AclStatus`: the constructor of every uncertainty path carries nothing.
    #[kani::proof]
    fn deny_constructor_never_allows() {
        let status = match kani::any::<u8>() % 4 {
            0 => AclStatus::Resolved,
            1 => AclStatus::NoAcl,
            2 => AclStatus::Unloaded,
            _ => AclStatus::Transient,
        };
        let d = WacDecision::deny(status);
        assert!(!d.allow && d.granted_modes.is_empty());
        assert!(d.governing_acl.is_none() && d.scope.is_none());
        assert!(d.status == status);
        kani::cover!(status == AclStatus::Unloaded);
        kani::cover!(status == AclStatus::Transient);
    }
}
