#![doc = include_str!("../README.md")] // README is the docs.rs front page
#![forbid(unsafe_code)] // sq-emay: crate has zero `unsafe`

/// The input and whole-decision budget of an authorization materialization — the
/// counterpart of the per-closure reasoning allowance. See [`AuthBudget`].
mod budget;
mod authindex;
// sq-3jtd.9: library-level ACP conformance harness — a table-driven scenario
// corpus over the ACP engine (materialize_acp + AuthIndex::accessible), asserting
// decision parity against the Solid ACP spec semantics. Always compiled (no feature
// gate): it depends only on the always-present ACP path. The corpus lives in
// tests/conformance_acp.rs.
pub mod conformance;
// issue #992 Phase-1 (sq-snopa.1/.2/.3): the per-resource WAC DECISION layer —
// `PodStore::decide`/`decide_batch`/`resolve_acl`, the typed fail-closed `AclStatus`, and
// the `accessTo`-vs-`default` `AclScope`. Always compiled (no feature gate): it adds no
// dependency, reusing only `AuthIndex::accessible` + the loader's container-chain walk —
// so it mirrors `wac_allow`'s always-present public-API placement (#1154).
mod decide;
pub mod fixture;
// sq-ysv3u: the TRUSTED verified-credential channel behind ACP `acp:vc` — the
// exact analogue of `provenance` below, carrying "which credential requirements has this
// agent been VERIFIED to satisfy". Always compiled: the channel itself adds no dependency,
// and the `acp:vc` fail-closed matcher semantics it feeds are unconditional. Only the
// `sparq-vc`-backed verification that populates it is behind the opt-in `acp-vc` feature.
mod credentials;
mod deps;
mod lifecycle;
mod loader;
mod materialize;
// The model-check token: its own private module, so `PodStore::matching_model` is the only
// thing in the crate that can build one (see `model_checked`).
mod model_checked;
// sq-3jtd.5: TRUSTED per-resource creator/owner provenance — the channel by
// which the storage layer (PSS) supplies the `acp:CreatorAgent`/`acp:OwnerAgent` facts.
mod provenance;
// sq-h3uk: ODRL→AUTH_GRAPH bridge — opt-in (`odrl-bridge` feature), OFF by
// default, so the core sparq-solid build carries zero ODRL/sparq-policy code.
#[cfg(feature = "odrl-bridge")]
pub mod odrl_bridge;
// Request-time ODRL decisions (issue #6743): attached policies evaluated through
// `sparq_policy::decide` for the accessing session.
#[cfg(feature = "odrl-bridge")]
pub mod odrl_enforce;
// sq-pfae PoC (issue #940): trust-graph admission → AUTH_GRAPH wiring —
// opt-in (`trust-graph` feature), OFF by default, so the core sparq-solid build carries
// zero trust-graph/sparq-trust code and is byte-identical to WAC/ACP today (G6).
#[cfg(feature = "trust-graph")]
pub mod trust_wire;
// sq-lrtc3.3: pattern-scoped (sub-named-graph) result masking — opt-in
// (`pattern-scope` feature), OFF by default, zero code/deps/cost in the default build.
// Design record: research/odrl-pattern-scoped-targets-2026-07.md.
#[cfg(feature = "pattern-scope")]
pub mod pattern_scope;
// issue #2730: ODRL targets that are part of a graph, read from the policy document.
#[cfg(all(feature = "pattern-scope", feature = "odrl-bridge"))]
pub mod pattern_asset;
// issue #3054: the masked-replica cache and the write generations that keep it current.
#[cfg(feature = "pattern-scope")]
mod scope_cache;
mod rewrite;
mod scoped;
// sq-cnuqd (issue #1569): the BOUNDED, SHARDED, `&self`-readable session cache
// that lets all read-side entry points take `&self` (concurrent `&PodStore` readers). No
// feature gate + no new dependency (std `RwLock` + the existing `rustc-hash`).
mod session_cache;
mod update; // sq-xor3: write/update-path enforcement
// issue #992 FR-3 (sq-snopa.5): the AUTHORITATIVE ACL write-through —
// `PodStore::put_acl`/`delete_acl` replace (or remove) a `.acl`/`.acr` graph AND
// re-materialize `<urn:sparq:auth>` as ONE atomic, fail-closed unit, keeping SPARQ the
// source of truth. Always compiled (no feature gate): it adds no dependency, reusing only
// the always-present materialize + named-graph machinery — mirroring `update_as`/`decide`.
mod write_through;
// sq-3jtd.8: library-level WAC conformance harness — the table-driven
// scenario sibling of `conformance` (ACP), over the WAC engine (materialize_wac +
// AuthIndex::accessible). Shares the decision/expectation/report vocabulary with
// `conformance`; adds the WAC `.acl`-corpus builder (`AclBuilder`) and runner
// (`WacScenario`). Always compiled (no feature gate). Corpus in tests/conformance_wac.rs.
pub mod wac_conformance;

pub use authindex::{pair_principal, triple_principal, AuthIndex, Mode, Session};
// sq-3jtd.9: the ACP conformance harness entry types.
pub use conformance::{AcpScenario, AcrBuilder, Decision, Expect, ScenarioReport};
// issue #992 Phase-1 (sq-snopa.1/.2/.3): the per-resource WAC decision types.
pub use decide::{AclScope, AclStatus, EffectiveAcl, WacDecision};
// The control-document name rule, shared with the LWS server (issue #4964).
pub use sparq_control_name::is_control_document_name;
// sq-3jtd.8: the WAC conformance harness entry types (the decision/expectation
// /report vocabulary is the shared `conformance::{Decision, Expect, ScenarioReport}`).
pub use wac_conformance::{AclBuilder, AuthBuilder, WacScenario};
pub use fixture::{acp_fixture, wac_fixture};
pub use budget::{default_auth_budget, AuthBudget, AuthLedger};
pub use materialize::{
    auth_allowance_refusal, default_auth_limits, is_auth_allowance_refusal, materialize_acp,
    materialize_acp_with, materialize_acp_with_credentials, materialize_wac, AuthAllowance,
    MaterializeStats, AUTH_ALLOWANCE_REFUSAL,
};
/// The reasoning allowance of an authorization materialization
/// ([`PodStore::set_auth_limits`], [`default_auth_limits`]) — the reasoner's own limits
/// type, re-exported so a caller needs no direct `sparq-reason` dependency to raise one.
pub use sparq_reason::ClosureLimits;
pub use provenance::AccessProvenance;
pub(crate) use model_checked::ModelChecked;
pub use scoped::ScopeFallback;
/// The Solid slash-semantics parent container of an IRI (`None` at or above the authority
/// root): the one container traversal the auth view and the store's provenance use.
pub use loader::parent_iri as parent_container;
// sq-ysv3u: the ACP `acp:vc` trusted verified-credential channel. Always
// compiled (it adds no dependency); the `acp-vc` feature adds the sparq-vc-backed
// trust-the-issuer verification that populates it.
pub use credentials::VerifiedCredentials;
#[cfg(feature = "acp-vc")]
pub use credentials::{VcAdmitError, VcRequirement};
#[cfg(feature = "odrl-bridge")]
pub use odrl_bridge::{
    action_to_mode, materialize_permission, materialize_permission_conditional, materialize_policy,
    materialize_prohibition, materialize_prohibition_conditional, BridgeOutcome,
};
#[cfg(feature = "odrl-bridge")]
pub use odrl_bridge::{BridgeEntry, BridgeKind, BridgeLedger};
#[cfg(feature = "odrl-bridge")]
pub use odrl_enforce::OdrlEnforcement;
// sq-pfae PoC: the trust-graph admission outcome types (feature-gated).
// `TrustStaticOutcome` is the materialise-time (static/dynamic split, sq-xc4y) result.
#[cfg(feature = "trust-graph")]
pub use trust_wire::{TrustAdmissionOutcome, TrustStaticOutcome};
// sq-lrtc3.3: the pattern-scoped masking types (feature-gated).
#[cfg(feature = "pattern-scope")]
pub use pattern_scope::{masked_dataset, masked_graph, GraphScope, ScopePattern, ScopedDataset};
pub use rewrite::{rewrite_for, wrap_for_view};
// sq-gq28y (issue #1546): the spec-conformant empty-default + explicit-union
// read-path rewrite + the spec-minted reserved IRI, per the *Access-Controlled SPARQL Query
// over a Solid Pod* Editor's Draft. This is DEFAULT public surface (always compiled): it is
// the default `query_as` semantics. The `legacy-union-default-graph` feature only swaps the
// internal `wrap_read` seam back to the union-always `wrap_for_view` — it does not remove
// this surface. See the crate README and the access-control SKILL for the honest scope.
pub use rewrite::{wrap_for_view_opt_in, UNION_DEFAULT_GRAPH_IRI};
// issue #992 FR-3 (sq-snopa.5): the authoritative ACL write-through outcome type
// (the `put_acl`/`delete_acl` methods live on `PodStore` in `write_through`).
pub use write_through::AclWriteOutcome;

use oxrdf::{NamedNode, Term};
use rustc_hash::FxHashMap;
use sparq_core::Graph;
use sparq_engine::{DatasetView, DefaultGraphMode, FxHashSet, QueryBudget, QueryResult};
use std::sync::{Arc, OnceLock};

/// The reserved named graph holding the materialized authorization view.
///
/// Its triples are the storage of record for authorization decisions (design doc D1):
/// `principal auth:read|write|append|control graphName`, `auth:deny*` triples, and
/// `auth:ConditionalGrant` nodes (ACP `noneOf`). It is queryable like any graph:
///
/// ```
/// # let nquads = r#"
/// # <https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello" <https://pod.ex/notes/n1> .
/// # <https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
/// # <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
/// # <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
/// # <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
/// # "#;
/// # let graph = sparq_core::Graph::load_dataset(nquads, "nquads")?;
/// # let mut store = sparq_solid::PodStore::new(graph);
/// # store.materialize_wac()?;
/// let who_reads_n1 = sparq_engine::query(
///     store.graph(),
///     "SELECT ?who WHERE { GRAPH <urn:sparq:auth> {
///        ?who <https://sparq.dev/ns/auth#read> <https://pod.ex/notes/n1> } }",
/// )?;
/// assert_eq!(who_reads_n1.rows.len(), 1); // alice
/// # Ok::<(), String>(())
/// ```
///
/// The whole `urn:sparq:` IRI space is reserved: loaded datasets cannot supply graphs
/// under it (they are stripped — a dataset must not smuggle in a forged auth view),
/// and agent/client/origin IRIs inside it are rejected at materialization time.
pub const AUTH_GRAPH: &str = "urn:sparq:auth";

/// The reserved named graph recording the **provenance** of bridged ODRL grants
/// (sq-dpk4). Every auth triple the opt-in ODRL bridge writes into
/// [`AUTH_GRAPH`] is mirrored here verbatim, so a bridged grant is structurally
/// distinguishable from a static WAC/ACP grant: a triple is *bridged* iff it appears
/// in this graph, *static* otherwise. This is what lets the refresh/retraction model
/// (a) re-evaluate and retract only the bridged grants whose ODRL policy no longer
/// holds, never touching a static grant, and (b) re-apply still-valid bridged grants
/// after a wholesale static re-materialization rebuilds [`AUTH_GRAPH`].
///
/// It also holds one record per statement naming the ODRL rule and policy behind it
/// (`auth:odrlRule`, `auth:odrlPolicy`, over the reified statement). Those records are only
/// here, never in [`AUTH_GRAPH`].
///
/// It lives in the reserved `urn:sparq:` space, so a loaded dataset cannot smuggle a
/// forged provenance record in (it is stripped by [`PodStore::new`] like the auth view).
pub const AUTH_BRIDGED_GRAPH: &str = "urn:sparq:auth-bridged";

/// Namespace of the materialized auth-view vocabulary
/// (`auth:read`, `auth:denyWrite`, `auth:Public`, `auth:ConditionalGrant`, …).
pub const AUTH_NS: &str = "https://sparq.dev/ns/auth#";
/// Namespace of derivation-internal predicates (kept out of the auth view except for
/// the matcher accept-set facts that conditional grants reference).
pub const SOLIDX_NS: &str = "https://sparq.dev/ns/solidx#";

/// sq-gq28y (issue #1546). Wrap a read query for the zero-copy view path. By
/// default this honours the *Access-Controlled SPARQL Query over a Solid Pod* Editor's Draft
/// empty-default + explicit-union semantics (`rewrite::wrap_for_view_opt_in`): the standing
/// default graph is empty, and a bare default-graph pattern sees the authorized union only
/// when the query opts in with `FROM <`[`UNION_DEFAULT_GRAPH_IRI`]`>`. With the OPT-IN
/// `legacy-union-default-graph` escape hatch this is instead `rewrite::wrap_for_view` — the
/// pre-flip union-always behaviour (a bare pattern always ranges over the authorized union).
/// EITHER way the query only ever ranges over the session's authorized named graphs (the view
/// enforces that); the seam changes what the *default graph* sees, never the readable set.
/// The single `cfg` seam that all three read entry points
/// ([`PodStore::query_as`]/[`PodStore::query_json_as`]/[`PodStore::ask_as`]) share.
fn wrap_read(sparql: &str) -> Result<String, String> {
    #[cfg(not(feature = "legacy-union-default-graph"))]
    {
        rewrite::wrap_for_view_opt_in(sparql)
    }
    #[cfg(feature = "legacy-union-default-graph")]
    {
        rewrite::wrap_for_view(sparql)
    }
}

/// The names of a store's graphs at one moment ([`PodStore::stored_graphs`]), for
/// [`PodStore::rematerialize_after_edit`].
#[derive(Clone, Debug, Default)]
pub struct StoredGraphs(FxHashSet<String>);


/// A pod dataset + its materialized auth view + the per-session graph-set cache.
///
/// The central type of this crate: wrap a loaded dataset with [`PodStore::new`],
/// build the authorization view with [`PodStore::materialize_wac`] /
/// [`PodStore::materialize_acp`], then evaluate per-session queries with
/// [`PodStore::query_as`] (or fetch the raw authorized graph set with
/// [`PodStore::accessible`]).
///
/// The cache is a *transient index* over the auth-view triples (design doc D3):
/// it is dropped wholesale whenever the view is re-materialized (epoch bump), so a
/// revoked grant takes effect for all sessions at the next query.
///
/// # Examples
///
/// ```
/// use sparq_solid::{PodStore, Session, Mode};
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
/// // alice was granted acl:Read only — Write fails closed
/// assert_eq!(store.accessible(&alice, Mode::Read).len(), 2); // n1 + the notes/ container
/// assert_eq!(store.accessible(&alice, Mode::Write).len(), 0);
/// # Ok::<(), String>(())
/// ```
pub struct PodStore {
    /// The underlying dataset: pod documents, `.acl`/`.acr` graphs, and (after a
    /// `materialize_*` call) the `<urn:sparq:auth>` view. Read it through
    /// [`PodStore::graph`]; change it through the store's own write entry points
    /// ([`PodStore::update_as`], [`PodStore::put_acl`], …), or — for a caller that makes the
    /// view and the stored provenance follow its edit itself — through
    /// [`PodStore::graph_unchecked_mut`].
    graph: StoreGraph,
    /// The masked replicas and datasets built from `graph` (issue #3054).
    #[cfg(feature = "pattern-scope")]
    scope_caches: pattern_scope::ScopeCaches,
    auth: Arc<AuthIndex>,
    epoch: u64,
    // sq-j8qtt (issue #1570): the PERSISTENT structural ACL index — the
    // `.acl`/`.acr` control-document set + `<urn:sparq:auth>`-materialized flag that
    // `decide` / `decide_batch` / `resolve_acl` walk to discover the governing ACL. It is
    // prepared with the current name budget during materialization and reused for
    // that view. An unmaterialized store initializes it lazily. OnceLock supports
    // shared point decisions without rebuilding the structural map on every call.
    // reindex replaces it alongside auth and the session caches after policy changes.
    acl_index: OnceLock<decide::AclIndex>,
    // issue #55: the set of graphs the current access-control documents
    // reference via `acl:agentGroup` — the WAC group-membership INPUTS of the auth view.
    // The write path consults it to decide whether a permitted update touched an auth-view
    // input and must re-materialize; unlike `.acl`/`.acr` a group document has no naming
    // convention, so reference is the only sound recognizer.
    //
    // Same `OnceLock` discipline (and the same invalidation argument) as `acl_index`: it is
    // a pure function of the current graph, built lazily on the first update of a
    // generation and dropped in `reindex` — the ONE seam that also rebuilds `auth`. So it
    // can never be more stale than the auth view it guards, and a read-only workload never
    // pays for it.
    group_docs: OnceLock<FxHashSet<String>>,
    input_group_docs: OnceLock<FxHashSet<String>>,
    // sq-3jtd.6: the cache key ([`SessionKey`]) spans all three session
    // dimensions — agent, client, AND issuer — so two sessions differing only by issuer
    // (e.g. the same WebID vouched for by a trusted vs an untrusted IdP) never collide on
    // a cached graph set.
    // sq-b7k7u (issue #1571): each entry holds the session's accessible set
    // BUCKETED by origin plus the assembled full memo, so a scoped ACL write invalidates
    // only the affected origin's slice (`SessionCache::invalidate_origin`) — a session
    // untouched by the written pod keeps its warm slices and re-derives at most the one
    // changed origin, instead of every session cold-starting on every ACL write.
    // sq-cnuqd (issue #1569): the map is now BOUNDED + SHARDED behind interior
    // mutability (`session_cache::SessionCache`), so every read-side entry point takes
    // `&self` and N concurrent `&PodStore` readers hit distinct lock stripes instead of
    // serialising on one exclusive borrow. Same transient-index D3 semantics: `reindex`
    // clears/invalidates it; eviction only drops re-derivable memoized sets.
    cache: session_cache::SessionCache,
    /// sq-dpk4 — the bridged-ODRL-grant ledger: what was bridged from which
    /// `(policy, request)`, plus the static-baseline auth view to rebuild from on a
    /// refresh. Only present when the `odrl-bridge` feature is enabled (the core build
    /// carries zero ODRL state).
    #[cfg(feature = "odrl-bridge")]
    bridge_ledger: odrl_bridge::BridgeLedger,
    /// The auth view was dropped (see [`PodStore::drop_auth_view`]) and no static
    /// materialization has succeeded since: no other grant source may install grants.
    view_dropped: bool,
    /// The timings of the last successful WAC or ACP rebuild, whatever triggered it.
    last_rebuild: Option<MaterializeStats>,
    /// The ODRL policies evaluated per request (issue #6743). Applied on top of the
    /// cached static view, so attaching or detaching needs no cache invalidation.
    #[cfg(feature = "odrl-bridge")]
    odrl: odrl_enforce::OdrlEnforcement,
    /// The trust policy credentials are admitted under and the verdicts installed in the view.
    #[cfg(feature = "trust-graph")]
    trust: trust_wire::TrustState,
    /// The graphs the last successful static WAC/ACP materialization covered: every deny
    /// that applies to one of them is in the auth view. Emptied when the view is dropped.
    /// Only these can be granted by an attached ODRL permission.
    #[cfg(feature = "odrl-bridge")]
    statically_covered: Arc<FxHashSet<String>>,
    /// The trusted ACP context (creator/owner provenance and verified credentials) of the
    /// last successful ACP materialization. Every ACP rebuild the store makes on its own,
    /// after an access-control write or an update, uses it, so a write never drops the
    /// grants and denies that context decides.
    acp_context: (AccessProvenance, VerifiedCredentials),
    /// Whether the ACP view in force depends on the stored provenance: it was built by an ACP
    /// materialization from rules naming `acp:CreatorAgent` or `acp:OwnerAgent`. Only then
    /// does a provenance change rebuild it.
    acp_uses_provenance: bool,
    /// Whether the stored provenance may no longer describe the stored graphs: a change that
    /// would have changed it failed part way. No rebuild uses it until the caller supplies
    /// the context again ([`PodStore::materialize_acp_with_credentials`]).
    acp_context_stale: bool,
    /// The model the authorization view in force was built under: `Some(true)` for ACP,
    /// `Some(false)` for WAC, `None` before any materialization and while the view is
    /// dropped. A write entry point for the other model would rebuild the view under rules
    /// the store does not hold, so it is refused instead (see `PodStore::matching_model`).
    installed_acp: Option<bool>,
    /// The resources whose own access control resource was stored when the stored provenance
    /// was last installed: a change or rebuild keeps the facts of a resource that does not
    /// exist only if its `.acr` was stored then and still is, so an `.acr` stored since by an
    /// edit the store was not told of keeps nothing (one removed and stored again between two
    /// installs by such an edit cannot be told apart). Empty after a commit that fails past
    /// its commit point, until the next install.
    acr_controlled: FxHashSet<String>,
    /// The reasoning allowance every authorization materialization this store runs applies
    /// ([`PodStore::set_auth_limits`]); [`default_auth_limits`] until it is set.
    auth_limits: ClosureLimits,
    /// The input and whole-decision budget every authorization materialization this store
    /// runs applies ([`PodStore::set_auth_budget`]); [`default_auth_budget`] until it is
    /// set.
    auth_budget: AuthBudget,
    /// What the next rebuild after an access-control write derives a part of the view from
    /// ([`scoped`]). `Some` only while it describes the installed view and, but for what it
    /// records as touched, the stored graphs and provenance.
    scoped: Option<scoped::Retained>,
    /// How many rebuilds were scoped, and how many fell back to a full run.
    rebuilds: (u64, u64),
}

/// The store's dataset. With `pattern-scope`, every mutable borrow is counted, so a masked
/// replica is never served after a write to what it copies.
#[cfg(feature = "pattern-scope")]
type StoreGraph = scope_cache::VersionedGraph;
#[cfg(not(feature = "pattern-scope"))]
type StoreGraph = Graph;

/// The owned session-cache key: the request dimensions ([`Session`] is borrowed, so the
/// cache owns `String` copies) plus the [`Mode`]. sq-3jtd.6 added the issuer
/// slot; sq-0q7n added the clock (`now`) slot so a time-windowed conditional
/// grant re-checked at two different instants never returns a stale cached graph set
/// (two requests differing only by `now` — one inside a window, one after it — must not
/// collide).
pub(crate) type SessionKey =
    (Option<String>, Option<String>, Option<String>, Option<String>, Mode);

/// One session-cache entry: the same authorized graph set in the two shapes its two
/// consumers need — sorted (the v1 `FROM NAMED` rewrite, [`PodStore::accessible`])
/// and hashed (the engine [`DatasetView`], [`PodStore::accessible_set`]). Both are
/// `Arc`-shared per call; neither is ever copied after construction.
///
/// `Clone` is a cheap two-`Arc`-bump: sq-cnuqd, the sharded cache returns an
/// OWNED clone (it cannot hand out a borrow past its shard lock), and the caller re-shares
/// the same underlying `Vec`/`FxHashSet` — nothing is deep-copied.
#[derive(Clone)]
pub(crate) struct SessionSets {
    sorted: Arc<Vec<NamedNode>>,
    set: Arc<FxHashSet<Term>>,
}

/// sq-b7k7u (issue #1571) — one session's cache entry, partitioned by origin so
/// an ACL write to one pod does not cold-start every other pod's cached view.
///
/// `per_origin` holds the session's accessible graphs bucketed by origin
/// (`scheme://authority`); `memo` is the assembled + sorted full [`SessionSets`] the query
/// path returns (rebuilt from `per_origin` when dropped). `dirty` names origins whose slice
/// was invalidated by a scoped ACL write and must be re-derived on the next read; `computed`
/// records that `per_origin` has been fully populated at least once (a fresh entry does one
/// whole-store [`AuthIndex::accessible`] to seed all its buckets).
///
/// # Invariant (equivalence to a from-scratch rebuild)
///
/// Whenever `memo` is `Some`, it equals `AuthIndex::accessible(session, mode)` for the
/// current auth view: a scoped invalidation drops exactly the changed origins' slices + the
/// `memo` and marks those origins `dirty`; the next read re-derives only the dirty origins
/// via [`AuthIndex::accessible_in_origin`] and re-assembles. **Sound by construction —
/// diff-based** (sq-b7k7u fix): `reindex_with` diffs old vs new `AuthIndex`
/// per-origin and invalidates exactly the origins whose (allow, deny, cond) buckets changed.
/// No confinement lemma assumed: WAC agentGroup membership, foreign-subject triples, and
/// ACP cross-document indirection can all route a write at origin A through grants that
/// affect origin B; the diff catches every such case, because if B's grants changed, B's
/// index buckets changed. A FULL re-materialization drops the whole entry (the entry is
/// transient index state, never storage), so no stale grant can outlive a revocation.
#[derive(Default)]
pub(crate) struct SessionEntry {
    per_origin: FxHashMap<String, Vec<NamedNode>>,
    dirty: FxHashSet<String>,
    memo: Option<SessionSets>,
    computed: bool,
}

impl SessionEntry {
    /// Assemble a sorted full [`SessionSets`] from `sorted_full` (already ascending by IRI).
    fn sets_from(sorted_full: Vec<NamedNode>) -> SessionSets {
        let set = sorted_full.iter().map(|n| Term::NamedNode(n.clone())).collect();
        SessionSets { sorted: Arc::new(sorted_full), set: Arc::new(set) }
    }

    /// sq-cnuqd — (re-)derive this entry's memoized [`SessionSets`] against the
    /// pinned `auth` snapshot, returning an owned clone of the memo. This is the exact
    /// compute logic the pre-sharded `session_sets` ran inline; it now lives here so the
    /// sharded cache can invoke it under its shard write-lock via `get_or_compute`.
    ///
    /// - A COLD entry (`!computed`) does ONE whole-store [`AuthIndex::accessible`] and
    ///   splits the result into per-origin buckets to seed the entry.
    /// - A SCOPED-INVALIDATED entry (`computed`, some `dirty` origins) re-derives ONLY its
    ///   dirty origins via [`AuthIndex::accessible_in_origin`] and reuses every warm slice.
    ///
    /// The assembled set is byte-for-byte `auth.accessible(s, mode)` for the pinned auth
    /// view — sound by construction: `reindex_with` marks dirty exactly the origins whose
    /// index buckets changed. Generation pinning (#1584): `auth` is a single `Arc` snapshot,
    /// so a re-materialization racing this fill cannot yield a half-old/half-new set.
    fn fill(&mut self, auth: &AuthIndex, s: &Session, mode: Mode) -> SessionSets {
        if !self.computed {
            // Cold: one whole-store walk, split into origin buckets to seed the entry.
            let full = auth.accessible(s, mode);
            self.per_origin.clear();
            for g in &full {
                self.per_origin
                    .entry(loader::iri_origin(g.as_str()).to_owned())
                    .or_default()
                    .push(g.clone());
            }
            self.dirty.clear();
            self.computed = true;
            let sets = SessionEntry::sets_from(full);
            self.memo = Some(sets.clone());
            sets
        } else {
            // Scoped-invalidated: re-derive only the dirty origins, reuse the rest.
            let dirty: Vec<String> = self.dirty.drain().collect();
            for origin in dirty {
                let slice = auth.accessible_in_origin(s, mode, &origin);
                if slice.is_empty() {
                    self.per_origin.remove(&origin);
                } else {
                    self.per_origin.insert(origin, slice);
                }
            }
            let mut full: Vec<NamedNode> = self.per_origin.values().flatten().cloned().collect();
            full.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
            let sets = SessionEntry::sets_from(full);
            self.memo = Some(sets.clone());
            sets
        }
    }
}

/// sq-b7k7u (issue #1571) — how far a re-materialization must invalidate the
/// per-session cache. `Full` (the default for any change whose blast radius is the whole
/// store) clears every entry; `Origin` (an atomic single-`.acl`/`.acr` `put_acl`/`delete_acl`)
/// triggers diff-based invalidation: `reindex_with` diffs old vs new `AuthIndex` per-origin
/// and invalidates exactly the origins whose buckets changed — which may include origins
/// beyond the ACL's own when a cross-origin dependency (agentGroup, foreign-subject grant,
/// ACP cross-document indirection) is involved. Falls back to `Full` when the matcher maps
/// change (they are not origin-bucketed). sq-b7k7u fix: the origin hint is no
/// longer carried — the actual changed origins are derived entirely from the index diff.
#[derive(Clone, Copy)]
enum ReindexScope {
    Full,
    Origin,
}

/// Why a full run stands in for a scoped rebuild ([`PodStore::rebuild_after_write`]), and the
/// index of the store's documents, when there is one.
type Fallback = (ScopeFallback, Option<deps::ControlDeps>);

/// The stored facts a failed commit judges (see [`PodStore::touched_with_facts`]).
enum TouchedFacts {
    /// Every resource, judged against the resources before the commit.
    All(StoredGraphs),
    /// These resources, and whether each existed before the commit.
    Some { resources: Vec<String>, held: Vec<bool> },
}

impl PodStore {
    /// Wrap a loaded dataset (e.g. `Graph::load_dataset(nquads, "nquads")`). No auth
    /// view yet — every session sees nothing until a `materialize_*` call (fail-closed).
    /// Named graphs under the reserved `urn:sparq:` space are dropped: a loaded dataset
    /// must not smuggle in the rewrite sentinel or a forged auth view.
    ///
    /// # Examples
    ///
    /// A dataset that arrives carrying a forged `<urn:sparq:auth>` grant is stripped
    /// at this boundary, and the un-materialized store fails closed:
    ///
    /// ```
    /// use sparq_solid::{PodStore, Session, Mode};
    ///
    /// let forged = r#"
    /// <https://pod.ex/secret#it> <https://ex.dev/ns#title> "secret" <https://pod.ex/secret> .
    /// <https://mallory.ex/card#me> <https://sparq.dev/ns/auth#read> <https://pod.ex/secret> <urn:sparq:auth> .
    /// "#;
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(forged, "nquads")?);
    /// let mallory = Session { agent: Some("https://mallory.ex/card#me"), client: None, issuer: None, now: None };
    /// assert!(store.accessible(&mallory, Mode::Read).is_empty());
    /// # Ok::<(), String>(())
    /// ```
    ///
    /// A graph that refuses writes (opened read-only, or frozen) is replaced by an in-memory
    /// [`fork`](Graph::fork) of it. A directory-backed input removes reserved slots through
    /// durable drops, retaining its root; if that cannot complete, it uses a fork instead.
    /// Only views materialized by this store are served.
    #[cfg_attr(not(feature = "pattern-scope"), allow(clippy::useless_conversion))]
    pub fn new(mut graph: Graph) -> PodStore {
        if graph.check_writable().is_err() {
            graph = graph.fork();
        }
        if loader::strip_reserved_graphs(&mut graph).is_err() {
            graph = graph.fork();
            loader::strip_reserved_graphs(&mut graph).expect("a fork is in memory");
        }
        PodStore {
            graph: graph.into(),
            #[cfg(feature = "pattern-scope")]
            scope_caches: Default::default(),
            auth: Arc::new(AuthIndex::default()),
            epoch: 0,
            acl_index: OnceLock::new(), // sq-j8qtt: built lazily on first decide
            group_docs: OnceLock::new(), // #55: built lazily on first update
            input_group_docs: OnceLock::new(),
            cache: session_cache::SessionCache::new(), // sq-cnuqd: bounded + sharded
            #[cfg(feature = "odrl-bridge")]
            bridge_ledger: odrl_bridge::BridgeLedger::new(),
            view_dropped: false,
            last_rebuild: None,
            #[cfg(feature = "odrl-bridge")]
            odrl: odrl_enforce::OdrlEnforcement::default(),
            #[cfg(feature = "trust-graph")]
            trust: trust_wire::TrustState::default(),
            #[cfg(feature = "odrl-bridge")]
            statically_covered: Arc::default(),
            acp_context: Default::default(),
            acp_uses_provenance: false,
            acp_context_stale: false,
            installed_acp: None,
            acr_controlled: FxHashSet::default(),
            auth_limits: default_auth_limits(),
            auth_budget: default_auth_budget(),
            scoped: None,
            rebuilds: (0, 0),
        }
    }

    /// Set the reasoning allowance every later authorization materialization of this store
    /// runs under, in place of [`default_auth_limits`].
    ///
    /// Raise it for a pod whose policies the default allowance refuses (the refusal names
    /// the limit it reached, and [`is_auth_allowance_refusal`] tells it from any other
    /// materialization error); lower it to cap the work one materialization may do. It
    /// applies to the WAC and ACP views alike, and to every rebuild the store makes on its
    /// own after an access-control write or an update — the view in force is not rebuilt, so
    /// a lowered allowance takes effect at the next materialization, not retroactively.
    ///
    /// # Examples
    ///
    /// ```
    /// let mut limits = sparq_solid::default_auth_limits();
    /// limits.max_join_rows = 1 << 30;
    /// let mut store = sparq_solid::PodStore::new(sparq_core::Graph::default());
    /// store.set_auth_limits(limits);
    /// assert_eq!(store.auth_limits().max_join_rows, 1 << 30);
    /// ```
    pub fn set_auth_limits(&mut self, limits: ClosureLimits) {
        self.auth_limits = limits;
        self.scoped = None;
    }

    /// The reasoning allowance this store materializes under
    /// ([`PodStore::set_auth_limits`]).
    pub fn auth_limits(&self) -> ClosureLimits {
        self.auth_limits
    }

    /// Set the input and whole-decision budget every later authorization materialization
    /// of this store runs under, in place of [`default_auth_budget`].
    ///
    /// [`PodStore::set_auth_limits`] bounds what the RULES may do inside ONE closure. This
    /// bounds the two things that sit outside that: the reasoning INPUT the pod's control
    /// documents become (per-document and source/resource aggregate bytes, generated
    /// lexical bytes separately via [`AuthBudget::max_generated_bytes`], the length of
    /// one term, and the number of facts), and the AGGREGATE work of all the closures one materialization
    /// runs — three for an ACP view, five for a bridged ODRL policy — which a per-closure
    /// allowance cannot bound.
    ///
    /// It applies to the WAC and ACP views alike, and to every rebuild the store makes on
    /// its own after an access-control write or an update. Rollback and post-commit
    /// rebuilds omit only the elapsed-time deadline via [`AuthBudget::without_deadline`];
    /// candidate admission retains the configured deadline. The view in force is not
    /// rebuilt, so a lowered budget takes effect at the next materialization, not
    /// retroactively. A refusal carries the same typed [`AuthAllowance`] kind a reasoning
    /// allowance refusal does, and [`auth_allowance_refusal`] reads it the same way.
    ///
    /// # Examples
    ///
    /// ```
    /// let mut budget = sparq_solid::default_auth_budget();
    /// budget.max_input_facts = 1 << 20;
    /// let mut store = sparq_solid::PodStore::new(sparq_core::Graph::default());
    /// store.set_auth_budget(budget);
    /// assert_eq!(store.auth_budget().max_input_facts, 1 << 20);
    /// ```
    pub fn set_auth_budget(&mut self, budget: AuthBudget) {
        self.auth_budget = budget;
        self.scoped = None;
    }

    /// The input and whole-decision budget this store materializes under
    /// ([`PodStore::set_auth_budget`]).
    pub fn auth_budget(&self) -> AuthBudget {
        self.auth_budget
    }

    /// (Re-)materialize the WAC auth view from the `.acl` graphs: a run over the whole
    /// store. Call again after changing an ACL or group document directly
    /// ([`PodStore::graph_unchecked_mut`]); the store's own write entry points rebuild the
    /// view themselves, where they can only for the origins the write affects
    /// ([`MaterializeStats::scoped_origins`]).
    ///
    /// Re-materializing bumps the epoch and drops the whole session cache, so
    /// revocations take effect immediately.
    ///
    /// # Errors
    ///
    /// Returns `Err` if reasoning or durable view installation fails. Input and reasoning
    /// refusals leave the previous auth view (if any) in place. A document stating a triple
    /// it may not (one about a node outside it, a
    /// minted name, a reserved principal such as a `urn:sparq:` IRI or one containing
    /// `&client=`, or view vocabulary) is not an error: the loader rejects it whole and the
    /// resources it governs get no grant from any source.
    pub fn materialize_wac(&mut self) -> Result<MaterializeStats, String> {
        self.materialize_wac_in(&mut AuthLedger::new(self.auth_budget))
    }

    /// Materialize WAC on the request ledger already used for ingestion.
    /// Input enumeration and closure work consume its remaining allowances.
    pub fn materialize_wac_in(
        &mut self,
        ledger: &mut AuthLedger,
    ) -> Result<MaterializeStats, String> {
        self.materialize_wac_ledger(ReindexScope::Full, ledger, None)
    }

    /// Materialize ACP using its stored context and the request's remaining ledger.
    pub fn materialize_acp_in(
        &mut self,
        ledger: &mut AuthLedger,
    ) -> Result<MaterializeStats, String> {
        self.usable_acp_context()?;
        let (provenance, credentials) = self.acp_context.clone();
        self.materialize_acp_ledger(
            &provenance,
            &credentials,
            ReindexScope::Full,
            false,
            ledger,
            None,
        )
    }

    /// The timings of the last successful WAC or ACP rebuild of the auth view, including one
    /// an access-control write ([`PodStore::put_acl`], [`PodStore::delete_acl`]) or an update
    /// that rebuilds the view (one changing an access-control or group document, or the
    /// stored provenance an ACP view reads) ran. `None` before the first. A grant installed
    /// on top of the view (a bridged ODRL or trust grant) is not a rebuild and records none.
    ///
    /// An update that changes rules first materializes them on a fork of the store, to
    /// refuse rules that cannot be materialized before anything changes. That check is not
    /// recorded: `last_rebuild` holds only the rebuild the commit ran, so the update's total
    /// reasoning work is about twice what it shows.
    pub fn last_rebuild(&self) -> Option<&MaterializeStats> {
        self.last_rebuild.as_ref()
    }

    /// The one WAC install path: the store's own rebuilds and request-ledger builds
    /// ([`PodStore::materialize_wac_in`]) differ only in the ledger they spend. The session
    /// cache is invalidated at `scope`, so an atomic single-`.acl` `put_acl` does not
    /// cold-start every other pod's cached sets (issue #1571).
    ///
    /// `fallback` is given for a rebuild after an access-control write. Only then is state
    /// retained for the next one to start from, so a store whose rules are never written
    /// keeps no second copy of its view.
    fn materialize_wac_ledger(
        &mut self,
        scope: ReindexScope,
        ledger: &mut AuthLedger,
        fallback: Option<Fallback>,
    ) -> Result<MaterializeStats, String> {
        // The provenance pruning below enumerates this store's resources, which BUILDS their
        // container chains — so it is charged against the store's budget, and before the
        // materialization installs anything: a stored name past the enumeration caps refuses
        // the whole rebuild, fail-closed, with the view in force untouched.
        let mut clock = materialize::Clock::start();
        self.scoped = None;
        let (reason, retain) = fallback.unzip();
        let resources = self.enumerate_resources(ledger.materialize_deadline())?;
        let enumerate_millis = clock.lap();
        let (mut stats, retained) =
            materialize::materialize_wac_in(&mut self.graph, self.auth_limits, ledger, retain)?;
        self.scoped = retained;
        stats.add_assembly(enumerate_millis);
        clock.lap(); // the materialization timed its own phases
        // Stored creator and owner facts of resources gone with their access control resource
        // go at any rebuild, so an ACP view built later never revives them.
        let provenance = std::mem::take(&mut self.acp_context.0);
        self.acp_context.0 = self.existing_provenance(&provenance, false, &resources);
        self.record_static_coverage();
        self.view_dropped = false;
        self.acp_uses_provenance = false;
        self.installed_acp = Some(false);
        self.reconcile_bridged_after_static()?;
        self.reindex_with(scope);
        stats.index_millis = clock.lap();
        stats.fallback = reason;
        Ok(self.record_rebuild(stats))
    }

    /// sq-dpk4 — after a wholesale static (WAC/ACP) re-materialization has
    /// rebuilt `<urn:sparq:auth>` (dropping any bridged grants that were on top),
    /// capture the fresh static view as the refresh baseline and REPLAY the bridge
    /// ledger so still-valid bridged grants are re-applied (and now-invalid ones stay
    /// retracted). This reconciles the two grant sources: a static re-run can never drop
    /// a valid bridged grant, and the replay can never widen or drop a static grant
    /// (the baseline is the static view verbatim). No-op without the `odrl-bridge`
    /// feature, or when no grants were ever bridged.
    #[cfg(feature = "odrl-bridge")]
    fn reconcile_bridged_after_static(&mut self) -> Result<(), String> {
        self.capture_static_baseline();
        // refresh() rebuilds from the just-captured baseline and replays the ledger. A static
        // materialization clears the drop first, so this always runs.
        self.refresh_bridged()?;
        Ok(())
    }

    /// Take the installed static view as the baseline a refresh of the bridged grants starts
    /// from.
    #[cfg(feature = "odrl-bridge")]
    fn capture_static_baseline(&mut self) {
        self.bridge_ledger.capture_static_baseline(&self.graph);
    }

    /// Feature-off twin: nothing is ever bridged.
    #[cfg(not(feature = "odrl-bridge"))]
    fn capture_static_baseline(&mut self) {}

    /// No-op stub when the bridge is compiled out — the core build has no bridged state.
    #[cfg(not(feature = "odrl-bridge"))]
    #[inline]
    fn reconcile_bridged_after_static(&mut self) -> Result<(), String> { Ok(()) }

    /// (Re-)materialize the ACP auth view from the `.acr` graphs.
    ///
    /// Same contract as [`PodStore::materialize_wac`] (three reasoning strata instead
    /// of one; measured ~1.1 s on the fixture in release).
    ///
    /// # Errors
    ///
    /// As [`PodStore::materialize_wac`]; also a reserved name in trusted provenance or
    /// credentials.
    ///
    /// The view uses the trusted context (provenance and credentials) last passed to
    /// [`PodStore::materialize_acp_with`] or [`PodStore::materialize_acp_with_credentials`],
    /// none until then; pass empty ones to those to clear it, and current ones when a
    /// credential holding expires or is revoked. The creator and owner of a resource that no
    /// longer exists are dropped from it unless its own `.acr` is stored and was when the
    /// provenance was last installed.
    pub fn materialize_acp(&mut self) -> Result<MaterializeStats, String> {
        self.materialize_acp_in(&mut AuthLedger::new(self.auth_budget))
    }

    /// Rebuild the view after a write to the rules or to the provenance it depends on, the
    /// model having been checked: only the origins the write affects when [`scoped`] can show
    /// that is enough, else (counted, and named in [`MaterializeStats::fallback`]) the whole
    /// view, invalidating the session cache at `scope`. As for a full run, an `Err` leaves
    /// the view as it was, or a failed install of it to the caller.
    pub(crate) fn rebuild_after_write(
        &mut self,
        acp: bool,
        scope: ReindexScope,
    ) -> Result<MaterializeStats, String> {
        let deadline = budget::MaterializeDeadline::new(self.auth_budget);
        if acp {
            self.usable_acp_context()?;
        }
        // Taken, so whatever fails below leaves none and the next rebuild runs in full.
        let (reason, deps) = match self.scoped.take().filter(|r| r.is_acp() == acp) {
            None => (ScopeFallback::NoRetainedState, None),
            Some(retained) => {
                let plan = retained.derive(
                    &self.graph,
                    &retained.touched,
                    (&self.acp_context.0, &self.acp_context.1),
                    self.auth_limits,
                    self.auth_budget,
                    deadline,
                );
                match plan {
                    Ok(plan) => return self.install_scoped(retained, plan, deadline),
                    Err(reason) => (reason, Some(retained.into_deps(&self.graph))),
                }
            }
        };
        let fallback = Some((reason, deps));
        let ledger = &mut AuthLedger::with_deadline(self.auth_budget, deadline);
        if acp {
            let (provenance, credentials) = self.acp_context.clone();
            self.materialize_acp_ledger(&provenance, &credentials, scope, false, ledger, fallback)
        } else {
            self.materialize_wac_ledger(scope, ledger, fallback)
        }
    }

    /// Install `plan`, derived from `retained`, with everything a full rebuild keeps in step
    /// with the view.
    fn install_scoped(
        &mut self,
        mut retained: scoped::Retained,
        plan: scoped::Plan,
        deadline: budget::MaterializeDeadline,
    ) -> Result<MaterializeStats, String> {
        let mut clock = materialize::Clock::start();
        deadline.check()?;
        let (assemble, reason) = (plan.assemble_millis, plan.reason_millis);
        let mut stats = MaterializeStats {
            strata_facts: plan.strata_facts.clone(),
            ..Default::default()
        };
        let written: Vec<String> = retained
            .touched
            .control_documents()
            .map(str::to_owned)
            .collect();
        let delta = retained.apply(plan);
        stats.scoped_origins = Some(delta.replaced.len());

        // The delta applies only to the static view itself, and not for ever: its dictionary
        // and overlay grow with every write.
        let view = Term::NamedNode(NamedNode::new_unchecked(AUTH_GRAPH));
        let small =
            |g: &Graph| g.is_directory_backed() || g.pending_delta_len() <= g.len().max(4096);
        let patched = !retained.overlaid
            && self.graph.named_graph(&view).is_some_and(small)
            && loader::apply_view_delta(&mut self.graph, &delta.inserts, &delta.deletes)?;
        if !patched {
            materialize::replace_view(&mut self.graph, retained.view(), deadline)?;
            retained.overlaid = false;
        }
        stats.auth_triples = self.graph.named_graph(&view).map_or(0, Graph::len);
        stats.set_phases(assemble, reason, clock.lap());

        self.prune_provenance(&delta.replaced, &written);
        self.acp_uses_provenance = retained.is_acp() && retained.any_provenance();
        self.record_static_coverage();
        if patched {
            self.capture_static_baseline();
            let origins = delta.replaced.iter().map(|(origin, _)| origin.as_str());
            let now: Vec<_> = origins
                .clone()
                .flat_map(|origin| retained.triples_at(origin))
                .collect();
            Arc::make_mut(&mut self.auth).replace(&delta.replaced, now.iter().copied());
            for origin in origins {
                self.cache.invalidate_origin(origin);
            }
            self.epoch += 1;
            match self.acl_index.get_mut() {
                Some(index) => written
                    .iter()
                    .for_each(|doc| index.update(&self.graph, doc)),
                None => drop(self.acl_index()),
            }
            if delta.groups_changed {
                self.group_docs.take();
            }
            // Which documents are accepted may have changed.
            self.input_group_docs.take();
            self.scoped = Some(retained);
        } else {
            self.scoped = Some(retained);
            self.reconcile_bridged_after_static()?;
            self.reindex_with(ReindexScope::Origin);
        }
        stats.index_millis = clock.lap();
        Ok(self.record_rebuild(stats))
    }

    /// [`PodStore::existing_provenance`] after a rebuild of the origins `replaced` names for
    /// writes to the access-control documents `written`: no other origin's resources, and no
    /// other `.acr`, changed. The resource of a written `.acr` is judged also when the view does
    /// not read the document, since a WAC view derives no origin again for it.
    fn prune_provenance(&mut self, replaced: &[(String, Vec<[Term; 3]>)], written: &[String]) {
        let before = std::mem::take(&mut self.acr_controlled);
        let was = |r: &str| before.contains(r);
        let changed: FxHashMap<&str, bool> = written
            .iter()
            .filter_map(|doc| doc.strip_suffix(loader::ACR_SUFFIX).map(|r| (r, doc)))
            .map(|(r, doc)| {
                let name = Term::NamedNode(NamedNode::new_unchecked(doc.as_str()));
                (r, self.graph.named_graph(&name).is_some())
            })
            .collect();
        let controlled = |r: &str| changed.get(r).copied().unwrap_or_else(|| was(r));
        if !self.acp_context.0.is_empty() {
            let resources = loader::ResourceGraphs::of(&self.graph);
            self.acp_context.0.retain(|r| {
                let derived = replaced
                    .iter()
                    .any(|(origin, _)| origin == loader::iri_origin(r));
                !(derived || changed.contains_key(r))
                    || resources.holds(r)
                    || (controlled(r) && was(r))
            });
        }
        let changed: Vec<(String, bool)> = changed
            .into_iter()
            .map(|(r, now)| (r.to_owned(), now))
            .collect();
        self.acr_controlled = before;
        for (r, now) in changed {
            if now {
                self.acr_controlled.insert(r);
            } else {
                self.acr_controlled.remove(&r);
            }
        }
    }

    /// Record the rebuild `stats` describes, with the counts so far.
    fn record_rebuild(&mut self, mut stats: MaterializeStats) -> MaterializeStats {
        self.rebuilds.0 += u64::from(stats.scoped_origins.is_some());
        self.rebuilds.1 += u64::from(stats.fallback.is_some());
        (stats.scoped_rebuilds, stats.fallback_rebuilds) = self.rebuilds;
        self.last_rebuild = Some(stats.clone());
        stats
    }

    /// Refuse a rebuild from the stored context while it may not describe the stored graphs.
    fn usable_acp_context(&self) -> Result<(), String> {
        if self.acp_context_stale {
            return Err("the stored creator/owner provenance may not describe the store after a \
                        change that failed part way; materialize with the trusted context again"
                .to_owned());
        }
        Ok(())
    }

    /// The creator/owner provenance in the stored ACP context.
    pub fn acp_provenance(&self) -> &AccessProvenance {
        &self.acp_context.0
    }

    /// Install the WAC or ACP view, the model having been checked (`checked`).
    ///
    /// The token says a check ran; it does not say which model it ran for, and this helper
    /// is the last thing before the view is replaced — so the check is re-run here against
    /// the `acp` actually being installed. A caller that took its token for the other model
    /// is refused, with nothing installed.
    fn install_model(
        &mut self,
        acp: bool,
        _checked: ModelChecked,
    ) -> Result<MaterializeStats, String> {
        self.matching_model(acp)?;
        if acp {
            self.materialize_acp()
        } else {
            self.materialize_wac()
        }
    }

    /// The underlying dataset, read-only: pod documents, `.acl`/`.acr` graphs, and (after a
    /// `materialize_*` call) the `<urn:sparq:auth>` view.
    ///
    /// A query a session is entitled to goes through [`PodStore::query_as`] or
    /// [`PodStore::view_for`] instead; this is the whole dataset, with no authorization
    /// applied.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The underlying dataset, mutable — for a caller that makes the authorization view and
    /// the stored provenance follow its edit ITSELF.
    ///
    /// An edit made here is invisible to the store until it is told: the session index, the
    /// authorization view and the creator/owner facts all still describe the dataset as it
    /// was. Take [`PodStore::stored_graphs`] before the edit and call
    /// [`PodStore::rematerialize_after_edit`] after it, before any other write or rebuild, so
    /// the provenance follows it. A `materialize_*` call alone only drops the facts of
    /// resources that no longer exist unless their `.acr` is stored and was at the last
    /// install, so a removal and re-adding the store was never told of leaves the earlier
    /// facts in place (the two cannot be told apart).
    ///
    /// Prefer the store's own write entry points ([`PodStore::update_as`],
    /// [`PodStore::put_acl`], [`PodStore::delete_acl`], …), which keep all of that in step.
    pub fn graph_unchecked_mut(&mut self) -> &mut Graph {
        self.scoped = None;
        &mut self.graph
    }

    /// Whether `iri` is a resource of the authorization view: a stored graph the view reads
    /// as a resource, or a container with a stored graph below it (the store's own resource
    /// enumeration, the one a decision about `iri` is made against).
    ///
    /// Reserved graphs, `.acl`/`.acr` control documents and names above an authority root are
    /// not resources, and neither is a container with nothing stored below it.
    pub fn holds_resource(&self, iri: &str) -> bool {
        loader::held(&self.graph, &[iri.to_owned()])[0]
    }

    /// The names of the stored graphs, taken by a caller before it changes `graph` directly
    /// (adding or removing graphs), for [`PodStore::rematerialize_after_edit`].
    pub fn stored_graphs(&self) -> StoredGraphs {
        StoredGraphs(
            self.graph
                .named()
                .iter()
                .filter_map(|(n, _)| match n {
                    Term::NamedNode(n) => Some(n.as_str().to_owned()),
                    _ => None,
                })
                .collect(),
        )
    }

    /// Rebuild the auth view (ACP when `acp`, else WAC) after a caller changed the dataset
    /// directly ([`PodStore::graph_unchecked_mut`]) since it took `before`
    /// ([`PodStore::stored_graphs`]), such as the MCP server creating or deleting a resource. The stored provenance follows the change's net
    /// effect as an update's does (see [`PodStore::materialize_acp_with_credentials`]): a
    /// resource keeps its creator and owner if it exists before and after the edit, or its own
    /// `.acr` is stored throughout it, and loses them otherwise; every resource that exists
    /// after the edit and did not before AND is named in `created` gets `creator` (the acting
    /// agent, when the view takes it as a principal) unless its own `.acr` was stored before
    /// it. `created` names the resources the caller itself created — the document it wrote,
    /// the container it was asked to create — so a container the edit brings into being
    /// alongside one of them (an ancestor that had nothing stored below it) keeps no creator,
    /// and a writer cannot become the creator of a container above what it wrote. The edit is seen only as
    /// the difference between the graph names stored before and after it, so an `.acr` whose
    /// content it replaces counts as stored throughout. The view and the provenance are installed together, and
    /// only if the rebuild succeeds.
    ///
    /// A resource named in `created` that the edit stores where it did not exist before is
    /// recorded even when it existed earlier and was removed: a resource created again under
    /// the same IRI has whoever created it again as its creator. So
    /// where an `.acr` above it gives creators a mode, a writer that removes such a resource
    /// and writes it again holds that mode over it; a resource with an `.acr` of its own
    /// stored throughout keeps its facts instead.
    ///
    /// # Errors
    ///
    /// As [`PodStore::materialize_acp`] / [`PodStore::materialize_wac`]; the view and the
    /// stored provenance are then unchanged, and the caller restores the dataset. Also an
    /// `Err` when `acp` is not the model the view in force was built under, since rebuilding
    /// under the other model would drop every grant and deny the one in force decides.
    pub fn rematerialize_after_edit(
        &mut self,
        before: &StoredGraphs,
        creator: Option<&str>,
        created: &[&str],
        acp: bool,
    ) -> Result<MaterializeStats, String> {
        // The staged rebuild below installs the model `acp` names: checked before it runs.
        let _checked = self.matching_model(acp)?;
        let events = lifecycle::edit_events(&before.0, &self.graph);
        // Replay borrows names and container prefixes. Only additions face per-name caps;
        // removing a name remains possible after the budget has been lowered.
        let staged = lifecycle::provenance_after_names(
            &before.0,
            &events,
            &self.acp_context.0,
            creator,
            Some(created),
            &self.acr_controlled,
            self.auth_budget,
        )?
        .unwrap_or_else(|| self.acp_context.0.clone());
        if acp {
            self.usable_acp_context()?;
            let credentials = self.acp_context.1.clone();
            let ledger = &mut AuthLedger::new(self.auth_budget);
            self.materialize_acp_ledger(
                &staged,
                &credentials,
                ReindexScope::Full,
                false,
                ledger,
                None,
            )
        } else {
            let kept = std::mem::replace(&mut self.acp_context.0, staged);
            self.materialize_wac().inspect_err(|_| self.acp_context.0 = kept)
        }
        .map_err(loader::write_admission_refusal)
    }

    /// The resources whose stored facts a commit of `effects` that fails past its commit point
    /// is to judge, and which of them exist now: each resource with a fact among the graphs
    /// `effects` name, the resources an `.acr` among them governs, and every container above
    /// either; every resource for a `CLEAR`/`DROP` of more than one graph. `None` when no
    /// facts are stored, so nothing is to be judged.
    fn touched_with_facts(&self, effects: &[sparq_engine::UpdateEffect]) -> Option<TouchedFacts> {
        use sparq_engine::UpdateEffect;
        use spargebra::algebra::GraphTarget;
        let provenance = &self.acp_context.0;
        if provenance.is_empty() {
            return None;
        }
        let mut names: Vec<&str> = Vec::new();
        for effect in effects {
            match effect {
                UpdateEffect::Delta { slot: Some(Term::NamedNode(n)), .. } => names.push(n.as_str()),
                UpdateEffect::Create(Term::NamedNode(n)) => names.push(n.as_str()),
                UpdateEffect::Clear(t) | UpdateEffect::Drop(t) => match t {
                    GraphTarget::NamedNode(n) => names.push(n.as_str()),
                    GraphTarget::DefaultGraph => {}
                    _ => return Some(TouchedFacts::All(self.stored_graphs())),
                },
                _ => {}
            }
        }
        let mut resources: Vec<String> = Vec::new();
        for name in names {
            let mut r = Some(name.strip_suffix(loader::ACR_SUFFIX).unwrap_or(name));
            while let Some(at) = r {
                if (provenance.creator(at).is_some() || provenance.owner(at).is_some())
                    && !resources.iter().any(|known| known == at)
                {
                    resources.push(at.to_owned());
                }
                r = loader::parent_iri(at);
            }
        }
        let held = loader::held(&self.graph, &resources);
        Some(TouchedFacts::Some { resources, held })
    }

    /// After a commit that fails past its commit point, forget the stored facts of every
    /// resource in `touched` (see [`PodStore::touched_with_facts`]) except one that exists
    /// both before the update and now: as for a committed change, a resource that exists
    /// before and after it keeps its creator and owner, whatever happened in between.
    fn forget_touched(&mut self, touched: Option<TouchedFacts>) {
        match touched {
            None => {}
            Some(TouchedFacts::All(before)) => {
                let before =
                    loader::ResourceGraphs::from_names(before.0.iter().map(String::as_str));
                let after = loader::ResourceGraphs::of(&self.graph);
                self.acp_context.0.retain(|r| before.holds(r) && after.holds(r));
            }
            Some(TouchedFacts::Some { resources, held }) => {
                let now = loader::held(&self.graph, &resources);
                for (r, (before, after)) in resources.iter().zip(held.into_iter().zip(now)) {
                    if !(before && after) {
                        self.acp_context.0.forget(r);
                    }
                }
            }
        }
    }

    /// `provenance` for only the resources the auth view of the store holds (the loader's own
    /// resource enumeration, [`loader::resources`]) and those whose own access control
    /// resource is stored and was when the provenance was last installed, or, for facts the
    /// caller supplies (`supplied`) that differ from the stored ones, is stored now (see
    /// [`lifecycle`]); stored facts passed back are judged as stored. Records which resources
    /// have their `.acr` stored, for the next install.
    /// This store's resources, with their containers ([`loader::resources`]), charged
    /// against the store's [`AuthBudget`].
    ///
    /// The names are the store's own, but their container chains are BUILT by the walk, so
    /// the cost is set by the names (one owned prefix string per container) rather than by
    /// what is already held. A name past [`AuthBudget::max_resource_iri_bytes`] /
    /// [`AuthBudget::max_resource_path_depth`], or an enumeration past the aggregate
    /// [`AuthBudget::max_input_bytes`], is `Err` — the typed [`AuthAllowance`] refusal the
    /// materialization path gives for the same name — and the caller refuses the rebuild
    /// before anything is installed, so an already-stored name past the caps makes the
    /// authorization view refuse rather than letting the walk run unbounded.
    fn enumerate_resources(
        &self,
        deadline: budget::MaterializeDeadline,
    ) -> Result<FxHashSet<String>, String> {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        materialize::ENUMERATE_DELAY.with(|delay| std::thread::sleep(delay.get()));
        loader::resources(
            &self.graph,
            &mut budget::AuthLedger::with_deadline(self.auth_budget, deadline),
        )
    }

    fn existing_provenance(
        &mut self,
        provenance: &AccessProvenance,
        supplied: bool,
        resources: &FxHashSet<String>,
    ) -> AccessProvenance {
        let controlled: FxHashSet<String> = loader::controlled_resources(&self.graph)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let (before, stored) = (&self.acr_controlled, &self.acp_context.0);
        let new = |r: &str| {
            (provenance.creator(r), provenance.owner(r)) != (stored.creator(r), stored.owner(r))
        };
        let mut kept = provenance.clone();
        kept.retain(|r| {
            resources.contains(r)
                || (controlled.contains(r) && (before.contains(r) || (supplied && new(r))))
        });
        self.acr_controlled = controlled;
        kept
    }

    /// (Re-)materialize the ACP auth view using TRUSTED per-resource creator/owner facts,
    /// resolving `acp:CreatorAgent` / `acp:OwnerAgent` matchers (sq-3jtd.5).
    ///
    /// Identical to [`PodStore::materialize_acp`], but `provenance` supplies "who
    /// created/owns `<r>`" for the resources whose ACP policies use a `CreatorAgent` /
    /// `OwnerAgent` matcher. `provenance` is the **trusted channel** for those facts: they
    /// are asserted by the caller (the storage layer that minted the resource) and are
    /// **never** read from the resource graph — a writer who embeds `<r> solidx:creator
    /// <self>` in a document they control cannot thereby grant themselves access (design
    /// doc §2.4). The store keeps `provenance`, with no credentials, for the ACP rebuilds it
    /// makes itself (after an access-control write or an update, and
    /// [`PodStore::materialize_acp`]), and forgets a resource's facts once it does not
    /// exist unless its own `.acr` is stored and was at the previous install (facts that
    /// differ from the stored ones are taken as supplied); call again when it changes.
    ///
    /// # Errors
    ///
    /// As [`PodStore::materialize_acp`], plus an `Err` if a creator/owner WebID collides
    /// with the reserved principal encoding (starts with `urn:sparq:` or contains the
    /// literal `&client=`).
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{AccessProvenance, Mode, PodStore, Session};
    ///
    /// // A policy on /docs/ grants Read to the resource's CREATOR.
    /// let acp = "http://www.w3.org/ns/solid/acp#";
    /// let nquads = format!(
    ///     "<https://pod.ex/docs/d0.ttl#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/docs/d0.ttl> .\n\
    ///      <https://pod.ex/docs/.acr> <{acp}memberAccessControl> <https://pod.ex/docs/.acr#c> <https://pod.ex/docs/.acr> .\n\
    ///      <https://pod.ex/docs/.acr#c> <{acp}apply> <https://pod.ex/docs/.acr#pol> <https://pod.ex/docs/.acr> .\n\
    ///      <https://pod.ex/docs/.acr#pol> <{acp}allow> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/docs/.acr> .\n\
    ///      <https://pod.ex/docs/.acr#pol> <{acp}allOf> <https://pod.ex/docs/.acr#m> <https://pod.ex/docs/.acr> .\n\
    ///      <https://pod.ex/docs/.acr#m> <{acp}agent> <{acp}CreatorAgent> <https://pod.ex/docs/.acr> .\n");
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(&nquads, "nquads")?);
    ///
    /// // The trusted storage layer says alice created d0.
    /// let mut prov = AccessProvenance::new();
    /// prov.set_creator("https://pod.ex/docs/d0.ttl", "https://alice.ex/card#me");
    /// store.materialize_acp_with(&prov)?;
    ///
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// let bob = Session { agent: Some("https://bob.ex/card#me"), client: None, issuer: None, now: None };
    /// assert_eq!(store.accessible(&alice, Mode::Read).len(), 1); // d0 (her creation)
    /// assert_eq!(store.accessible(&bob, Mode::Read).len(), 0);   // not the creator
    /// # Ok::<(), String>(())
    /// ```
    pub fn materialize_acp_with(
        &mut self,
        provenance: &AccessProvenance,
    ) -> Result<MaterializeStats, String> {
        self.materialize_acp_with_credentials(provenance, &VerifiedCredentials::new())
    }

    /// (Re-)materialize the ACP auth view using TRUSTED creator/owner facts AND TRUSTED
    /// verified-credential holdings, resolving `acp:vc` matchers (sq-ysv3u).
    ///
    /// `acp:vc` gates a matcher on the requesting agent holding a Verifiable Credential that
    /// satisfies a stated requirement. sparq-solid never verifies a credential itself — the
    /// caller (a Solid server, or the opt-in `acp-vc` backend's
    /// `VerifiedCredentials::admit_data_integrity` — a code span rather than an intra-doc link,
    /// since that method exists only under that feature) verifies the presentation and records
    /// the resulting `(agent, requirement IRI)` holdings in `credentials`, which is the
    /// **trusted channel** for them: exactly like `provenance`, these facts are asserted by
    /// the caller and are **never** read from pod or `.acr` content, so an agent cannot
    /// self-grant by writing a forged holding into a document they control (design doc §2.4).
    ///
    /// `materialize_acp_with(&prov)` is exactly
    /// `materialize_acp_with_credentials(&prov, &VerifiedCredentials::new())` — with no
    /// credential supplied, **every** `acp:vc` matcher rejects every candidate (fail-closed).
    ///
    /// A resource whose creator and owner both equal the stored ones (such as
    /// [`PodStore::acp_provenance`] passed back, to refresh the credentials or after a failed
    /// update) is judged as stored: if it does not exist, its facts are kept only if its
    /// `.acr` was stored at the last install (after a commit that fails past its commit point,
    /// none is, and the facts of every resource the update touched are already forgotten
    /// unless it existed both before the update and after the failure). A
    /// resource whose creator or owner differs is taken as given in full.
    ///
    /// # Errors
    ///
    /// As [`PodStore::materialize_acp_with`], plus an `Err` if a credential holder's WebID
    /// collides with the reserved principal encoding.
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{AccessProvenance, Mode, PodStore, Session, VerifiedCredentials};
    ///
    /// // A policy on /clinic/ grants Read only to holders of an "over 18" credential.
    /// let acp = "http://www.w3.org/ns/solid/acp#";
    /// let req = "https://issuer.ex/req#OverEighteen";
    /// let nquads = format!(
    ///     "<https://pod.ex/clinic/d0.ttl#it> <https://ex.dev/ns#k> \"v\" <https://pod.ex/clinic/d0.ttl> .\n\
    ///      <https://pod.ex/clinic/.acr> <{acp}memberAccessControl> <https://pod.ex/clinic/.acr#c> <https://pod.ex/clinic/.acr> .\n\
    ///      <https://pod.ex/clinic/.acr#c> <{acp}apply> <https://pod.ex/clinic/.acr#pol> <https://pod.ex/clinic/.acr> .\n\
    ///      <https://pod.ex/clinic/.acr#pol> <{acp}allow> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/clinic/.acr> .\n\
    ///      <https://pod.ex/clinic/.acr#pol> <{acp}allOf> <https://pod.ex/clinic/.acr#m> <https://pod.ex/clinic/.acr> .\n\
    ///      <https://pod.ex/clinic/.acr#m> <{acp}vc> <{req}> <https://pod.ex/clinic/.acr> .\n");
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(&nquads, "nquads")?);
    ///
    /// // With no credential presented the policy grants NOBODY — not even anonymously.
    /// store.materialize_acp()?;
    /// let anon = Session::default();
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// assert_eq!(store.accessible(&anon, Mode::Read).len(), 0);
    /// assert_eq!(store.accessible(&alice, Mode::Read).len(), 0);
    ///
    /// // The caller verified alice's credential and asserts the holding.
    /// let mut creds = VerifiedCredentials::new();
    /// creds.hold("https://alice.ex/card#me", req);
    /// store.materialize_acp_with_credentials(&AccessProvenance::new(), &creds)?;
    /// assert_eq!(store.accessible(&alice, Mode::Read).len(), 1); // d0
    /// assert_eq!(store.accessible(&anon, Mode::Read).len(), 0);  // still nothing
    /// # Ok::<(), String>(())
    /// ```
    pub fn materialize_acp_with_credentials(
        &mut self,
        provenance: &AccessProvenance,
        credentials: &VerifiedCredentials,
    ) -> Result<MaterializeStats, String> {
        let ledger = &mut AuthLedger::new(self.auth_budget);
        self.materialize_acp_ledger(
            provenance,
            credentials,
            ReindexScope::Full,
            true,
            ledger,
            None,
        )
    }

    /// The one ACP install path, shared with [`PodStore::materialize_acp_in`].
    fn materialize_acp_ledger(
        &mut self,
        provenance: &AccessProvenance,
        credentials: &VerifiedCredentials,
        scope: ReindexScope,
        supplied: bool,
        ledger: &mut AuthLedger,
        fallback: Option<Fallback>,
    ) -> Result<MaterializeStats, String> {
        // Metered, and before anything is installed — see [`PodStore::materialize_wac_ledger`].
        let mut clock = materialize::Clock::start();
        self.scoped = None;
        let (reason, retain) = fallback.unzip();
        let resources = self.enumerate_resources(ledger.materialize_deadline())?;
        let enumerate_millis = clock.lap();
        let (mut stats, retained) = materialize::materialize_acp_in(
            &mut self.graph,
            provenance,
            credentials,
            self.auth_limits,
            ledger,
            retain,
        )?;
        self.scoped = retained;
        stats.add_assembly(enumerate_millis);
        clock.lap(); // the materialization timed its own phases
        // Kept for exactly the resources the view was built over (see [`loader::resources`]).
        self.acp_context = (
            self.existing_provenance(provenance, supplied, &resources),
            credentials.clone(),
        );
        self.acp_uses_provenance = loader::control_documents_name_provenance(&self.graph);
        self.acp_context_stale = false;
        self.installed_acp = Some(true);
        self.record_static_coverage();
        self.view_dropped = false;
        self.reconcile_bridged_after_static()?;
        self.reindex_with(scope);
        stats.index_millis = clock.lap();
        stats.fallback = reason;
        Ok(self.record_rebuild(stats))
    }

    /// The single whole re-index seam (`self.auth` is assigned nowhere else, and patched only
    /// by [`PodStore::install_scoped`] — the #1577 sweep). Rebuilds the auth view and persistent
    /// structural ACL index in lock-step, and invalidates the session cache at `scope`:
    ///
    /// - [`ReindexScope::Full`] clears every session's cached set (a change that could touch
    ///   any pod — a wholesale re-materialization, a bridge/trust grant, a wildcard update);
    /// - [`ReindexScope::Origin`] (an atomic `put_acl`/`delete_acl` to one `.acl`/`.acr`)
    ///   uses **diff-based** invalidation (sq-b7k7u fix): the old and new
    ///   `AuthIndex` are compared per-origin, and exactly the origins whose (allow, deny,
    ///   cond) buckets changed are invalidated via `session_cache::SessionCache::invalidate_origin`. If
    ///   the matcher maps (`matcher_agents`/`matcher_clients`/`matcher_issuers`) differ — they
    ///   are not origin-bucketed and feed conditional-grant outcomes in any origin — the
    ///   fallback is a full cache clear. Correctness follows from index equality: if a
    ///   cross-origin dependency (agentGroup membership, foreign-subject grant, ACP cross-doc
    ///   indirection) causes a write at A to change B's grants, B's new index buckets differ
    ///   from B's old ones → B is invalidated automatically; no semantic confinement argument
    ///   needed.
    ///
    /// The structural `acl_index` is rebuilt either way — it can never be more stale than
    /// `auth`, so a rule change (put_acl/delete_acl/materialize_*/bridge/trust) is reflected
    /// by the next decision and no stale ACL discovery survives.
    fn reindex_with(&mut self, scope: ReindexScope) {
        let old_auth = Arc::clone(&self.auth);
        let new_auth = Arc::new(if self.view_dropped {
            AuthIndex::default()
        } else {
            AuthIndex::from_graph(&self.graph)
        });
        self.auth = Arc::clone(&new_auth);
        self.epoch += 1;
        match scope {
            // D3: the cache is transient; the triples are the storage.
            ReindexScope::Full => self.cache.clear(),
            ReindexScope::Origin => {
                // sq-b7k7u fix: diff-based invalidation.
                // If the matcher maps changed, they are not origin-bucketed → full fallback.
                if !old_auth.matchers_eq(&new_auth) {
                    self.cache.clear();
                } else {
                    // Collect the union of all origins in old + new; invalidate exactly those
                    // whose per-origin buckets (allow/deny/cond) changed.
                    let all_origins: FxHashSet<String> = old_auth
                        .origin_keys()
                        .chain(new_auth.origin_keys())
                        .map(str::to_owned)
                        .collect();
                    let changed: Vec<String> = all_origins
                        .into_iter()
                        .filter(|o| !old_auth.bucket_eq(&new_auth, o))
                        .collect();
                    for origin in changed {
                        // sq-cnuqd: `&self`-callable now (interior mutability), but
                        // `reindex_with` holds `&mut self` so this is uncontended.
                        self.cache.invalidate_origin(&origin);
                    }
                }
            }
        }
        // Install structural discovery with the view and its current name budget,
        // before any point decision can reuse the generation.
        self.acl_index.take();
        let _ = self.acl_index();
        // issue #55: same lock-step for the referenced-group-document set — an
        // `.acl` write that starts (or stops) referencing a group document is reflected on
        // the next update's re-materialization decision.
        self.group_docs.take();
        self.input_group_docs.take();
    }

    /// Group documents read by the installed WAC model, from accepted controls only.
    /// ACP and stores without an installed WAC view return an empty set.
    pub fn input_group_docs(&self) -> &FxHashSet<String> {
        self.input_group_docs.get_or_init(|| {
            if self.installed_acp == Some(false) {
                loader::accepted_group_docs(&self.graph)
            } else {
                FxHashSet::default()
            }
        })
    }

    /// The graphs the current access-control documents reference via `acl:agentGroup`,
    /// built lazily on the first update of a generation and reused across it
    /// (issue #55). `reindex` empties the cell, so this can never outlive an
    /// ACL change. The set includes references from incomplete grants too, so a
    /// document can be included even when that reference contributes no grant.
    pub fn group_docs(&self) -> &FxHashSet<String> {
        self.group_docs.get_or_init(|| match &self.scoped {
            Some(retained) => retained.group_docs(),
            None => loader::referenced_group_docs(&self.graph),
        })
    }

    /// The persistent structural ACL index for the current generation, prepared during
    /// (re-)materialization and reused across the generation. An unmaterialized store
    /// builds it lazily. Shared by [`PodStore::decide`] / `decide_batch` /
    /// [`PodStore::resolve_acl`] so a decision is a point lookup, not a per-call whole-store
    /// scan. `reindex` replaces the index, so this can never outlive an ACL change.
    fn acl_index(&self) -> &decide::AclIndex {
        self.acl_index.get_or_init(|| {
            let mut index = decide::AclIndex::build(&self.graph, self.auth_budget);
            if self.view_dropped {
                index.mark_unmaterialized();
            }
            index
        })
    }

    /// The sorted named-graph set this session may access in `mode`
    /// (`∪ allow(principals) ∖ ∪ deny(principals)`, conditional grants applied) —
    /// cached per (agent, client, mode) until the next re-materialization.
    ///
    /// Fail-closed: empty before the first `materialize_*` call, empty for sessions
    /// with no matching grants, and empty for session values inside the reserved
    /// `urn:sparq:` encoding (see [`AuthIndex::accessible`]).
    ///
    /// Measured: ~0.3 ms cold, ~0.6 µs cached on the ~1.1k-graph fixture. The same
    /// cache entry also holds this set in the hash-set shape the engine dataset view
    /// takes — [`PodStore::accessible_set`].
    pub fn accessible(&self, s: &Session, mode: Mode) -> Arc<Vec<NamedNode>> {
        self.session_sets(s, mode).sorted
    }

    /// [`PodStore::accessible`] as the hash-set shape the engine [`DatasetView`]
    /// takes (`Arc<FxHashSet<Term>>`, shared per call — design doc §5.3: the engine
    /// holds no session state, visibility is one O(1) hash lookup per graph name).
    ///
    /// Same cache, same fail-closed semantics. Use it with
    /// [`sparq_engine::with_view`] when an entry point [`PodStore::query_as`] /
    /// [`PodStore::query_json_as`] / [`PodStore::ask_as`] doesn't cover (e.g.
    /// `construct`) needs to run under the session's view — or just take
    /// [`PodStore::view_for`].
    pub fn accessible_set(&self, s: &Session, mode: Mode) -> Arc<FxHashSet<Term>> {
        self.session_sets(s, mode).set
    }

    /// Build the value of a [`WAC-Allow`](https://solidproject.org/TR/wac#wac-allow)
    /// response header for `resource` as seen by `session` — the RFC-style
    /// `user="…",public="…"` permission advertisement a Solid server returns on a
    /// `GET`/`HEAD`. sq-i7k08.
    ///
    /// **API tier-1 (proposed-stable)** — see [`PodStore::decide`].
    ///
    /// `user` lists the modes the **authenticated** agent (`session`) holds on the
    /// named graph backing `resource`; `public` lists the modes an **anonymous**
    /// caller ([`Session::default`]) holds — so an unauthenticated request still learns
    /// what the public can do. Each list is the space-separated lower-case mode names
    /// (`read write append control`, in that fixed order), containing **only** the modes
    /// actually granted, and empty (`user=""`) when none are. The four
    /// [`PodStore::accessible`] sweeps share the per-session cache, so this is an O(1)
    /// hash check per mode over the materialized index.
    ///
    /// **Fail-closed**, exactly like [`PodStore::accessible`]: before the first
    /// `materialize_*` call, for a grant-less session, or for a `resource` outside the
    /// session's accessible set, the corresponding list is empty — never a wider one.
    ///
    /// **Scope (honest):** `sparq-solid` is a *library-level* authoriser with **no HTTP
    /// surface** — mapping a request **path to its named graph** (`resource`) and
    /// authenticating the WebID into a `Session` are the **server's** job (see
    /// `research/sparq-solid-scope.md` §4). This builds the header *value* from the
    /// authorization verdict; it does not parse requests, discover ACLs, or set headers.
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{Mode, PodStore, Session};
    /// use oxrdf::NamedNode;
    ///
    /// let nquads = r#"
    /// <https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello" <https://pod.ex/notes/n1> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#pub> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#pub> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#pub> <http://www.w3.org/ns/auth/acl#agentClass> <http://xmlns.com/foaf/0.1/Agent> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#pub> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
    /// "#;
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
    /// store.materialize_wac()?;
    ///
    /// let resource = NamedNode::new("https://pod.ex/notes/n1").map_err(|e| e.to_string())?;
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// // alice holds read+write; everyone (public) holds read.
    /// assert_eq!(store.wac_allow(&alice, &resource), r#"user="read write",public="read""#);
    /// // an anonymous request still learns the public modes (user == public here).
    /// assert_eq!(store.wac_allow(&Session::default(), &resource), r#"user="read",public="read""#);
    /// # Ok::<(), String>(())
    /// ```
    /// Names outside the installed view's resource caps advertise empty modes.
    pub fn wac_allow(&self, session: &Session, resource: &NamedNode) -> String {
        if self.acl_index().validate_resource_iri(resource.as_str()).is_err() {
            return r#"user="",public="""#.to_owned();
        }
        let user = self.modes_held(session, resource);
        // The `public` field is what an anonymous caller (no WebID) holds — `acl:Read`
        // granted to `foaf:Agent` etc. — independent of the authenticated session.
        // It keeps the request clock, so a time-bound rule reads the same for both fields.
        let anon = Session {
            now: session.now,
            ..Session::default()
        };
        let public = self.modes_held(&anon, resource);
        format!(r#"user="{}",public="{}""#, user, public)
    }

    /// The space-separated WAC mode names `session` holds on `resource`'s graph, in the
    /// fixed `read write append control` order — the per-field body of [`Self::wac_allow`].
    /// Empty string when no mode is held (fail-closed). sq-i7k08.
    fn modes_held(&self, session: &Session, resource: &NamedNode) -> String {
        const MODES: [(Mode, &str); 4] = [
            (Mode::Read, "read"),
            (Mode::Write, "write"),
            (Mode::Append, "append"),
            (Mode::Control, "control"),
        ];
        let mut held = Vec::with_capacity(MODES.len());
        for (mode, name) in MODES {
            if self.accessible(session, mode).iter().any(|g| g == resource) {
                held.push(name);
            }
        }
        held.join(" ")
    }

    /// issue #992 FR-1 (sq-snopa.1) — the per-REQUEST access-control decision:
    /// **may `principal` do `mode` on `resource`?** Returns a typed [`WacDecision`]
    /// (`allow`, `granted_modes`, `governing_acl`, `scope`, fail-closed `status`).
    ///
    /// **API tier-1 (proposed-stable).** Part of the proposed semver-stable per-resource
    /// decision surface (with `decide_batch` / [`PodStore::resolve_acl`] /
    /// [`PodStore::wac_allow`]); the freeze is pending maintainer ratification — see the
    /// [API stability policy](https://github.com/sparq-org/sparq/blob/main/docs/api-stability.md).
    ///
    /// This is the point-query an LDP resource server asks per request, NOT graph
    /// filtering. Where [`PodStore::query_as`] / [`PodStore::accessible`] return the *set*
    /// of authorized graphs, `decide` answers the single `(principal, resource, mode)`
    /// question and pairs the verdict with the governing-ACL provenance the server needs
    /// for its `Link: rel="acl"` / `WAC-Allow` surfaces.
    ///
    /// It reuses the SAME machinery — the verdict is the fail-closed
    /// [`AuthIndex::accessible`] oracle (the `∪ allow ∖ ∪ deny` per-mode set), the ACL
    /// discovery is the loader's container-chain walk ([`PodStore::resolve_acl`]) — so a
    /// `decide` allow can never be wider than `query_as` would grant.
    ///
    /// # Fail-closed (FR-6, sq-snopa.2 — never fail OPEN)
    ///
    /// Every uncertainty path denies. The typed [`WacDecision::status`] lets a server map
    /// the deny to the right HTTP code — **403** for a definitive deny
    /// ([`AclStatus::Resolved`] without the mode, or [`AclStatus::NoAcl`]), except that an
    /// LDP resource server owes an *anonymous* requester the Solid-required **401**
    /// challenge and must add that lane from its own authentication state, which this crate
    /// does not carry (a known limitation — see [`AclStatus`]); a **retryable
    /// 503** for an operational one ([`AclStatus::Unloaded`] — the view was never
    /// materialized; [`AclStatus::Transient`] — e.g. a malformed resource IRI) — but the
    /// `allow == false` is already correct regardless of the status. See [`AclStatus`].
    ///
    /// `resource` is the named-graph IRI backing the LDP resource (mapping the request
    /// PATH to it is the server's job — `sparq-solid` is a library-level authoriser with
    /// no HTTP surface; see `research/sparq-solid-scope.md` §4).
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{AclScope, AclStatus, Mode, PodStore, Session};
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
    ///
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// let d = store.decide(&alice, "https://pod.ex/notes/n1", Mode::Read);
    /// assert!(d.allow && d.status == AclStatus::Resolved);
    /// assert_eq!(d.scope, Some(AclScope::Default)); // inherited from the root .acl
    /// // anonymous has no grant → an authoritative deny (403), not a transient one.
    /// let anon = store.decide(&Session::default(), "https://pod.ex/notes/n1", Mode::Read);
    /// assert!(!anon.allow && anon.status == AclStatus::Resolved);
    /// # Ok::<(), String>(())
    /// ```
    /// Names outside the installed view's resource caps return a definitive
    /// [`AclStatus::NoAcl`] deny before discovery, without a governing ACL.
    pub fn decide(&self, session: &Session, resource: &str, mode: Mode) -> WacDecision {
        // sq-j8qtt: reuse the persistent per-generation index (built once,
        // dropped on `reindex`) instead of rebuilding it on every call.
        let d = decide::decide_one(self.acl_index(), &self.auth, session, resource, mode);
        self.apply_odrl(d, session, resource, mode)
    }

    /// Whether `session` may remove `resource` as a whole (an LDP `DELETE`): `Write` from
    /// the static view, narrowed by the attached prohibitions. Attached permissions grant
    /// data changes, not graph management, so unlike [`PodStore::decide`] no attached grant
    /// counts here, as in a SPARQL update that drops a graph.
    pub fn decide_removal(&self, session: &Session, resource: &str) -> WacDecision {
        let d = decide::decide_one(self.acl_index(), &self.auth, session, resource, Mode::Write);
        self.apply_odrl_with(d, session, resource, Mode::Write, false)
    }

    /// Apply the attached ODRL policies (issue #6743) to a point decision: add the modes
    /// an attached permission grants ([`PodStore::odrl_grants`]), then remove the modes
    /// an attached prohibition denies. Grants apply only to an authoritative (`Resolved`)
    /// decision and leave the status and governing-ACL provenance unchanged. The
    /// identity when no policy is attached.
    fn apply_odrl(&self, d: WacDecision, session: &Session, resource: &str, mode: Mode) -> WacDecision {
        self.apply_odrl_with(d, session, resource, mode, true)
    }

    /// [`PodStore::apply_odrl`], with grants applied only when `grant` holds.
    fn apply_odrl_with(
        &self,
        mut d: WacDecision,
        session: &Session,
        resource: &str,
        mode: Mode,
        grant: bool,
    ) -> WacDecision {
        if !self.odrl_attached() {
            return d;
        }
        if grant && d.status == AclStatus::Resolved {
            let held = std::mem::take(&mut d.granted_modes);
            d.granted_modes = [Mode::Read, Mode::Write, Mode::Append, Mode::Control]
                .into_iter()
                .filter(|m| held.contains(m) || self.odrl_grants(session, *m, resource))
                .collect();
            d.allow = d.allow || self.odrl_grants(session, mode, resource);
        }
        d.granted_modes.retain(|m| !self.odrl_denies(session, *m, resource));
        d.allow = d.allow && !self.odrl_denies(session, mode, resource);
        d
    }

    /// The effective verdict for `mode` on `target`, given the static view's `granted`:
    /// an attached permission can add the mode, an attached prohibition removes it.
    fn odrl_gate(&self, session: &Session, mode: Mode, target: &str, granted: bool) -> bool {
        let granted = granted
            || (self.odrl_grants(session, mode, target) && self.resolved(session, mode, target));
        granted && !self.odrl_denies(session, mode, target)
    }

    /// Whether the static decision for `target` is authoritative.
    fn resolved(&self, session: &Session, mode: Mode, target: &str) -> bool {
        decide::decide_one(self.acl_index(), &self.auth, session, target, mode).status
            == AclStatus::Resolved
    }

    /// Whether an attached ODRL permission grants `mode` on `target` for `session`: the
    /// one grant-eligibility predicate every path uses. A grant applies only on a graph
    /// that exists now and that the last static WAC/ACP materialization covered (so every
    /// deny that applies to it is in the view), when the auth view does not explicitly
    /// deny it. `Append` is also granted wherever `Write` is. `Write` and `Append` are never
    /// granted on a referenced group document, whose members hold static grants. The
    /// caller checks that the target's decision is authoritative.
    #[cfg(feature = "odrl-bridge")]
    fn odrl_grants(&self, session: &Session, mode: Mode, target: &str) -> bool {
        self.odrl_grants_present(session, mode, target)
            && self.graph.named_graph(&Term::NamedNode(NamedNode::new_unchecked(target))).is_some()
    }

    /// [`PodStore::odrl_grants`] for a `target` the caller knows exists now.
    #[cfg(feature = "odrl-bridge")]
    fn odrl_grants_present(&self, session: &Session, mode: Mode, target: &str) -> bool {
        let grants = |m: Mode| {
            self.odrl.grants(session, m, target) && !self.auth.denies(session, m, target)
        };
        self.odrl_eligible(mode, target)
            && match mode {
                // `Append` through a `Write` grant needs that grant to stand, an explicit deny
                // of `Write` included, as well as no deny of `Append` itself.
                Mode::Append => {
                    !self.auth.denies(session, Mode::Append, target)
                        && (grants(Mode::Append) || grants(Mode::Write))
                }
                _ => grants(mode),
            }
    }

    /// Whether an attached permission may grant `mode` on `target`, whoever asks.
    #[cfg(feature = "odrl-bridge")]
    fn odrl_eligible(&self, mode: Mode, target: &str) -> bool {
        self.statically_covered.contains(target)
            && !self.auth.is_withheld(target)
            && (mode == Mode::Read || !self.group_docs().contains(target))
    }

    /// The provenance an update with `effects` stages (see [`lifecycle`]): the creator and
    /// owner of every resource it ends are forgotten, and it records no creator. Installed
    /// with the update when it commits; `None` when it ends no resource (most updates).
    fn staged_provenance(
        &self,
        effects: &[sparq_engine::UpdateEffect],
    ) -> Result<Option<AccessProvenance>, String> {
        let events = lifecycle::update_events(&self.graph, effects);
        // An update that only creates graphs changes nothing when nothing is known of any
        // resource (it records no creator); otherwise it may bring one with known facts back.
        if self.acp_context.0.is_empty()
            && !events
                .iter()
                .any(|e| !matches!(e, lifecycle::GraphEvent::Added(_)))
        {
            return Ok(None);
        }
        // Added names face the per-name caps before commit. Removals borrow their
        // chains without refusing, even if the budget has since been lowered.
        lifecycle::provenance_after(
            &self.graph,
            &events,
            &self.acp_context.0,
            None,
            &self.acr_controlled,
            self.auth_budget,
        )
    }

    /// Whether installing `staged` changes what the ACP view IN FORCE decides, so the view
    /// must be rebuilt with it. Read from the installed view, never from the model the entry
    /// point names: the facts are installed over whatever view is in force, so an update named
    /// for the other model changes what that view decides just the same.
    fn provenance_rebuilds(&self, staged: &Option<AccessProvenance>) -> bool {
        self.installed_acp == Some(true) && self.acp_uses_provenance && staged.is_some()
    }

    /// Commit an authorized update: its effects to the store, then (only once they are
    /// committed) the provenance it stages and, when `rebuild`, the view rebuilt from both
    /// under the model `acp` names. Every update passes through here, and `acp` is checked
    /// against the view in force first, whether this update rebuilds it or not. A graph the
    /// update removes, at any point in it, leaves the static
    /// coverage first: a graph of that name created again (in this update or a later one) is
    /// covered only once a static materialization runs again.
    fn commit_update(
        &mut self,
        effects: &[sparq_engine::UpdateEffect],
        staged: Option<AccessProvenance>,
        acp: bool,
        rebuild: bool,
    ) -> Result<(), String> {
        // Before any effect is applied, and whether this update rebuilds the view or not: the
        // facts and the effects are installed over the view in force, so an update named for
        // the other model is refused here, leaving the dataset, the stored provenance and the
        // view exactly as they were.
        let checked = self.matching_model(acp)?;
        if rebuild && acp {
            self.usable_acp_context()
                .map_err(|e| format!("update denied: {e}; nothing was changed"))?;
        }
        // The stored facts a commit that fails past its commit point is to judge, and which of
        // their resources exist before it.
        let touched = self.touched_with_facts(effects);
        let named = self
            .scoped
            .as_ref()
            .and_then(|_| scoped::named_by(effects, &self.graph));
        let graph = self.graph_for_commit(effects);
        #[cfg(test)]
        let committed = update_path_tests::injected_failure_before_commit()
            .map_err(|e| sparq_engine::ApplyError {
                applied: false,
                message: e,
            })
            .and_then(|()| sparq_engine::apply_effects_checked(graph, effects));
        #[cfg(not(test))]
        let committed = sparq_engine::apply_effects_checked(graph, effects);
        // A commit that applied everything in memory and still failed: the worst case.
        #[cfg(test)]
        let committed = committed.and_then(|()| {
            update_path_tests::injected_commit_failure().map_err(|e| sparq_engine::ApplyError {
                applied: true,
                message: e,
            })
        });
        if let Err(sparq_engine::ApplyError {
            applied: false,
            message,
        }) = &committed
        {
            // Refused at the commit point: the store, and so the view and the provenance that
            // describe it, are as they were.
            return Err(format!("the update could not be committed: {message}"));
        }
        self.forget_removed_coverage(effects);
        if let Err(sparq_engine::ApplyError { message: e, .. }) = committed {
            // Part of it may be applied in memory, intermediate steps included: neither the
            // view nor the stored provenance is known to describe the store any more, whatever
            // the update's net effect would have been.
            self.acp_context_stale = true;
            // Nor is any `.acr` known to have been stored throughout: provenance passed back
            // keeps the facts of a resource the update touched only if it exists both before
            // the update and now.
            self.acr_controlled.clear();
            self.forget_touched(touched);
            self.drop_auth_view();
            return Err(format!("the update could not be committed: {e}"));
        }
        self.scoped = self.scoped.take().zip(named).map(|(mut retained, named)| {
            retained.touched = self.touched_by(&retained, &named, &self.graph, staged.as_ref());
            retained
        });
        if let Some(staged) = staged {
            self.acp_context.0 = staged;
        }
        if rebuild {
            let rebuilt = budget::untimed_rebuild(self, |store| {
                store.rebuild_checked(acp, ReindexScope::Full, checked)
            });
            // Rules it changed materialized on the fork first, and a provenance change alone
            // names only validated principals; should this rebuild fail anyway, the view no
            // longer describes the store, and it goes.
            if let Err(e) = rebuilt {
                self.drop_auth_view();
                return Err(format!(
                    "the update was applied but the authorization view could not be rebuilt \
                     ({e}); every request is denied until it is re-materialized"
                ));
            }
        }
        Ok(())
    }

    /// The dataset, borrowed to apply `effects`: only the graphs they name lose their masked
    /// replicas.
    #[cfg(feature = "pattern-scope")]
    fn graph_for_commit(&mut self, effects: &[sparq_engine::UpdateEffect]) -> &mut Graph {
        use sparq_engine::UpdateEffect;
        use spargebra::algebra::GraphTarget;
        let named: Option<Vec<Term>> = effects
            .iter()
            .map(|effect| match effect {
                UpdateEffect::Delta { slot, .. } => slot.clone(),
                UpdateEffect::Create(name) => Some(name.clone()),
                UpdateEffect::Clear(GraphTarget::NamedNode(n))
                | UpdateEffect::Drop(GraphTarget::NamedNode(n)) => Some(Term::NamedNode(n.clone())),
                UpdateEffect::Clear(_) | UpdateEffect::Drop(_) => None,
            })
            .collect();
        match named {
            Some(named) => self.graph.write_only(named),
            None => &mut self.graph,
        }
    }

    #[cfg(not(feature = "pattern-scope"))]
    fn graph_for_commit(&mut self, _: &[sparq_engine::UpdateEffect]) -> &mut Graph {
        &mut self.graph
    }

    /// What `retained` records as touched once an update changed the graphs `named` lists (with
    /// whether each was stored before it) to what `after` holds and staged `staged`.
    fn touched_by(
        &self,
        retained: &scoped::Retained,
        named: &[(Term, bool)],
        after: &Graph,
        staged: Option<&AccessProvenance>,
    ) -> scoped::Touched {
        let mut touched = retained.touched.clone();
        retained.touch(&mut touched, named, after);
        if let Some(staged) = staged {
            touched.provenance(&self.acp_context.0, staged);
        }
        touched
    }

    /// Whether the view `candidate`, a fork of the store that `effects` changed, leaves can be
    /// materialized with the provenance `staged`: the origins the effects change when
    /// [`scoped`] can show they are all, else the whole view, on the fork.
    fn try_rules(
        &self,
        candidate: &mut Graph,
        effects: &[sparq_engine::UpdateEffect],
        staged: Option<&AccessProvenance>,
        acp: bool,
    ) -> Result<(), String> {
        let deadline = budget::MaterializeDeadline::new(self.auth_budget);
        if acp {
            self.usable_acp_context()?;
        }
        let provenance = staged.unwrap_or(&self.acp_context.0);
        let credentials = &self.acp_context.1;
        let (limits, budget) = (self.auth_limits, self.auth_budget);
        if let Some(retained) = self.scoped.as_ref().filter(|r| r.is_acp() == acp) {
            if let Some(named) = scoped::named_by(effects, &self.graph) {
                let touched = self.touched_by(retained, &named, candidate, staged);
                let context = (provenance, credentials);
                let plan = retained.derive(candidate, &touched, context, limits, budget, deadline);
                if plan.is_ok() {
                    return Ok(());
                }
            }
        }
        let work = &mut AuthLedger::with_deadline(budget, deadline);
        if acp {
            materialize::materialize_acp_in(candidate, provenance, credentials, limits, work, None)
        } else {
            materialize::materialize_wac_in(candidate, limits, work, None)
        }
        .map(drop)
    }

    /// Drop from the static coverage every graph `effects` removes.
    #[cfg(feature = "odrl-bridge")]
    fn forget_removed_coverage(&mut self, effects: &[sparq_engine::UpdateEffect]) {
        use spargebra::algebra::GraphTarget;
        let mut covered: Option<FxHashSet<String>> = None;
        for effect in effects {
            let sparq_engine::UpdateEffect::Drop(target) = effect else { continue };
            let set = covered.get_or_insert_with(|| (*self.statically_covered).clone());
            match target {
                GraphTarget::NamedNode(n) => {
                    set.remove(n.as_str());
                }
                GraphTarget::NamedGraphs | GraphTarget::AllGraphs => set.clear(),
                GraphTarget::DefaultGraph => {}
            }
        }
        if let Some(set) = covered {
            self.statically_covered = Arc::new(set);
        }
    }

    /// Feature-off twin: nothing is ever covered.
    #[cfg(not(feature = "odrl-bridge"))]
    fn forget_removed_coverage(&mut self, _effects: &[sparq_engine::UpdateEffect]) {}

    /// Record the graphs a static WAC/ACP materialization just covered: every named graph
    /// outside the reserved space, each of which the loader seeded as a resource.
    #[cfg(feature = "odrl-bridge")]
    fn record_static_coverage(&mut self) {
        let covered = self
            .graph
            .named()
            .iter()
            .filter_map(|(n, _)| match n {
                Term::NamedNode(g) if !g.as_str().starts_with(loader::RESERVED_PREFIX) => {
                    Some(g.as_str().to_owned())
                }
                _ => None,
            })
            .collect();
        self.statically_covered = Arc::new(covered);
    }

    /// Feature-off twin: nothing is ever granted, so nothing is recorded.
    #[cfg(not(feature = "odrl-bridge"))]
    fn record_static_coverage(&mut self) {}

    /// Whether any ODRL policy is attached.
    #[cfg(feature = "odrl-bridge")]
    fn odrl_attached(&self) -> bool {
        !self.odrl.is_empty()
    }

    /// Feature-off twin: nothing can be attached.
    #[cfg(not(feature = "odrl-bridge"))]
    fn odrl_attached(&self) -> bool {
        false
    }

    /// Feature-off twin of the grant gate: nothing is attached, nothing is granted.
    #[cfg(not(feature = "odrl-bridge"))]
    fn odrl_grants(&self, _: &Session, _: Mode, _: &str) -> bool {
        false
    }

    /// Whether an attached ODRL prohibition removes `mode` on `target` for `session`:
    /// the one request-time gate every authorizing entry point goes through.
    #[cfg(feature = "odrl-bridge")]
    fn odrl_denies(&self, session: &Session, mode: Mode, target: &str) -> bool {
        self.odrl.denies(session, mode, target)
    }

    /// Feature-off twin of the gate above: nothing is attached, nothing is denied.
    #[cfg(not(feature = "odrl-bridge"))]
    fn odrl_denies(&self, _: &Session, _: Mode, _: &str) -> bool {
        false
    }

    /// issue #992 FR-1 (sq-snopa.1) — [`PodStore::decide`] for a BATCH of
    /// `(resource, mode)` requests as one `principal`, building the structural ACL index
    /// ONCE and reusing it for every request (the LDP server's "decide a page of
    /// resources" call). Each element's [`WacDecision`] is independent and fail-closed
    /// exactly as [`PodStore::decide`]; the result vector is parallel to the input.
    ///
    /// **API tier-1 (proposed-stable)** — see [`PodStore::decide`].
    pub fn decide_batch(&self, session: &Session, requests: &[(&str, Mode)]) -> Vec<WacDecision> {
        // sq-j8qtt: the index now persists ACROSS calls too, not just within one
        // batch — a batch and a stream of single `decide`s share the one per-generation build.
        let index = self.acl_index();
        requests
            .iter()
            .map(|(resource, mode)| {
                let d = decide::decide_one(index, &self.auth, session, resource, *mode);
                self.apply_odrl(d, session, resource, *mode)
            })
            .collect()
    }

    /// The CREATE decision: **may `session` mint a child named `child_name`
    /// inside `container`?** — [`PodStore::decide`] for the one request shape whose
    /// authorization is not a function of the mode alone.
    ///
    /// # Why this is not just `decide(container, Append)`
    ///
    /// Adding a member to a container requires only `acl:Append`, but an access-control
    /// document is governed by `acl:Control`. An Append-only principal who POSTs
    /// `Slug: secret.acl` therefore passes the container's mode check and still walks away
    /// having authored `<container>/secret.acl` — the document the ACL resolver will
    /// afterwards consult as `<container>/secret`'s own governing ACL. The escalation is
    /// carried by the NAME, so a mode-only decision cannot see it.
    ///
    /// `decide_create` closes that: the child name goes through
    /// [`is_control_document_name`] BEFORE the mode question is asked, and a control-
    /// document name is refused for **every** principal — holders of `acl:Control`
    /// included. Refusing a controller too is deliberate: the legitimate way to author an
    /// access-control document is a `Control`-gated write of the governed resource's own
    /// ACL (`decide(session, "<R>.acl", Mode::Write)`, which WAC grants from `Control` on
    /// `<R>`), never a child mint. Keeping the create path uniformly closed means the
    /// guard has no exception for an attacker to aim at.
    ///
    /// `mode` is the mode the create verb requires on the CONTAINER — `Mode::Append` for
    /// `POST` to a container, `Mode::Write` for a `PUT`-create. This crate's rules do not
    /// materialize WAC's `Write` ⇒ `Append` subsumption, so a caller that treats a writer
    /// as an appender must ask for the mode it means (or consult
    /// [`WacDecision::granted_modes`], which carries the container's full set).
    ///
    /// # Fail-closed
    ///
    /// The name refusal is **definitive** ([`AclStatus::Resolved`], map to **403**), never
    /// retryable — it does not depend on the ACL state, so a transient ACL condition can
    /// never downgrade it to "try again". A structurally unusable `container` (not
    /// slash-terminated) or `child_name` (empty, a `.`/`..` dot segment, or carrying a
    /// path separator in any decoded spelling) is refused the same way. When the name is
    /// benign the decision is exactly [`PodStore::decide`] on the container, with its
    /// `NoAcl` / `Unloaded` / `Transient` contract unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{AclStatus, Mode, PodStore, Session};
    ///
    /// let nquads = r#"
    /// <https://pod.ex/notes/n1#it> <https://ex.dev/ns#k> "v" <https://pod.ex/notes/n1> .
    /// <https://pod.ex/.acl#pub> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#pub> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#pub> <http://www.w3.org/ns/auth/acl#agent> <https://bob.ex/card#me> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#pub> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Append> <https://pod.ex/.acl> .
    /// "#;
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
    /// store.materialize_wac()?;
    /// let bob = Session { agent: Some("https://bob.ex/card#me"), client: None, issuer: None, now: None };
    ///
    /// // Bob holds Append on the container, so a benign child name is allowed.
    /// let ok = store.decide_create(&bob, "https://pod.ex/notes/", "note1", Mode::Append);
    /// assert!(ok.allow);
    ///
    /// // The SAME Append grant does NOT let him mint an access-control document.
    /// let bad = store.decide_create(&bob, "https://pod.ex/notes/", "secret.acl", Mode::Append);
    /// assert!(!bad.allow);
    /// assert_eq!(bad.status, AclStatus::Resolved);   // definitive 403, not a retry
    /// assert!(!bad.status.is_retryable());
    /// # Ok::<(), String>(())
    /// ```
    pub fn decide_create(
        &self,
        session: &Session,
        container: &str,
        child_name: &str,
        mode: Mode,
    ) -> WacDecision {
        let d = decide::decide_create_one(
            self.acl_index(),
            &self.auth,
            session,
            container,
            child_name,
            mode,
        );
        // The child-name refusal above stays first. A permission never grants a create (no
        // grant is applied here, and none covers a container); a prohibition on the
        // container or on the child it would mint can only narrow what is left.
        let d = self.apply_odrl_with(d, session, container, mode, false);
        self.apply_odrl_with(d, session, &format!("{container}{child_name}"), mode, false)
    }

    /// issue #992 FR-7 (sq-snopa.3) — resolve the EFFECTIVE governing ACL for a
    /// resource in ONE indexed call: the up-the-container-chain `.acl`/`.acr` discovery +
    /// `acl:default` inheritance, returning the governing ACL IRI + `accessTo`-vs-`default`
    /// scope ([`EffectiveAcl`]) — instead of N HTTP round-trips up the chain.
    ///
    /// The resource's OWN ACL (`<resource>.acl`/`.acr`) wins with [`AclScope::AccessTo`];
    /// otherwise the NEAREST ancestor container that has an ACL governs by
    /// [`AclScope::Default`] (Solid container-`default` inheritance). `None` when no ACL
    /// exists anywhere up to the pod root (an un-protected resource — the caller should
    /// fail closed). The walk is exactly the loader's slash-semantics `parent_iri` chain,
    /// so this per-resource discovery and the materialize-time inheritance can never
    /// disagree. Feeds [`PodStore::decide`]'s `governing_acl`/`scope`, which
    /// [`WacDecision::acl_link_header`] turns into the FR-5 `Link: rel="acl"` surface.
    ///
    /// **API tier-1 (proposed-stable)** — see [`PodStore::decide`].
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{AclScope, PodStore};
    ///
    /// let nquads = r#"
    /// <https://pod.ex/notes/n1#it> <https://ex.dev/ns#k> "v" <https://pod.ex/notes/n1> .
    /// <https://pod.ex/.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
    /// "#;
    /// let store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
    /// let eff = store.resolve_acl("https://pod.ex/notes/n1").expect("inherited acl");
    /// assert_eq!(eff.acl.as_str(), "https://pod.ex/.acl");
    /// assert_eq!(eff.scope, AclScope::Default);
    /// assert!(store.resolve_acl("https://other.ex/x").is_none()); // no ACL anywhere
    /// # Ok::<(), String>(())
    /// ```
    /// Names outside the installed view's resource caps return `None` before discovery.
    pub fn resolve_acl(&self, resource: &str) -> Option<EffectiveAcl> {
        // sq-j8qtt: reuse the persistent per-generation index.
        let index = self.acl_index();
        index.validate_resource_iri(resource).ok()?;
        index.resolve_acl(resource)
    }

    /// The memoized [`SessionSets`] for this session+mode, re-derived at most the
    /// diff-invalidated origins since the last read (sq-b7k7u, issue #1571;
    /// sq-b7k7u fix).
    ///
    /// A warm entry (`memo` present) is an `Arc`-clone-cheap hit; otherwise the full set is
    /// re-assembled from `per_origin` — a cold entry does ONE whole-store
    /// [`AuthIndex::accessible`] to seed all buckets, while a diff-invalidated entry
    /// re-derives ONLY its `dirty` origins via [`AuthIndex::accessible_in_origin`] and reuses
    /// every untouched origin's slice. The assembled set is byte-for-byte
    /// `AuthIndex::accessible(s, mode)` for the current auth view — sound by construction
    /// because `reindex_with` marks dirty exactly the origins whose index buckets changed.
    ///
    /// sq-cnuqd (issue #1569): `&self`, not `&mut self` — the cache is now behind
    /// the bounded, sharded interior-mutable `session_cache::SessionCache`, so N concurrent
    /// `&PodStore` readers share this path without an exclusive borrow. A warm hit takes only
    /// a shard READ lock (+ two `Arc` clones); only a miss/re-derive takes that one shard's
    /// write lock. The returned [`SessionSets`] is OWNED (two `Arc` bumps) — nothing borrows
    /// the shard past the call, so the (potentially long) query runs with the lock released.
    /// Generation pinning (#1584): the `auth` snapshot is pinned ONCE per call, so a racing
    /// re-materialization never yields a half-old/half-new set.
    fn static_sets(&self, s: &Session, mode: Mode) -> SessionSets {
        let key = (
            s.agent.map(str::to_owned),
            s.client.map(str::to_owned),
            s.issuer.map(str::to_owned),
            s.now.map(str::to_owned),
            mode,
        );
        let auth = Arc::clone(&self.auth);
        self.cache.get_or_compute(&key, |entry| entry.fill(&auth, s, mode))
    }

    /// [`PodStore::static_sets`] with the attached ODRL policies applied: what `s` may
    /// access as whole graphs.
    fn session_sets(&self, s: &Session, mode: Mode) -> SessionSets {
        let sets = self.static_sets(s, mode);
        // Attached ODRL policies apply on top of the cached static set (issue #6743): a
        // permission adds a stored graph, a prohibition removes one.
        #[cfg(feature = "odrl-bridge")]
        if !self.odrl.is_empty() {
            let mut set = sets.sorted.to_vec();
            if mode != Mode::Control && self.odrl.has_permissions() {
                let have: FxHashSet<&str> = sets.sorted.iter().map(NamedNode::as_str).collect();
                // Each graph here exists, so the existence half of `odrl_grants` holds.
                for (name, _) in self.graph.named().iter() {
                    let Term::NamedNode(g) = name else { continue };
                    let g_str = g.as_str();
                    if !have.contains(g_str)
                        && self.odrl_grants_present(s, mode, g_str)
                        && self.resolved(s, mode, g_str)
                    {
                        set.push(g.clone());
                    }
                }
                set.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
            }
            return SessionEntry::sets_from(self.odrl.filter(s, mode, &set));
        }
        sets
    }

    /// The session's zero-copy [`DatasetView`] over this store (mode-checked graph
    /// set, empty default graph — pod data never lives in the default graph). This
    /// is what [`PodStore::query_as`] evaluates under; take it directly to drive any
    /// other engine entry point through [`sparq_engine::with_view`].
    ///
    /// Fail-closed like [`PodStore::accessible`]: an un-materialized store or a
    /// grant-less session yields a view over the empty graph set, under which every
    /// graph is indistinguishable from absent.
    ///
    /// A graph an attached pattern rule leaves partly visible is not in it, since a view
    /// shows a graph whole or not at all; `scoped_dataset` (feature `pattern-scope`) gives
    /// the dataset that has its visible part.
    pub fn view_for(&self, s: &Session, mode: Mode) -> DatasetView<'_> {
        #[cfg_attr(not(feature = "pattern-scope"), allow(unused_mut))]
        let mut named = self.accessible_set(s, mode);
        // The other modes are already gone from a partly visible graph.
        #[cfg(feature = "pattern-scope")]
        if mode == Mode::Control {
            for (name, _) in self.pattern_scopes(s, mode) {
                Arc::make_mut(&mut named).remove(&name);
            }
        }
        DatasetView { base: &self.graph, named, default: DefaultGraphMode::Empty }
    }

    /// Run `f` under the view a query by `s` in `mode` evaluates in: [`PodStore::view_for`],
    /// or the masked dataset when an attached pattern rule leaves some graph partly visible.
    fn with_query_view<T>(&self, s: &Session, mode: Mode, f: impl FnOnce(&DatasetView) -> T) -> T {
        #[cfg(feature = "pattern-scope")]
        if let Some(masked) = self.pattern_dataset(s, mode) {
            return f(&masked.view());
        }
        f(&self.view_for(s, mode))
    }

    /// Evaluate `sparql` as `session`: apply the spec-conformant read-path rewrite
    /// ([`wrap_for_view_opt_in`]) and run through the engine's **zero-copy dataset
    /// view** ([`sparq_engine::query_view`]) restricted to the session's authorized
    /// graph set. Two sessions running the same query see different results — the
    /// end-to-end contract.
    ///
    /// This is the default (v2) path: graph visibility is one O(1) hash check per
    /// graph name, evaluation runs in place on the existing sub-graphs (zero
    /// decode/rebuild/copy), the view's default graph is empty (pod data never
    /// lives in the default graph), and a non-authorized graph is
    /// *indistinguishable* from an absent one — explicit `GRAPH <g>` patterns and
    /// caller-supplied `FROM (NAMED)` clauses can only restrict the view, never
    /// widen it. The v1 `FROM NAMED`-injection path is kept as
    /// [`PodStore::query_as_rewrite`] (portability: same policy on engines without
    /// a view API), at the measured cost of copying every authorized graph per
    /// query. Measured before/after: see "Measured" in this crate's README.
    ///
    /// **Default-graph semantics (spec-conformant by default).** Per the
    /// *Access-Controlled SPARQL Query over a Solid Pod* Editor's Draft (issue #1546), the
    /// standing default graph is **empty**: a bare default-graph pattern (`{ ?s ?p ?o }`)
    /// matches nothing UNLESS the query opts in per request with
    /// `FROM <http://www.w3.org/ns/solid/sparql#union-default-graph>` (the reserved
    /// [`UNION_DEFAULT_GRAPH_IRI`]), which makes the default graph the RDF merge of the
    /// authorized named graphs FOR THAT REQUEST ONLY. The opt-in **`legacy-union-default-graph`**
    /// feature (OFF by default) uses a union default and leaves the reserved IRI
    /// uninterpreted. With the explicit union opt-in, `FROM NAMED` limits only the
    /// query's `GRAPH` patterns. The reserved IRI in `FROM NAMED` is ignored.
    ///
    /// # Errors
    ///
    /// Returns `Err` if parsing, rewriting (including the [`wrap_for_view_opt_in`]
    /// expansion limit), or evaluation fails. A session without grants gets a
    /// view over the empty graph set.
    ///
    /// # Examples
    ///
    /// ```
    /// # use sparq_solid::{PodStore, Session, Mode};
    /// # let nquads = r#"
    /// # <https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello" <https://pod.ex/notes/n1> .
    /// # <https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
    /// # <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
    /// # <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
    /// # <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
    /// # "#;
    /// # let mut store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
    /// # store.materialize_wac()?;
    /// // An explicit GRAPH pattern ranges over the session's authorized named graphs; a bare
    /// // default-graph pattern would need the union-default opt-in (`FROM <…#union-default-graph>`)
    /// // — see "Default-graph semantics" above.
    /// let q = "SELECT ?title WHERE { GRAPH ?g { ?s <https://ex.dev/ns#title> ?title } }";
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// assert_eq!(store.query_as(&alice, Mode::Read, q)?.rows.len(), 1);
    /// assert_eq!(store.query_as(&Session::default(), Mode::Read, q)?.rows.len(), 0);
    /// # Ok::<(), String>(())
    /// ```
    pub fn query_as(&self, s: &Session, mode: Mode, sparql: &str) -> Result<QueryResult, String> {
        let wrapped = wrap_read(sparql)?;
        self.with_query_view(s, mode, |v| sparq_engine::query_view(v, &wrapped))
    }

    /// [`PodStore::query_as`], returning the SPARQL 1.1 JSON results serialization
    /// (via [`sparq_engine::query_json_view`]) instead of a materialized
    /// [`QueryResult`]. Same view path, same fail-closed semantics (incl. the
    /// `solid-sparql-query` union-default opt-in — see [`PodStore::query_as`]).
    pub fn query_json_as(&self, s: &Session, mode: Mode, sparql: &str) -> Result<String, String> {
        self.query_json_as_with_budget(s, mode, sparql, &sparq_engine::QueryBudget::unlimited())
    }

    /// [`Self::query_json_as`] under a cooperative engine budget. The authorized view
    /// and query rewrite are identical; a budget refusal returns no query results.
    pub fn query_json_as_with_budget(
        &self,
        s: &Session,
        mode: Mode,
        sparql: &str,
        budget: &sparq_engine::QueryBudget,
    ) -> Result<String, String> {
        let wrapped = wrap_read(sparql)?;
        self.with_query_view(s, mode, |v| {
            sparq_engine::query_json_view_with_budget(v, &wrapped, budget)
        })
    }

    /// ASK as `session` through the view path ([`sparq_engine::ask_view`]): `true`
    /// iff the pattern is satisfiable inside the session's authorized graph set.
    /// Fail-closed: a grant-less session always gets `false` (empty view). Honours the
    /// `solid-sparql-query` union-default opt-in like [`PodStore::query_as`].
    pub fn ask_as(&self, s: &Session, mode: Mode, sparql: &str) -> Result<bool, String> {
        let wrapped = wrap_read(sparql)?;
        self.with_query_view(s, mode, |v| sparq_engine::ask_view(v, &wrapped))
    }

    /// [`PodStore::query_as`] over the **v1 rewrite path**: inject a `FROM NAMED`
    /// dataset clause for the authorized graph set ([`rewrite_for`]) and run through
    /// plain [`sparq_engine::query`] — no view API needed.
    ///
    /// Kept for portability (the rewritten query enforces the same policy on any
    /// SPARQL 1.1 engine with standard dataset-clause semantics) and as the
    /// differential oracle for the view path (`tests/e2e.rs` asserts both paths
    /// return byte-identical JSON). The honest cost: the engine's `FROM NAMED`
    /// handling decodes + rebuilds every authorized graph **per query** (measured
    /// 12 ms/query at 3k quads, 59 ms at 46k — linear in authorized data), which is
    /// exactly the copy the default view path deletes.
    ///
    /// One deliberate semantic difference: a caller-supplied `FROM <g>` (default
    /// graph) clause is **dropped** here (pod data never lives in the default
    /// graph), while the view path intersects it with the authorized set like any
    /// other dataset clause. Neither path lets it widen visibility.
    ///
    /// # Errors
    ///
    /// As [`PodStore::query_as`].
    pub fn query_as_rewrite(&self, s: &Session, mode: Mode, sparql: &str) -> Result<QueryResult, String> {
        self.with_query_view(s, mode, |v| {
            let mut allowed: Vec<NamedNode> = v
                .named
                .iter()
                .filter_map(|n| match n {
                    Term::NamedNode(n) => Some(n.clone()),
                    _ => None,
                })
                .collect();
            allowed.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
            sparq_engine::query(v.base, &rewrite_for(sparql, &allowed)?)
        })
    }

    /// Apply a SPARQL Update as `session`, **enforcing write access control** — the
    /// write-path mirror of [`PodStore::query_as`] (design doc §4.4 / §7 item 6).
    /// sq-xor3.
    ///
    /// Every graph the update could mutate is checked against the session's WAC/ACP
    /// **write** permission BEFORE anything is applied: `acl:Write` ([`Mode::Write`])
    /// for a delete/clear, and `acl:Write` OR `acl:Append` ([`Mode::Write`] /
    /// [`Mode::Append`]) for a pure `INSERT`. The permission model is identical to the
    /// read path — the same `∪ allow ∖ ∪ deny` per-mode graph sets from the materialized
    /// auth view. Writing an `.acl`/`.acr` access-control document needs `Write` on that
    /// graph, which the rules grant only to `acl:Control` holders — so Control gates the
    /// rules through exactly the same auth view, with no Solid-specific branch.
    ///
    /// Fail-closed:
    ///
    /// - if any target is not writable, the update is **denied** (`Err`) and the store
    ///   is left untouched (the whole check runs before [`sparq_engine::update_in_place`]);
    /// - writes to the **default graph** are always denied (pod data lives in named
    ///   graphs only);
    /// - a `DELETE`/`INSERT … WHERE` with a `GRAPH ?var` slot is resolved **precisely**
    ///   (sq-biss): the operation's WHERE is evaluated to enumerate the
    ///   concrete graphs `?var` binds to (exactly the set the apply will write), and
    ///   write is required only on those — not on every store graph. Still fail-closed:
    ///   any bound graph the actor cannot write denies the whole update, and a binding
    ///   that cannot be reduced to a writable named graph (a blank-node graph name, a
    ///   `USING`/`WITH`-re-scoped op, or a WHERE the check cannot evaluate) falls back to
    ///   the conservative all-graphs check below;
    /// - a target that spans all named graphs (`CLEAR`/`DROP NAMED`), or a `GRAPH ?var`
    ///   slot that fell back, requires write on **every** graph in the store — sound
    ///   (never permissive), at the cost of denying some updates a per-solution check
    ///   might allow;
    /// - `CLEAR`/`DROP ALL` is refused, because it includes the default graph.
    ///
    /// On a permitted update that touched an `.acl`/`.acr`/group document — a static
    /// control-doc write, a static write to a graph the current access-control documents
    /// reference via `acl:agentGroup` (a **group document**, which has no naming
    /// convention and so is recognized by that reference), any precisely-resolved
    /// variable-graph update, or any graph-wildcard update — the auth view is
    /// **re-materialized** automatically (WAC by default; pass
    /// [`PodStore::update_as_acp`] for ACP pods), so a changed rule takes effect on the
    /// next call.
    ///
    /// # Errors
    ///
    /// `Err` if `sparql` does not parse as a SPARQL Update, if the session lacks write
    /// permission on any target (the deny path), or if the engine fails to apply the
    /// (already-authorized) update.
    ///
    /// # Examples
    ///
    /// ```
    /// use sparq_solid::{PodStore, Session, Mode};
    ///
    /// let nquads = r#"
    /// <https://pod.ex/notes/n1#it> <https://ex.dev/ns#title> "hello" <https://pod.ex/notes/n1> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
    /// <https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> <https://pod.ex/.acl> .
    /// "#;
    /// let mut store = PodStore::new(sparq_core::Graph::load_dataset(nquads, "nquads")?);
    /// store.materialize_wac()?;
    ///
    /// let alice = Session { agent: Some("https://alice.ex/card#me"), client: None, issuer: None, now: None };
    /// let ins = "INSERT DATA { GRAPH <https://pod.ex/notes/n1> { \
    ///     <https://pod.ex/notes/n1#it> <https://ex.dev/ns#tag> \"x\" } }";
    /// // alice has acl:Write on n1 -> permitted
    /// store.update_as(&alice, ins)?;
    /// // anonymous has no write grant -> denied, store untouched
    /// assert!(store.update_as(&Session::default(), ins).is_err());
    /// # Ok::<(), String>(())
    /// ```
    pub fn update_as(&mut self, s: &Session, sparql: &str) -> Result<(), String> {
        self.update_inner(s, sparql, false, &QueryBudget::unlimited())
    }

    /// [`PodStore::update_as`] for **ACP** pods: identical write-access enforcement, but
    /// a permitted control-doc/group write re-materializes the ACP view
    /// ([`PodStore::materialize_acp`]) instead of the WAC one. sq-xor3.
    pub fn update_as_acp(&mut self, s: &Session, sparql: &str) -> Result<(), String> {
        self.update_inner(s, sparql, true, &QueryBudget::unlimited())
    }

    /// [`PodStore::update_as`] under a cooperative [`QueryBudget`] — the write-path twin of
    /// the budgeted read entry points, for a caller that must bound *every* evaluation it
    /// issues (an agent tool surface, an HTTP handler). sq-yhlf0.
    ///
    /// The budget covers the one evaluation an update performs, its
    /// `DELETE`/`INSERT … WHERE` (which also yields the `GRAPH ?var` write targets the
    /// authorization checks); an exhausted budget is an error and nothing is mutated.
    ///
    /// The remaining operations never consult the budget, and — importantly — capping the
    /// accepted update text does **not** bound all of them, because their cost is set by the
    /// operand, not by the request:
    ///
    /// - `INSERT`/`DELETE DATA` carry their triples INLINE, so a request-size cap *does*
    ///   bound them; `CREATE` is a single empty-graph entry.
    /// - `CLEAR`/`DROP` name data that already exists, so a few bytes of text (`CLEAR NAMED`)
    ///   costs whatever the targeted graphs hold. Their bound here is **authorization, not
    ///   size**: `CLEAR`/`DROP NAMED` escalates to the all-graphs wildcard, so it
    ///   proceeds only for a session holding write on every store graph, a targeted
    ///   `CLEAR GRAPH <g>` only for one holding write on `g`, and `ALL` never.
    /// - `LOAD` reads and parses a file whose size is independent of the SPARQL text. It is
    ///   refused outright unless the embedder installs an allowlisted base directory
    ///   ([`sparq_engine::with_load_base`]); leaving it uninstalled — the default — is the
    ///   bound.
    ///
    /// So a caller that needs a hard ceiling on *those* must impose it itself: a request-size
    /// cap for the inline-DATA forms, leaving LOAD disabled (or separately capping the files
    /// it can reach), and for `CLEAR`/`DROP` either a store-size limit of its own or
    /// refusing the operations. Authorization is unchanged — a budget can only turn a
    /// permitted update into an error, never a denied one into a write.
    ///
    /// Failure semantics are otherwise exactly [`PodStore::update_as`]'s, including its
    /// engine-inherited **non-atomicity on error**: a budget that trips part-way through a
    /// multi-operation (`;`-separated) request leaves the earlier operations' prefix
    /// applied. A single operation's WHERE is fully evaluated before any of its delta is
    /// applied, so the common case — one over-budget `DELETE/INSERT … WHERE` — mutates
    /// nothing. A caller needing all-or-nothing request semantics should wrap this in its
    /// own fork/commit, exactly as it must around [`PodStore::update_as`].
    ///
    /// An unlimited budget is byte-for-byte [`PodStore::update_as`].
    ///
    /// # Errors
    ///
    /// [`PodStore::update_as`]'s errors, plus the engine's cooperative-budget abort
    /// (`"query budget exceeded (timeout|max-rows|max-bytes|cancelled)"`) from either
    /// evaluation above.
    pub fn update_as_with_budget(
        &mut self,
        s: &Session,
        sparql: &str,
        budget: &QueryBudget,
    ) -> Result<(), String> {
        self.update_inner(s, sparql, false, budget)
    }

    /// [`PodStore::update_as_with_budget`] for **ACP** pods — the budgeted twin of
    /// [`PodStore::update_as_acp`] (a permitted control-doc/group write re-materializes the
    /// ACP view instead of the WAC one). sq-yhlf0.
    ///
    /// # Errors
    ///
    /// As [`PodStore::update_as_with_budget`].
    pub fn update_as_acp_with_budget(
        &mut self,
        s: &Session,
        sparql: &str,
        budget: &QueryBudget,
    ) -> Result<(), String> {
        self.update_inner(s, sparql, true, budget)
    }

    fn update_inner(
        &mut self,
        s: &Session,
        sparql: &str,
        acp: bool,
        budget: &QueryBudget,
    ) -> Result<(), String> {
        // Every update takes this one path. Authorize against the CURRENT auth view before
        // anything is applied (fail-closed); this static check fails fast.
        let auth = Arc::clone(&self.auth);
        let upd = sparq_engine::parse_update_rec2013(sparql)?;
        #[cfg(all(feature = "pattern-scope", feature = "odrl-bridge"))]
        if self.pattern_update(s, sparql, &upd, acp, budget)? {
            return Ok(());
        }
        // Every pattern the update evaluates runs under the session's read view, the same
        // graph set `view_for` gives a query, so an unreadable graph is never evaluated.
        // Only a `DELETE`/`INSERT … WHERE` evaluates one, so the view is fetched only then.
        let reads = update::evaluates_patterns(&upd).then(|| self.accessible_set(s, Mode::Read));
        if let Some(reads) = &reads {
            #[cfg(feature = "pattern-scope")]
            let partial = !self.pattern_scopes(s, Mode::Read).is_empty();
            #[cfg(not(feature = "pattern-scope"))]
            let partial = false;
            update::scope_reads(&upd, reads, partial)?;
        }
        // Attached policies grant changes to data only: in a request that also manages graphs
        // (`CLEAR`, `DROP`, `CREATE`, `LOAD`, `COPY`, `MOVE`), every write rests on the static
        // view, and a prohibition can still remove it.
        let grants = update::changes_data_only(&upd);
        let odrl = |mode: Mode, g: &str, granted: bool| {
            (grants || granted) && self.odrl_gate(s, mode, g, granted)
        };
        let permit = update::check(&self.graph, &auth, s, &upd, self.group_docs(), &odrl)?;
        // An update made only of INSERT DATA / DELETE DATA has effects its text alone gives,
        // on exactly the graphs the static check just authorized (with the same needs). When it
        // leaves the rules alone there is nothing to try out first: commit it, with no fork.
        if !permit.rematerialize && !permit.var_graphs {
            if let Some(effects) = sparq_engine::data_update_effects(sparql, budget)? {
                debug_assert_eq!(
                    update::check_effects(&self.graph, &auth, s, &effects, self.group_docs(), &odrl),
                    Ok(false),
                    "the static check covers a data-only update's effects"
                );
                let staged = self.staged_provenance(&effects)?;
                let rebuild = self.provenance_rebuilds(&staged);
                return self.commit_update(&effects, staged, acp, rebuild);
            }
        }
        // A single `DELETE`/`INSERT … WHERE` (the LDP PATCH shape) whose static targets leave
        // the rules alone needs no fork either: its effects are computed against the store
        // read-only (one evaluation of the WHERE, under the same read view and budget),
        // authorized, and only then committed. A refusal or an error before the commit leaves
        // the store untouched, as on the fork. Should the effects reach the rules after all,
        // the fork below takes over, so rules are never committed without being tried first.
        if !permit.rematerialize && !permit.var_graphs {
            if let Some(effects) =
                sparq_engine::where_update_effects(&self.graph, &upd, reads.as_ref(), budget)?
            {
                let wrote_rules = update::check_effects(
                    &self.graph,
                    &auth,
                    s,
                    &effects,
                    self.group_docs(),
                    &odrl,
                )?;
                if !wrote_rules {
                    let staged = self.staged_provenance(&effects)?;
                    let rebuild = self.provenance_rebuilds(&staged);
                    return self.commit_update(&effects, staged, acp, rebuild);
                }
            }
        }
        #[cfg(test)]
        update_path_tests::FORKS.with(|n| n.set(n.get() + 1));
        // Run the checked algebra on a fork, under the same read view and budget, capturing
        // what it actually did. An error (a failing operation, a denied `GRAPH ?var`
        // destination, a budget overrun) discards the fork: nothing is applied. A `GRAPH ?var`
        // template's destinations are authorized as the engine instantiates them, from its one
        // evaluation of the WHERE, before the operation changes anything.
        let mut admission = budget::AuthLedger::new(self.auth_budget);
        let admission_refusal = |e| format!("update denied: {}", loader::write_admission_refusal(e));
        let mut candidate = self.graph.fork();
        let mut auth_input = false;
        let effects = if permit.var_graphs {
            let group_docs = self.group_docs();
            let mut authorize = |dels: &[Option<Term>], ins: &[Option<Term>]| {
                update::authorize_writes(&auth, s, group_docs, dels, ins, &mut auth_input, &odrl)
            };
            sparq_engine::update_in_place_algebra_capturing(
                &mut candidate,
                &upd,
                reads.as_ref(),
                Some(&mut authorize),
                budget,
            )?
        } else {
            sparq_engine::update_in_place_algebra_capturing(
                &mut candidate,
                &upd,
                reads.as_ref(),
                None,
                budget,
            )?
        };
        // Authorize what it did, however each operation reached its targets, against the view
        // in force before it.
        let wrote_rules =
            update::check_effects(&self.graph, &auth, s, &effects, self.group_docs(), &odrl)?;
        // A statement an access-control document may not make is refused here, rather than
        // left for the loader to reject the whole document (and with it its writer's Control).
        // Judged in the state the update leaves, by what it leaves added: a statement it adds
        // and removes again later in the update is not checked.
        let control_writes = loader::ControlWrites::new(&candidate, acp);
        let is_control = |doc: &str| doc.ends_with(loader::ACL_SUFFIX) || doc.ends_with(loader::ACR_SUFFIX);
        let mut added: Vec<(&str, Vec<&[Term; 3]>)> = Vec::new();
        for effect in &effects {
            match effect {
                sparq_engine::UpdateEffect::Delta {
                    slot: Some(Term::NamedNode(doc)),
                    inserts,
                    deletes,
                } if is_control(doc.as_str()) => {
                    let doc = doc.as_str();
                    let at = match added.iter().position(|(d, _)| *d == doc) {
                        Some(at) => at,
                        None => {
                            admission
                                .reserve(&mut added, 1, sparq_core::meter::Dim::Nodes)
                                .map_err(admission_refusal)?;
                            added.push((doc, Vec::new()));
                            added.len() - 1
                        }
                    };
                    // Deletes first, then inserts, as the effect applies them.
                    let pending = &mut added[at].1;
                    pending.retain(|t| !deletes.contains(t));
                    admission
                        .reserve(pending, inserts.len(), sparq_core::meter::Dim::Nodes)
                        .map_err(admission_refusal)?;
                    pending.extend(inserts.iter());
                }
                sparq_engine::UpdateEffect::Clear(target) | sparq_engine::UpdateEffect::Drop(target) => {
                    for (doc, pending) in &mut added {
                        let hit = match target {
                            spargebra::algebra::GraphTarget::NamedNode(n) => n.as_str() == *doc,
                            spargebra::algebra::GraphTarget::DefaultGraph => false,
                            _ => true,
                        };
                        if hit {
                            pending.clear();
                        }
                    }
                }
                _ => {}
            }
        }
        // Admit every changed document before resolving cross-document dependencies.
        // Empty additions are removals: they retain the existing unmetered replay rule.
        for (doc, pending) in &added {
            if !pending.is_empty() {
                control_writes
                    .admit(doc, &mut admission)
                    .map_err(admission_refusal)?;
            }
        }
        for (doc, pending) in &added {
            control_writes
                .check(doc, pending.iter().copied(), &mut admission)
                .map_err(admission_refusal)?;
        }
        if added.iter().any(|(_, pending)| !pending.is_empty()) {
            admission.checkpoint().map_err(admission_refusal)?;
        }
        // The ACP view is built from trusted provenance too: an update that ends or begins a
        // resource's life stages the provenance that follows, and rebuilds the view with it
        // when the view depends on it.
        let staged = self.staged_provenance(&effects)?;
        let rules_changed = permit.rematerialize || auth_input || wrote_rules;
        // Rules it leaves are materialized on the fork first: rules that cannot be refuse the
        // update, and nothing is changed, so no writer of one access-control document can take
        // the whole store's view down.
        if rules_changed {
            // The rebuild below installs a view of the model this entry point names. Asked for
            // the other one, it would drop the view in force and every grant and deny its
            // rules decide, so the update is refused instead, before anything is changed.
            let rebuilt = self.try_rules(&mut candidate, &effects, staged.as_ref(), acp);
            if let Err(e) = rebuilt {
                return Err(format!(
                    "update denied: the access-control rules it leaves cannot be materialized \
                     ({}); nothing was changed",
                    loader::write_admission_refusal(e)
                ));
            }
        }
        drop(candidate);
        // Commit: the effects to the store itself (one journaled, durable commit for a
        // directory-backed graph), then the provenance and the view rebuilt from what is now
        // stored, together.
        let rebuild = rules_changed || self.provenance_rebuilds(&staged);
        drop(auth); // so the rebuild patches the index in place
        self.commit_update(&effects, staged, acp, rebuild)
    }

    /// Drop the materialized auth view, so every decision fails closed (an un-materialized
    /// store denies, retryably) until a `materialize_*` call succeeds. The fail-closed answer
    /// to rules that changed without a view rebuilt from them: the previous view would keep
    /// granting what the change revoked.
    pub(crate) fn drop_auth_view(&mut self) {
        // Remove reserved slots durably when backed by a directory. If removal cannot
        // complete, empty in-memory views; view_dropped below gates decisions and derived
        // view installation until materialization succeeds.
        if loader::strip_reserved_graphs(&mut self.graph).is_err() {
            loader::empty_reserved_graphs(&mut self.graph);
        }
        // No other grant source (the ODRL bridge, the trust graph) rebuilds it either, until a
        // static materialization succeeds (see [`PodStore::may_install_grants`]).
        self.view_dropped = true;
        self.scoped = None;
        self.installed_acp = None;
        #[cfg(feature = "odrl-bridge")]
        {
            self.statically_covered = Arc::default();
        }
        self.reindex_with(ReindexScope::Full);
    }

    /// Whether a grant source other than the static WAC/ACP rules (the ODRL bridge, its
    /// refresh, the trust graph) may install grants: not while the view is dropped, since what
    /// it would install on, or rebuild from, no longer describes the rules. Every such source
    /// asks here before it touches the view.
    #[cfg_attr(
        not(any(feature = "odrl-bridge", feature = "trust-graph")),
        allow(dead_code)
    )]
    pub(crate) fn may_install_grants(&self) -> bool {
        !self.view_dropped
    }

    /// The auth view a grant source other than the static WAC/ACP rules writes its grants
    /// into: `None` while the view is dropped (see [`PodStore::may_install_grants`]). Every
    /// such source takes the graph from here (or [`PodStore::refresh_bridged`]) rather than
    /// from `self.graph`, so none can install onto a dropped view; `dropped_view_tests`
    /// drives every grant and refresh entry point against a dropped view.
    #[cfg_attr(
        not(any(feature = "odrl-bridge", feature = "trust-graph")),
        allow(dead_code)
    )]
    pub(crate) fn grant_view(&mut self) -> Option<&mut Graph> {
        if let Some(retained) = &mut self.scoped {
            retained.overlaid = true;
        }
        if !self.may_install_grants() {
            return None;
        }
        Some(&mut self.graph)
    }

    /// Rebuild the bridged grants from the ledger's baseline, as [`PodStore::grant_view`]
    /// allows: `None` (nothing touched) while the view is dropped, else the number retracted.
    #[cfg(feature = "odrl-bridge")]
    fn refresh_bridged(&mut self) -> Result<Option<usize>, String> {
        if !self.may_install_grants() {
            return Ok(None);
        }
        let result = self.bridge_ledger.refresh(&mut self.graph);
        if let Some(retained) = &mut self.scoped {
            retained.overlaid |= !self.bridge_ledger.entries().is_empty();
        }
        self.grant_write_result(result).map(Some)
    }

    /// Track what evaluating `policy` for `request` materialized, for refresh and retraction
    /// (sq-dpk4), and rebuild the index if it changed the view.
    #[cfg(feature = "odrl-bridge")]
    fn track_bridged(
        &mut self,
        outcome: &odrl_bridge::BridgeOutcome,
        policy: &sparq_policy::ValidatedPolicy,
        request: &sparq_policy::Request,
        kind: odrl_bridge::BridgeKind,
    ) {
        if outcome.granted || outcome.prohibited {
            self.bridge_ledger.record(policy, request, kind);
            self.reindex_with(ReindexScope::Full);
        } else {
            self.bridge_ledger.revise_allows(policy, [request], kind);
        }
    }

    /// [`PodStore::grant_write_result`] of materializing `policy` for `requests`. After a
    /// failure the ledger tracks what they decide, as for a view already dropped.
    #[cfg(feature = "odrl-bridge")]
    fn bridged_write<'r, T>(
        &mut self,
        result: Result<T, String>,
        policy: &sparq_policy::ValidatedPolicy,
        requests: impl IntoIterator<Item = &'r sparq_policy::Request>,
        kind: odrl_bridge::BridgeKind,
    ) -> Result<T, String> {
        if result.is_err() {
            self.bridge_ledger.record_unwritten(policy, requests, kind);
        }
        self.grant_write_result(result)
    }

    /// A failed derived-view write can leave a partial view; disable it before returning.
    #[cfg(any(feature = "odrl-bridge", feature = "trust-graph"))]
    pub(crate) fn grant_write_result<T>(&mut self, result: Result<T, String>) -> Result<T, String> {
        if result.is_err() {
            self.drop_auth_view();
        }
        result
    }

    /// sq-h3uk — evaluate an ODRL `policy` against `request` and, on a
    /// definite Permit, materialize the equivalent WAC/ACP grant into this store's
    /// `<urn:sparq:auth>` view, then rebuild the session index so the grant takes
    /// effect on the next [`PodStore::accessible`] / [`PodStore::query_as`] call.
    ///
    /// This is the [`PodStore`] entry point for the opt-in ODRL bridge
    /// ([`odrl_bridge::materialize_permission`]): a matched ODRL `Permission`
    /// (action + constraints satisfied + duties discharged) becomes a concrete
    /// `principal auth:<mode> graph` triple honoured by the existing graph-level
    /// enforcement — **no new enforcement engine**. The grant is APPENDED to the
    /// current auth view (any WAC/ACP grants already materialized are preserved).
    ///
    /// **Fail-closed:** a Deny, an ambiguous evaluation, an unmapped ODRL action, or
    /// a request without a concrete party/target materializes NOTHING and leaves the
    /// auth view (and so the session index) untouched — see
    /// [`odrl_bridge::materialize_permission`] for the exact predicates and the
    /// [action→mode mapping](odrl_bridge#action--mode-mapping).
    ///
    /// Call [`PodStore::materialize_wac`] / [`materialize_acp`](PodStore::materialize_acp)
    /// FIRST if you also want the static WAC/ACP grants present; the bridge adds to
    /// whatever auth view currently exists (or creates a fresh one holding just the
    /// bridged grant).
    ///
    /// As with [`PodStore::attach_odrl_policy`], `policy` and `request` are trusted input
    /// from the embedding application: the store never reads them from pod content, so pass
    /// only a policy the application itself vetted.
    #[cfg(feature = "odrl-bridge")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn materialize_odrl_permission(
        &mut self,
        policy: &sparq_policy::ValidatedPolicy,
        request: &sparq_policy::Request,
    ) -> Result<odrl_bridge::BridgeOutcome, String> {
        let kind = odrl_bridge::BridgeKind::Permission;
        // A dropped view is not rebuilt by bridging onto it.
        let Some(view) = self.grant_view() else {
            self.bridge_ledger.record_unwritten(policy, [request], kind);
            return Ok(odrl_bridge::BridgeOutcome::default());
        };
        let outcome = odrl_bridge::materialize_permission(view, policy, request);
        let outcome = self.bridged_write(outcome, policy, [request], kind)?;
        self.track_bridged(&outcome, policy, request, kind);
        Ok(outcome)
    }

    /// sq-w693 — evaluate an ODRL `policy`'s prohibitions against `request`
    /// and, on a matched Prohibition that carves the request out, materialize the
    /// equivalent `principal auth:deny<Mode> graph` DENY into this store's
    /// `<urn:sparq:auth>` view, then rebuild the session index so the deny takes effect
    /// on the next [`PodStore::accessible`] / [`PodStore::query_as`] call.
    ///
    /// The materialized deny is honoured by the EXISTING enforcement under
    /// **deny-overrides**: the session layer computes `∪ allow ∖ ∪ deny`, so the deny
    /// beats any allow grant for the same principal+target+mode — see
    /// [`odrl_bridge::materialize_prohibition`].
    ///
    /// **Fail-closed:** no matching prohibition, an unmapped action, or a request
    /// without a concrete party/target materializes NOTHING and leaves the auth view
    /// (and session index) untouched. While the view is dropped (an earlier write of it
    /// failed), every session is denied and this reports `prohibited == false`, but the
    /// deny is tracked and takes effect with the next static materialization, as it
    /// is when this call's own write fails.
    #[cfg(feature = "odrl-bridge")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn materialize_odrl_prohibition(
        &mut self,
        policy: &sparq_policy::ValidatedPolicy,
        request: &sparq_policy::Request,
    ) -> Result<odrl_bridge::BridgeOutcome, String> {
        let kind = odrl_bridge::BridgeKind::Prohibition;
        // A dropped view is not rebuilt by bridging onto it.
        let Some(view) = self.grant_view() else {
            self.bridge_ledger.record_unwritten(policy, [request], kind);
            return Ok(odrl_bridge::BridgeOutcome::default());
        };
        let outcome = odrl_bridge::materialize_prohibition(view, policy, request);
        let outcome = self.bridged_write(outcome, policy, [request], kind)?;
        self.track_bridged(&outcome, policy, request, kind);
        Ok(outcome)
    }

    /// sq-w693 — materialize **both** sides of an ODRL `policy` for
    /// `request` into this store's `<urn:sparq:auth>` view: the Permit allow grant AND
    /// the matched-Prohibition deny ([`odrl_bridge::materialize_policy`]), then rebuild
    /// the session index if either materialized.
    ///
    /// A policy with both a permission and a prohibition for the same
    /// principal+target+mode materializes both triples; the deny **wins** at
    /// enforcement time (deny-overrides — the session layer subtracts `∪ deny` from
    /// `∪ allow`). Each side is independently fail-closed.
    #[cfg(feature = "odrl-bridge")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn materialize_odrl_policy(
        &mut self,
        policy: &sparq_policy::ValidatedPolicy,
        request: &sparq_policy::Request,
    ) -> Result<odrl_bridge::BridgeOutcome, String> {
        let kind = odrl_bridge::BridgeKind::Policy;
        // A dropped view is not rebuilt by bridging onto it.
        let Some(view) = self.grant_view() else {
            self.bridge_ledger.record_unwritten(policy, [request], kind);
            return Ok(odrl_bridge::BridgeOutcome::default());
        };
        let outcome = odrl_bridge::materialize_policy(view, policy, request);
        let outcome = self.bridged_write(outcome, policy, [request], kind)?;
        self.track_bridged(&outcome, policy, request, kind);
        Ok(outcome)
    }

    /// [`PodStore::materialize_odrl_policy`] for every request in `requests`, writing the
    /// auth view and rebuilding the session index once for the whole batch instead of
    /// once per request. Outcomes are parallel to `requests`.
    #[cfg(feature = "odrl-bridge")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn materialize_odrl_policy_for_each(
        &mut self,
        policy: &sparq_policy::ValidatedPolicy,
        requests: &[sparq_policy::Request],
    ) -> Result<Vec<odrl_bridge::BridgeOutcome>, String> {
        let kind = odrl_bridge::BridgeKind::Policy;
        // A dropped view is not rebuilt by bridging onto it.
        let Some(view) = self.grant_view() else {
            self.bridge_ledger.record_unwritten(policy, requests, kind);
            return Ok(vec![odrl_bridge::BridgeOutcome::default(); requests.len()]);
        };
        let outcomes = odrl_bridge::materialize_policy_for_each(view, policy, requests);
        let outcomes = self.bridged_write(outcomes, policy, requests, kind)?;
        let (materialized, nothing): (Vec<_>, Vec<_>) =
            requests.iter().zip(&outcomes).partition(|(_, o)| o.granted || o.prohibited);
        self.bridge_ledger.revise_allows(policy, nothing.into_iter().map(|(r, _)| r), kind);
        if !materialized.is_empty() {
            self.bridge_ledger
                .record_each(policy, materialized.into_iter().map(|(r, _)| r), kind);
            self.reindex_with(ReindexScope::Full);
        }
        Ok(outcomes)
    }

    /// How many times the authorization index has been rebuilt since this store was
    /// created. Every materialization or access-control change that alters the auth view
    /// increments it.
    pub fn auth_generation(&self) -> u64 {
        self.epoch
    }

    /// The same one-shot grant as [`PodStore::materialize_odrl_permission`], tracked as
    /// [`odrl_bridge::BridgeKind::PermissionConditional`]. It no longer persists
    /// recipient/assignee/dateTime constraints as re-checked condition heads; see
    /// [`odrl_bridge::materialize_permission_conditional`].
    #[cfg(feature = "odrl-bridge")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn materialize_odrl_permission_conditional(
        &mut self,
        policy: &sparq_policy::ValidatedPolicy,
        request: &sparq_policy::Request,
    ) -> Result<odrl_bridge::BridgeOutcome, String> {
        let kind = odrl_bridge::BridgeKind::PermissionConditional;
        // A dropped view is not rebuilt by bridging onto it.
        let Some(view) = self.grant_view() else {
            self.bridge_ledger.record_unwritten(policy, [request], kind);
            return Ok(odrl_bridge::BridgeOutcome::default());
        };
        let outcome =
            odrl_bridge::materialize_permission_conditional(view, policy, request);
        let outcome = self.bridged_write(outcome, policy, [request], kind)?;
        self.track_bridged(&outcome, policy, request, kind);
        Ok(outcome)
    }

    /// sq-4r70 — the deny dual of
    /// [`PodStore::materialize_odrl_permission_conditional`]: persist each ODRL
    /// **prohibition** covering the request's action and target as an unconditional ACP
    /// **deny** (`auth:effect auth:Deny` on `auth:Public`) that does not depend on who
    /// triggered materialization. Use [`PodStore::attach_odrl_policy`] instead
    /// to check the party and constraints on each request. The stored deny
    /// **overrides** any allow for the same target and mode (deny-overrides). See
    /// [`odrl_bridge::materialize_prohibition_conditional`] for the full rationale.
    #[cfg(feature = "odrl-bridge")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn materialize_odrl_prohibition_conditional(
        &mut self,
        policy: &sparq_policy::ValidatedPolicy,
        request: &sparq_policy::Request,
    ) -> Result<odrl_bridge::BridgeOutcome, String> {
        let kind = odrl_bridge::BridgeKind::ProhibitionConditional;
        // A dropped view is not rebuilt by bridging onto it.
        let Some(view) = self.grant_view() else {
            self.bridge_ledger.record_unwritten(policy, [request], kind);
            return Ok(odrl_bridge::BridgeOutcome::default());
        };
        let outcome =
            odrl_bridge::materialize_prohibition_conditional(view, policy, request);
        let outcome = self.bridged_write(outcome, policy, [request], kind)?;
        self.track_bridged(&outcome, policy, request, kind);
        Ok(outcome)
    }

    /// Bridge a permission through the count-aware decision: evaluate `policy` against
    /// `request` via sparq-policy's [`sparq_policy::evaluate_and_exercise`] and, on a
    /// grant that may be stored, materialize the equivalent `principal auth:<mode> graph`
    /// allow into this store's `<urn:sparq:auth>` view.
    ///
    /// A **count-limited** grant is never stored: a stored allow would let every later
    /// read through after one exercise, so its permit is not
    /// [`lasting`](sparq_policy::Permit::lasting) and this refuses it before spending any
    /// budget. Enforce a usage count per request with
    /// [`sparq_policy::evaluate_and_exercise`] instead. A permission with no count limit
    /// bridges as [`PodStore::materialize_odrl_permission`] would, and is tracked as
    /// [`odrl_bridge::BridgeKind::PermissionCounted`] for
    /// [`PodStore::refresh_odrl_grants`].
    ///
    /// `store` is the injected [`sparq_policy::UsageCounterStore`] (shared via `Arc` so
    /// the same budgets back both exercise-time consumption and refresh-time re-checks);
    /// [`sparq_policy::InMemoryCounterStore`] is the in-process reference impl. A
    /// distributed deployment supplies a shared-atomic backend honouring the same
    /// `try_consume` contract. The budget key is `(rule_id, party, target)`
    /// ([`sparq_policy::CountKey`]) — per-assignee, per-asset, per-rule.
    ///
    /// **Fail-closed:** a base Deny, an exhausted/unavailable count, an unmapped action,
    /// or a request without a concrete party/target materializes NOTHING. Only present
    /// under the `count-enforcement` feature.
    #[cfg(feature = "count-enforcement")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn materialize_odrl_permission_counted(
        &mut self,
        policy: &sparq_policy::ValidatedPolicy,
        request: &sparq_policy::Request,
        store: &Arc<dyn sparq_policy::UsageCounterStore + Send + Sync>,
    ) -> Result<odrl_bridge::BridgeOutcome, String> {
        let kind = odrl_bridge::BridgeKind::PermissionCounted;
        // A dropped view is not rebuilt by bridging onto it.
        let Some(view) = self.grant_view() else {
            self.bridge_ledger.record_unwritten(policy, [request], kind);
            return Ok(odrl_bridge::BridgeOutcome::default());
        };
        let outcome = odrl_bridge::count::materialize_permission_counted(
            view,
            policy,
            request,
            store.as_ref(),
        );
        let outcome = self.bridged_write(outcome, policy, [request], kind)?;
        if outcome.granted {
            // Remember the store so refresh can re-check the budget (read-only).
            self.bridge_ledger
                .set_count_store(&odrl_bridge::count::CounterHandle(Arc::clone(store)));
        }
        self.track_bridged(&outcome, policy, request, kind);
        Ok(outcome)
    }

    /// sq-dpk4 — re-evaluate **every bridged ODRL grant** this store is
    /// tracking against its (possibly changed) policy, and **retract** the ones that no
    /// longer hold, while preserving static WAC/ACP grants and still-valid bridged
    /// grants. Call this after an ODRL policy changes — a permission is withdrawn, a
    /// time window lapses, or a re-evaluation now Denies — so a STALE bridged grant
    /// loses access (the gap from sq-h3uk/#280: the bridge only ever appended, never
    /// retracted).
    ///
    /// # How it works
    ///
    /// The auth view is rebuilt as `static_baseline ∪ replay(still-valid bridged
    /// entries)`: the `<urn:sparq:auth>` view is reset to the static (WAC/ACP) baseline
    /// captured at the last `materialize_wac`/`materialize_acp`, the bridged-provenance
    /// graph is cleared, and each tracked `(policy, request)` is re-evaluated through its
    /// original bridge entry point. An entry that still yields a grant is re-applied; an
    /// entry that now yields nothing is dropped (retracted). The session index is rebuilt
    /// and the cache dropped, so the change takes effect on the next
    /// [`PodStore::accessible`] / [`PodStore::query_as`].
    ///
    /// Returns the number of bridged grants RETRACTED.
    ///
    /// # Fail-closed (security-sensitive — access retraction)
    ///
    /// - A withdrawn permission, a lapsed time window, or a re-evaluation that now Denies
    ///   (including a now-matching prohibition) emits nothing on replay → the grant is
    ///   removed → access is GONE. On any ambiguous re-evaluation the underlying ODRL
    ///   evaluator denies, so the entry is retracted rather than left stale.
    /// - A static WAC/ACP grant is never in the ledger, never re-evaluated, and always in
    ///   the baseline — refresh can neither widen nor drop it.
    /// - This method replays each policy AS TRACKED. To refresh against a changed policy,
    ///   pass it to [`PodStore::refresh_odrl_grant`]. Re-running the relevant
    ///   `materialize_odrl_*` with a new version under the same policy IRI also ends an
    ///   allow it no longer grants, but never withdraws a tracked prohibition.
    #[cfg(feature = "odrl-bridge")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn refresh_odrl_grants(&mut self) -> Result<usize, String> {
        // A dropped view is not rebuilt from the baseline captured before the drop.
        let Some(retracted) = self.refresh_bridged()? else {
            return Ok(0);
        };
        self.reindex_with(ReindexScope::Full);
        Ok(retracted)
    }

    /// sq-dpk4 — refresh the bridged grant for one slot against an **updated**
    /// policy / request, then re-evaluate the whole ledger.
    ///
    /// This is the entry point for the real revocation cases: the ODRL `policy` changed
    /// (a permission withdrawn, a prohibition added) or the request context moved on (a
    /// time window lapsed — pass a `request` carrying the current `odrl:dateTime`). It
    /// replaces the tracked `(policy, request)` in the slot `(kind, request.action,
    /// request.target, request.party)` with the supplied ones, then runs
    /// [`PodStore::refresh_odrl_grants`]: the updated entry is re-evaluated and, if it no
    /// longer holds, RETRACTED — access is gone.
    ///
    /// A slot can hold entries of several policies. Give the new version the IRI of the
    /// policy it replaces: a prohibition tracked under another IRI stays in force. See
    /// [`odrl_bridge::BridgeLedger::update`] for the exact rule.
    ///
    /// Returns `(matched, retracted)`: `matched` is whether a tracked entry was
    /// updated (`false` ⇒ the slot holds none this policy may replace, nothing
    /// changed), and `retracted` is the total number of bridged grants retracted by the
    /// ensuing refresh.
    ///
    /// Fail-closed exactly as [`PodStore::refresh_odrl_grants`]: a now-Deny / lapsed /
    /// withdrawn / now-prohibited re-evaluation loses access, static grants are untouched.
    #[cfg(feature = "odrl-bridge")]
    /// # Errors
    ///
    /// Returns a storage error if the authorization view cannot be written.
    pub fn refresh_odrl_grant(
        &mut self,
        policy: &sparq_policy::ValidatedPolicy,
        request: &sparq_policy::Request,
        kind: odrl_bridge::BridgeKind,
    ) -> Result<(bool, usize), String> {
        let matched = self.bridge_ledger.update(policy, request, kind);
        let Some(retracted) = self.refresh_bridged()? else {
            return Ok((matched, 0));
        };
        self.reindex_with(ReindexScope::Full);
        Ok((matched, retracted))
    }

    /// Attach an ODRL `policy` that is evaluated per request for the accessing session
    /// (issue #6743), with the session's agent as party and its clock as request time.
    /// Every authorizing entry point (the reads, views and queries,
    /// [`PodStore::wac_allow`], [`PodStore::decide`], [`PodStore::decide_batch`],
    /// [`PodStore::decide_create`] and every update) checks applicable prohibitions.
    /// Permissions can grant `Read`, `Write` and `Append` on eligible existing graphs
    /// through `sparq_policy::decide`. See [`odrl_enforce`] for the action-to-mode mapping
    /// and eligibility rules.
    ///
    /// The policy is trusted input from the embedding application, like the
    /// [`AccessProvenance`] and [`VerifiedCredentials`] channels: nothing a session writes
    /// into the pod is ever attached, so pass only policies the application itself vetted.
    ///
    /// # Errors
    ///
    /// A policy whose `odrl:conflict` strategy `decide` cannot honour is refused, as is
    /// one with prohibitions that names more than four party collections: those its document
    /// identifies as an `odrl:PartyCollection`, and those a membership was recorded in
    /// ([`PodStore::add_odrl_party_membership`]).
    #[cfg(feature = "odrl-bridge")]
    pub fn attach_odrl_policy(&mut self, policy: sparq_policy::ValidatedPolicy) -> Result<(), String> {
        self.odrl.attach(policy)
    }

    /// Attach the ODRL policy the document `policy_graph` states (its default graph), with
    /// its pattern assets: a rule may target part of a graph, a [`pattern_asset`], as well as
    /// a graph or a collection. Issue #2730.
    ///
    /// The policy is evaluated per request as with [`PodStore::attach_odrl_policy`], and a
    /// prohibition on a pattern asset holds whatever grants the rest of the graph. For a
    /// session it applies to:
    ///
    /// - every query entry point evaluates over a dataset without the hidden triples, so no
    ///   query form can observe them;
    /// - the graph is not one the session may access as a whole ([`PodStore::decide`],
    ///   [`PodStore::accessible`], [`PodStore::view_for`] and `WAC-Allow` say no), since a
    ///   caller acting on a yes could serve or change all of it. Serve the visible part from
    ///   [`PodStore::scoped_dataset`];
    /// - an update's `WHERE` matches only what the session's queries see, and each triple an
    ///   update inserts or deletes must be one the session may change: none under a
    ///   prohibition of a read or change action. The graph cannot be cleared, dropped, copied
    ///   or moved, nor be involved in a request of several operations with a `WHERE`.
    ///
    /// A permission on one covers its triples, on the graphs a whole-graph permission could
    /// apply to, and grants no mode on the graph itself: `odrl:read` shows them to queries,
    /// `odrl:append` lets updates insert them, `odrl:modify` with `odrl:delete` insert and
    /// delete them.
    ///
    /// The document's `odrl:partOf` statements about collections its rules target are
    /// recorded too, as [`PodStore::add_odrl_asset_membership`] would, so a rule on a
    /// collection covers the pattern assets in it. `policy_graph` is trusted input, as there.
    ///
    /// # Errors
    ///
    /// As [`PodStore::attach_odrl_policy`]; also when the document does not parse as a policy
    /// or states a malformed pattern asset. Nothing is attached then.
    #[cfg(all(feature = "pattern-scope", feature = "odrl-bridge"))]
    pub fn attach_odrl_policy_graph(&mut self, policy_graph: &Graph) -> Result<(), String> {
        self.odrl.attach_graph(policy_graph)
    }

    /// Record trusted `asset odrl:partOf collection` evidence for attached policies.
    /// A rule targeting the collection then covers the asset until the application
    /// calls [`PodStore::remove_odrl_asset_membership`] or [`PodStore::detach_odrl_policies`].
    #[cfg(feature = "odrl-bridge")]
    pub fn add_odrl_asset_membership(&mut self, asset: impl Into<String>, collection: impl Into<String>) {
        self.odrl.asset_memberships.add(asset.into(), collection.into());
    }

    /// Record `party odrl:partOf collection` as evidence on every request `party` makes, so
    /// a permission for the collection's members covers it and one excluding them does not.
    /// A membership that is not recorded counts as unknown, not as false: a prohibition on a
    /// collection applies to every authenticated agent. Recording a member of an IRI makes it
    /// a party collection in every attached policy that names it. Until then a policy that
    /// does not declare it an `odrl:PartyCollection` is read as naming a single party.
    ///
    /// # Errors
    ///
    /// Refused, recording nothing, when an attached policy with prohibitions would then name
    /// more than four party collections. A policy with permissions only is not refused: past
    /// four party collections it grants nothing.
    #[cfg(feature = "odrl-bridge")]
    pub fn add_odrl_party_membership(
        &mut self,
        party: impl Into<String>,
        collection: impl Into<String>,
    ) -> Result<(), String> {
        self.odrl.add_party_membership(party.into(), collection.into())
    }

    /// Withdraw the evidence [`PodStore::add_odrl_party_membership`] recorded. The party's
    /// membership is then unknown again; the collection stays one.
    #[cfg(feature = "odrl-bridge")]
    pub fn remove_odrl_party_membership(&mut self, party: &str, collection: &str) {
        self.odrl.remove_party_membership(party, collection);
    }

    /// Withdraw the `asset odrl:partOf collection` evidence recorded by
    /// [`PodStore::add_odrl_asset_membership`]. The next request uses the remaining
    /// memberships and the same attached policies. An absent edge is a no-op.
    #[cfg(feature = "odrl-bridge")]
    pub fn remove_odrl_asset_membership(&mut self, asset: &str, collection: &str) {
        self.odrl.asset_memberships.remove(asset, collection);
    }

    /// Detach every attached ODRL policy and its membership evidence.
    #[cfg(feature = "odrl-bridge")]
    pub fn detach_odrl_policies(&mut self) {
        self.odrl.clear();
    }

    /// The bridge ledger (tracked bridged grants + static
    /// baseline), for inspection/audit. Only present under the `odrl-bridge` feature.
    #[cfg(feature = "odrl-bridge")]
    pub fn bridge_ledger(&self) -> &odrl_bridge::BridgeLedger {
        &self.bridge_ledger
    }

    /// The current auth index (for direct inspection/tests).
    ///
    /// Rebuilt on every re-materialization (the session cache is invalidated alongside —
    /// fully for a wholesale re-materialization, or scoped to the written pod's origin for an
    /// atomic `put_acl`/`delete_acl`, sq-b7k7u); an un-materialized store exposes an
    /// empty index.
    pub fn auth(&self) -> &AuthIndex {
        &self.auth
    }
}

#[cfg(all(test, any(feature = "odrl-bridge", feature = "trust-graph")))]
mod dropped_view_tests;

#[cfg(test)]
mod update_path_tests;

#[cfg(test)]
mod scoped_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod storage_view_tests;

#[cfg(test)]
mod scoped_cache_tests {
    //! sq-b7k7u (issue #1571) — WHITE-BOX proof that a scoped ACL write invalidates
    //! ONLY the written pod's session-cache slice, keeping every other pod's slice warm, and
    //! that the re-assembled set still equals a from-scratch rebuild (no stale grant survives).
    use super::*;

    const ALICE: &str = "https://alice.ex/card#me";

    fn sess(agent: &str) -> Session<'_> {
        Session { agent: Some(agent), client: None, issuer: None, now: None }
    }

    /// Two pods (origins a.ex, b.ex), each with a root `.acl` granting alice Read.
    fn two_pod_store() -> PodStore {
        let nq = r#"
<https://a.ex/n1#it> <https://ex.dev/ns#k> "v" <https://a.ex/n1> .
<https://b.ex/m1#it> <https://ex.dev/ns#k> "v" <https://b.ex/m1> .
<https://a.ex/.acl#o> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://a.ex/.acl> .
<https://a.ex/.acl#o> <http://www.w3.org/ns/auth/acl#default> <https://a.ex/> <https://a.ex/.acl> .
<https://a.ex/.acl#o> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://a.ex/.acl> .
<https://a.ex/.acl#o> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://a.ex/.acl> .
<https://b.ex/.acl#o> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://b.ex/.acl> .
<https://b.ex/.acl#o> <http://www.w3.org/ns/auth/acl#default> <https://b.ex/> <https://b.ex/.acl> .
<https://b.ex/.acl#o> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://b.ex/.acl> .
<https://b.ex/.acl#o> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://b.ex/.acl> .
"#;
        let mut store = PodStore::new(Graph::load_dataset(nq, "nquads").expect("loads"));
        store.materialize_wac().expect("materializes");
        store
    }

    /// Review finding: a dropped auth view (rules that could not be materialized) was rebuilt
    /// by the next bridge refresh from the static baseline captured before the drop, granting
    /// again what the drop withdrew. The ledger is suspended until a static materialization
    /// captures a new baseline.
    #[cfg(feature = "odrl-bridge")]
    #[test]
    fn a_bridge_refresh_does_not_resurrect_a_dropped_view() {
        let mut store = two_pod_store();
        let alice = sess(ALICE);
        assert_eq!(store.accessible(&alice, Mode::Read).len(), 2);
        store.drop_auth_view();
        assert!(store.accessible(&alice, Mode::Read).is_empty());
        assert_eq!(store.refresh_odrl_grants().unwrap(), 0);
        assert!(store.accessible(&alice, Mode::Read).is_empty(), "the refresh resurrected the view");
        assert!(!store.may_install_grants());
        // A static materialization rebuilds the view, and grant sources resume.
        store.materialize_wac().expect("materializes");
        assert!(store.may_install_grants());
        assert_eq!(store.accessible(&alice, Mode::Read).len(), 2);
    }

    fn key_for(s: &Session) -> SessionKey {
        (s.agent.map(str::to_owned), s.client.map(str::to_owned), s.issuer.map(str::to_owned), s.now.map(str::to_owned), Mode::Read)
    }

    /// White-box inspection of one cached [`SessionEntry`] through the sharded cache
    /// (sq-cnuqd): reads the shard under its read lock and projects the fields the
    /// pre-sharded tests asserted on the plain map.
    fn with_entry<R>(store: &PodStore, s: &Session, f: impl FnOnce(&SessionEntry) -> R) -> R {
        store.cache.with_entry(&key_for(s), |e| f(e.expect("entry warmed")))
    }

    #[test]
    fn scoped_write_keeps_other_pod_slice_warm() {
        let mut store = two_pod_store();
        let alice = sess(ALICE);

        // Warm alice's cache: she reads one graph in each pod.
        assert_eq!(store.accessible(&alice, Mode::Read).len(), 2);
        with_entry(&store, &alice, |e| {
            assert!(e.memo.is_some(), "warm memo present");
            assert!(e.per_origin.contains_key("https://a.ex"));
            assert!(e.per_origin.contains_key("https://b.ex"));
            assert!(e.dirty.is_empty());
        });
        // Capture the exact contents of the b.ex slice contribution by snapshotting it.
        let b_before: Vec<String> = with_entry(&store, &alice, |e| {
            e.per_origin["https://b.ex"].iter().map(|n| n.as_str().to_owned()).collect()
        });

        // Scoped write to pod a: REVOKE alice on pod a (empty .acl body).
        store.put_acl("https://a.ex/.acl", "", "ntriples").expect("put");

        // Immediately after the write (before any read): a.ex slice dropped + marked dirty,
        // b.ex slice UNTOUCHED (kept warm), memo dropped (must reassemble).
        with_entry(&store, &alice, |e| {
            assert!(!e.per_origin.contains_key("https://a.ex"), "a.ex slice evicted");
            assert!(e.per_origin.contains_key("https://b.ex"), "b.ex slice kept warm");
            assert!(e.dirty.contains("https://a.ex"), "a.ex marked dirty");
            assert!(!e.dirty.contains("https://b.ex"), "b.ex NOT dirty");
            assert!(e.memo.is_none(), "memo invalidated");
            let b_now: Vec<String> = e.per_origin["https://b.ex"].iter().map(|n| n.as_str().to_owned()).collect();
            assert_eq!(b_now, b_before, "b.ex slice byte-identical (never recomputed)");
        });

        // Next read: alice lost pod a, still reads pod b — equals a from-scratch rebuild.
        let got: Vec<String> = store.accessible(&alice, Mode::Read).iter().map(|n| n.as_str().to_owned()).collect();
        assert_eq!(got, vec!["https://b.ex/m1".to_owned()], "only pod b survives the revoke");
        let fresh: Vec<String> = AuthIndex::from_graph(&store.graph).accessible(&alice, Mode::Read).iter().map(|n| n.as_str().to_owned()).collect();
        assert_eq!(got, fresh, "scoped-cache set == from-scratch rebuild");
    }

    #[test]
    fn scoped_write_grants_new_pod_access_to_uninvolved_session() {
        // A session cached with NO pod-a grant must still PICK UP a newly-granted pod-a
        // resource after a scoped write to pod a (the gain-access direction).
        let mut store = two_pod_store();
        let bob = sess("https://bob.ex/card#me");
        // bob has nothing yet; warm his (empty) cache.
        assert_eq!(store.accessible(&bob, Mode::Read).len(), 0);
        assert!(with_entry(&store, &bob, |e| e.memo.is_some()));
        // Scoped write to pod a granting bob Read.
        let acl = "<https://a.ex/.acl#o> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> .\n\
                   <https://a.ex/.acl#o> <http://www.w3.org/ns/auth/acl#default> <https://a.ex/> .\n\
                   <https://a.ex/.acl#o> <http://www.w3.org/ns/auth/acl#agent> <https://bob.ex/card#me> .\n\
                   <https://a.ex/.acl#o> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> .\n";
        store.put_acl("https://a.ex/.acl", acl, "ntriples").expect("put");
        // bob's stale (empty) memo was invalidated; next read re-checks pod a and gains it.
        let got: Vec<String> = store.accessible(&bob, Mode::Read).iter().map(|n| n.as_str().to_owned()).collect();
        assert_eq!(got, vec!["https://a.ex/n1".to_owned()], "gain-access picked up after scoped write");
    }
}

#[cfg(test)]
extern crate self as sparq_solid;
#[cfg(test)]
#[path = "../tests/auth_ledger_equivalence.rs"]
mod ledger_equivalence;
