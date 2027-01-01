//! sq-u16eq — the pod-backed MCP server (feature `solid`, OFF by default):
//! LDP container/resource CRUD tools over a `sparq_solid::PodStore`, per the MCP-Solid
//! proposal draft (`site/specs/mcp-solid.typ`, sq-tag1q.1); identifiers such as READ-1 name its requirements.
//!
//! # What this adds
//!
//! Where [`crate::McpServer`] serves ONE anonymous in-memory [`Graph`] with a
//! SPARQL-only surface, [`SolidMcpServer`] serves a **pod**: a named-graph-per-document
//! dataset with a materialized WAC/ACP authorization view, bound to ONE authenticated
//! session (the Solid-OIDC-derived agent/client/issuer triple fixed at construction —
//! as LOCAL-1 of the draft requires of a server on the user's machine). Tools:
//!
//! - `query` (`Query` class) — session-scoped SPARQL over the authorized graph set via the
//!   engine's zero-copy dataset view; the standing default graph is EMPTY and a query
//!   opts into the authorized union with the reserved `FROM` IRI (the
//!   `solid-sparql-query` semantics `sparq-solid` implements).
//! - `resource_get` (`Read` class) — one pod document, served from the SAME dataset the
//!   `query` tool evaluates over (READ-4: the two read surfaces cannot disagree).
//! - `container_list` (`Read` class) — the direct `ldp:contains` members of one container,
//!   derived ONLY from stored containment triples in the container's own graph — never
//!   from IRI-path guessing (READ-3) — and filtered to the members the session may
//!   read, so an unreadable member is not disclosed (gh #5287).
//! - `introspect`, `shapes`, `stats` (further tools, EXTRA-1) — the schema/statistics tools, mined from
//!   the session's authorized projection rather than the whole pod. sq-8n6iv
//! - `update`, `resource_put`, `resource_delete`, `container_create` (`Write` and `Update` classes) — all
//!   gated behind the SAME off-by-default write enablement as the base server's
//!   `update` tool ([`SolidServerConfig::allow_update`], WRITE-1).
//!
//! # Session-scoped aggregates — sq-8n6iv
//!
//! [`crate::McpServer`]'s `introspect` / `shapes` / `stats` tools mine the WHOLE served
//! graph. Handing a whole-pod schema or a whole-pod triple count to one principal is an
//! **aggregate leak**: it discloses the classes, predicates, vocabularies and volume of
//! documents that principal cannot open — a leak that no per-resource check catches,
//! because no resource was read. So this server does not reuse them. Its `introspect` /
//! `shapes` / `stats` are derived from ONE input — the session's **authorized
//! projection** — which is built through the SAME [`sparq_engine::DatasetView`] the
//! `query` tool evaluates under (`PodStore::view_for`). Two consequences follow by
//! construction rather than by a second check:
//!
//! - an unauthorized document contributes to no count, in any of the three tools;
//! - a session with no grants gets an empty schema and zero totals (fail-closed), not
//!   the pod's real totals.
//!
//! The standing default graph is empty here too: the projection ranges over
//! `GRAPH ?g`, so it is the authorized NAMED graphs and nothing else.
//!
//! # The `resources` surface + notifications (the `Notify` class)
//!
//! sq-cmjmr — the pod server declares the MCP **`resources`** capability
//! with **`subscribe: true`** and binds it to Solid Notifications Protocol semantics:
//!
//! - `resources/list` — the pod documents THIS session may read, one MCP resource per
//!   document with `uri` = the resource IRI. A document the session cannot read is
//!   simply absent (never an entry, never an error), so the listing itself is the
//!   authorization boundary.
//! - `resources/read` — the same bytes [`SolidMcpServer`]'s `resource_get` tool serves,
//!   from the same dataset the `query` tool evaluates over.
//! - `resources/subscribe` / `resources/unsubscribe` — a subscription on the topic IRI,
//!   the MCP-side spelling of a Solid Notifications subscription on that topic.
//! - `notifications/resources/updated` — emitted when a subscribed topic's state
//!   changes. The payload is **content-free**: the topic IRI plus an ActivityStreams 2.0
//!   activity type (`Create`/`Update`/`Delete`/`Add`/`Remove`), never the triples. The
//!   subscriber re-reads through the authorized read path.
//!
//! **Authorization is checked twice** (NOTIFY-5): once when the subscription is created
//! (no read access ⇒ the same existence-non-disclosure not-found error described below,
//! so subscribing cannot probe for resources) and AGAIN before every
//! single delivery. If the session's read access is revoked after subscribing, deliveries
//! simply stop — the client is **never told**, because a revocation notification would
//! itself disclose that a resource it can no longer read had changed. If access is later
//! restored, deliveries resume; the subscription is not silently torn down.
//!
//! Delivery is pull-based, matching this crate's transport-agnostic dispatch core: a
//! mutating tool call queues the notifications it caused, and the embedder drains them
//! with [`SolidMcpServer::take_notifications`] after each
//! [`SolidMcpServer::handle_message`], writing them to its transport.
//!
//! # Existence non-disclosure (ERR-3)
//!
//! For every resource-addressed tool, a session **lacking read access to the target
//! receives a tool error byte-identical to the resource-does-not-exist error**
//! ([`not_found_error`]), so resource existence is never disclosed to a session that
//! cannot read the resource. A session *with* read access but without the required
//! write mode gets a distinguishable denied error (permitted by the draft). Writes to
//! an access-control document are gated on `acl:Control` of the governed resource and
//! non-disclose the same way.
//!
//! # ACL write-through (WRITE-7)
//!
//! `resource_put` / `resource_delete` targeting an access-control document (`.acl` /
//! `.acr`) route through `sparq-solid`'s authoritative write-through
//! (`PodStore::put_acl` / `delete_acl`, or the `_acp` twins): the control graph swap
//! and the authorization-view re-materialization succeed or roll back as ONE
//! fail-closed atomic unit — a pod is never left with a policy the enforcement layer
//! could not evaluate. Content-document writes are parse-first + rollback-on-error the
//! same way, and re-materialize the view so a created document becomes visible (and a
//! deleted one invisible) to the very next tool call.
//!
//! # Content negotiation (READ-2)
//!
//! sq-wbsf5 — `resource_get` takes an optional `accept` and serves the
//! representation it names, from the SAME triples in both cases:
//!
//! - `application/n-triples` — the default when `accept` is absent, so an existing caller
//!   sees no change.
//! - `text/turtle` — the same triples through `oxttl`'s `TurtleSerializer` (the oxigraph
//!   writer, so the body is guaranteed well-formed Turtle), with `TURTLE_PREFIXES`
//!   registered so pod vocabularies compact to `prefix:local`.
//!
//! Negotiation is a **pure function of the `accept` string** (`negotiate`) evaluated
//! BEFORE the read gate, so it cannot become an existence oracle. An unsupported `accept`
//! is a tool error naming exactly what IS served — never silent coercion to another
//! syntax. `accept` is ONE media type (`;`-parameters such as `q=` are ignored), not an
//! HTTP `Accept` header list: a comma-separated list matches nothing and is refused
//! rather than silently resolved to a guess.
//!
//! The MCP `resources/read` surface has no per-request `accept` in the protocol, so it
//! stays `application/n-triples` — the same bytes `resource_get` serves by default, from
//! the same `document_triples` read path, so the two cannot disagree.
//!
//! # Non-RDF (binary) resources — SCOPED OUT, deliberately
//!
//! sq-wbsf5 — LDP has non-RDF sources (an image, a PDF); **this server has
//! none, by decision, not by omission**, and both write and read paths say so:
//! `resource_put` refuses any non-RDF `content_type` naming the scope-out, and no non-RDF
//! resource can exist to be read (nothing else can create one). The reasons:
//!
//! - **There is nowhere to put the bytes.** The pod IS a `sparq_solid::PodStore` — an RDF
//!   dataset of one named graph per document. A binary body is not triples, so supporting
//!   it needs a second, non-RDF store plus its own authorization join; that is a
//!   `sparq-solid` storage design, not an MCP tool-surface change, and inventing a
//!   base64-literal side-channel in the graph would be a fake pod.
//! - **The authorization story would have to be re-derived.** WAC/ACP modes are evaluated
//!   over the dataset; a blob outside it has no graph to anchor its ACL to, and the
//!   existence-non-disclosure guarantee above is only as good as the one gate every read
//!   passes through.
//!
//! Until a pod store with a blob half exists, an honest refusal beats a half-implemented
//! binary path. When it does, the MCP shape is already known: `resources/read` carries a
//! base64 `blob` field alongside `text` for exactly this case.
//!
//! # Honest v1 limits
//!
//! - RDF sources only: `content_type` must be Turtle or N-Triples (or JSON-LD when the
//!   opt-in `jsonld` feature is enabled) — see the non-RDF scope-out above.
//! - The SPARQL `update` tool delegates to the session-checked
//!   `PodStore::update_as_with_budget` / `update_as_acp_with_budget`, so it applies the
//!   per-graph write permission check AND the same wall-clock/row budget the read tools
//!   enforce (sq-yhlf0). The budget reaches the one evaluation an update
//!   performs, its `DELETE`/`INSERT … WHERE`. It does NOT bound the remaining operations, and capping the
//!   request body does not bound all of them either: `INSERT`/`DELETE DATA` carry their
//!   triples inline (a body cap DOES bound those, and an embedder serving untrusted callers
//!   should set one), but `CLEAR`/`DROP` cost whatever the targeted graphs already hold —
//!   bounded by this session's write grants, not by the request — and `LOAD` reads a file
//!   whose size is independent of the SPARQL text. This server never installs an allowlisted
//!   LOAD base (`sparq_engine::with_load_base`), so a `LOAD` is refused unless the embedder
//!   wraps the call in one; an embedder that does owes its own file-size limit.
//! - A resource is a single graph, so a JSON-LD document with named graphs is refused.
//! - Time-windowed conditional grants fail closed unless [`SolidServerConfig::now`]
//!   supplies a request clock.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};

use oxrdf::{BlankNode, NamedNode, NamedOrBlankNode, Term, Triple};
use serde_json::{json, Value};
use sparq_core::dict::{is_inline, Dict, Id, TermParts};
use sparq_core::Graph;
use sparq_engine::QueryBudget;
use sparq_introspect::Introspection;
use sparq_solid::{
    AccessProvenance, Mode, PodStore, Session, StoredGraphs, VerifiedCredentials,
};

use crate::jsonrpc::{Request, RpcError, INVALID_PARAMS, METHOD_NOT_FOUND, RESOURCE_NOT_FOUND};
use crate::notifications::{classify, ActivityType, Subscriptions, TopicDigest};
use crate::server::{arg_count, arg_str, handle_raw, tool_text_result};
use crate::tools::ToolSpec;

/// `ldp:contains` — the containment predicate a container's own graph stores.
const LDP_CONTAINS: &str = "http://www.w3.org/ns/ldp#contains";
/// `ldp:BasicContainer` — the type asserted on a container `container_create` makes.
const LDP_BASIC_CONTAINER: &str = "http://www.w3.org/ns/ldp#BasicContainer";
/// `ldp:Container` — asserted alongside [`LDP_BASIC_CONTAINER`].
const LDP_CONTAINER: &str = "http://www.w3.org/ns/ldp#Container";
/// `rdf:type`.
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// The reserved graph-name space a pod write may never target (the rewrite sentinel
/// and the materialized auth view live here; `PodStore::new` strips inbound graphs
/// under it, and this server refuses to re-introduce one).
const RESERVED_PREFIX: &str = "urn:sparq:";

/// Configuration for a [`SolidMcpServer`]: the ONE authenticated session the server is
/// bound to, the pod's access-control model, and the same security-default gates as
/// [`crate::ServerConfig`] (writes OFF, bounded query budget).
#[derive(Debug, Clone)]
pub struct SolidServerConfig {
    /// The authenticated agent's WebID (`None` = anonymous — a fresh pod with no
    /// public grant then fails closed to zero visibility).
    pub agent: Option<String>,
    /// The client identifier (WAC `acl:origin` / ACP `acp:client`); `None` = not stated.
    /// Required with an `agent` under ACP (see [`SolidMcpServer::with_config`]): state the
    /// embedding application's own identifier when no OIDC client is involved, not a
    /// placeholder.
    pub client: Option<String>,
    /// The OIDC issuer that vouched for the WebID (ACP only); `None` = not stated.
    /// Required with an `agent` under ACP (see [`SolidMcpServer::with_config`]).
    pub issuer: Option<String>,
    /// The request clock as an `xsd:dateTime` lexical string, consulted only by
    /// time-windowed conditional grants. `None` ⇒ such grants fail closed.
    pub now: Option<String>,
    /// `false` = WAC pod (`.acl`, [`PodStore::materialize_wac`]); `true` = ACP pod
    /// (`.acr`, [`PodStore::materialize_acp`]). Selects which model every
    /// (re-)materialization this server performs runs — including the ACL
    /// write-through twins.
    pub acp: bool,
    /// Whether the mutating tools (`update`, `resource_put`, `resource_delete`,
    /// `container_create`) are exposed. **OFF by default** — a freshly-built pod
    /// server is strictly read-only, exactly like [`crate::ServerConfig`].
    pub allow_update: bool,
    /// Wall-clock deadline per tool-issued query, in seconds (`None` = unbounded).
    /// [`Self::query_timeout_ms`] overrides it when set.
    pub query_timeout_secs: Option<u64>,
    /// The same deadline in milliseconds, for a sub-second bound; takes precedence
    /// over [`Self::query_timeout_secs`] when `Some` (default `None`). (gh #5696)
    pub query_timeout_ms: Option<u64>,
    /// Row cap on any materialised query result (`None` = uncapped).
    pub max_rows: Option<usize>,
    /// The server name reported in the `initialize` handshake.
    pub server_name: String,
}

impl Default for SolidServerConfig {
    fn default() -> Self {
        SolidServerConfig {
            agent: None,
            client: None,
            issuer: None,
            now: None,
            acp: false,
            // Security default: read-only, exactly like the base server.
            allow_update: false,
            query_timeout_secs: Some(30),
            query_timeout_ms: None,
            max_rows: Some(1_000_000),
            server_name: "sparq-mcp-solid".to_string(),
        }
    }
}

/// An MCP server over a `sparq-solid` [`PodStore`], bound to one authenticated
/// session. See the [module docs](self) for the tool surface and its draft-conformance
/// properties (existence non-disclosure, ACL write-through, shared dataset).
///
/// Construction (re-)materializes the authorization view under the configured model
/// ([`SolidServerConfig::acp`]), so the server never starts on a stale or
/// differently-modelled view.
pub struct SolidMcpServer {
    store: PodStore,
    config: SolidServerConfig,
    max_request_bytes: Option<usize>,
    /// sq-cmjmr — the topics this session subscribed to plus the queue of
    /// content-free notifications awaiting [`SolidMcpServer::take_notifications`]. Bound
    /// to this server (⇒ to this one authenticated session), so a subscription can never
    /// outlive or escape its authorization context.
    subs: Subscriptions,
}

/// The pod `query` tool (session-scoped — distinct semantics from the base server's).
pub const POD_QUERY: ToolSpec = ToolSpec {
    name: "query",
    description: "Run a read-only SPARQL 1.1 SELECT or ASK query against the pod, \
                  restricted to the named graphs (documents) this session may read, and \
                  return SPARQL 1.1 Query Results JSON. One named graph per pod \
                  document; the standing DEFAULT graph is EMPTY — use GRAPH patterns, \
                  or opt into the authorized union for one query with FROM \
                  <http://www.w3.org/ns/solid/sparql#union-default-graph>. An \
                  unauthorized document contributes nothing and raises no error.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "sparql": {
                    "type": "string",
                    "description": "A SPARQL 1.1 SELECT or ASK query string."
                }
            },
            "required": ["sparql"],
            "additionalProperties": false
        })
    },
};

/// The `resource_get` tool: one pod document from the same dataset `query` evaluates.
pub const RESOURCE_GET: ToolSpec = ToolSpec {
    name: "resource_get",
    description: "Return the RDF representation of ONE pod resource (document), served \
                  from the same named-graph-per-document dataset the `query` tool \
                  evaluates over. Result: the resource content plus the media type it \
                  was served as — N-Triples by default, or Turtle when `accept` asks for \
                  it (same triples, different syntax). A resource this session cannot \
                  read is reported with the SAME error as a resource that does not exist.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "The resource IRI (the pod document's named-graph name)."
                },
                "accept": {
                    "type": "string",
                    "description": "Optional media type to serve: \
                                    \"application/n-triples\" (the default when omitted) \
                                    or \"text/turtle\". ONE media type, not an HTTP \
                                    Accept list; any other value is a tool error (no \
                                    silent coercion). Non-RDF (binary) representations \
                                    are out of scope — this pod stores RDF only."
                }
            },
            "required": ["url"],
            "additionalProperties": false
        })
    },
};

/// The `container_list` tool: `ldp:contains` members from stored containment data.
pub const CONTAINER_LIST: ToolSpec = ToolSpec {
    name: "container_list",
    description: "List the DIRECT members of one pod container (the semantics of \
                  ldp:contains), derived ONLY from the containment triples stored in the \
                  container's own document — never guessed from IRI paths. Each member \
                  carries a container flag. A container this session cannot read is \
                  reported with the SAME error as one that does not exist, and a member \
                  it cannot read is omitted from the listing.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "The container IRI (conventionally slash-terminated)."
                }
            },
            "required": ["url"],
            "additionalProperties": false
        })
    },
};

/// The pod `introspect` tool: the effective schema of the session's AUTHORIZED
/// documents only (never the whole pod). sq-8n6iv
pub const POD_INTROSPECT: ToolSpec = ToolSpec {
    name: "introspect",
    description: "Return the effective schema of the pod documents THIS SESSION MAY \
                  READ — classes (by instance count), predicates (by usage), namespace \
                  prefixes, and characteristic sets — mined from exactly the named \
                  graphs the `query` tool can see. A document this session cannot read \
                  contributes to no count, so the schema is not an aggregate view of the \
                  whole pod. Set `format` to \"text\" for a compact token-budgeted \
                  summary suitable for LLM grounding, or \"json\" (the default) for the \
                  full machine-readable structure.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "format": {
                    "type": "string",
                    "enum": ["json", "text"],
                    "description": "Output shape: \"json\" (full structure, default) or \
                                    \"text\" (compact prompt-ready summary)."
                },
                "budget_chars": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "For format=\"text\": approximate character budget for \
                                    the summary (default 4000)."
                }
            },
            "additionalProperties": false
        })
    },
};

/// The pod `shapes` tool: one class's data-grounded shape over the AUTHORIZED
/// documents only. sq-8n6iv
pub const POD_SHAPES: ToolSpec = ToolSpec {
    name: "shapes",
    description: "Given a class/type IRI, return the data-grounded shape of that class \
                  — which predicates its instances actually use, with coverage, observed \
                  datatypes, object-kind split, observed range, and the cardinalities the \
                  data supports — derived ONLY from the pod documents this session may \
                  read. Instances in unauthorized documents are invisible here exactly as \
                  they are to `query`, so a class only this session's unreadable \
                  documents use is reported as absent. No LLM is involved.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "class": {
                    "type": "string",
                    "description": "The full class IRI (e.g. \
                                    \"http://xmlns.com/foaf/0.1/Person\"). Call \
                                    `introspect` first to discover the classes the \
                                    authorized documents use."
                }
            },
            "required": ["class"],
            "additionalProperties": false
        })
    },
};

/// The pod `stats` tool: totals over the AUTHORIZED documents only. sq-8n6iv
pub const POD_STATS: ToolSpec = ToolSpec {
    name: "stats",
    description: "Return summary statistics — total triples, distinct subjects, typed \
                  entities, and the number of distinct classes / predicates / namespaces \
                  — computed over exactly the pod documents this session may read, not \
                  over the whole pod. Two sessions get different totals; a session with \
                  no grants gets zeros. Counts are over the RDF MERGE of those documents, \
                  so a triple asserted in two of them counts once.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        })
    },
};

/// The pod `update` tool (session-checked writes; gated like every mutating tool).
pub const POD_UPDATE: ToolSpec = ToolSpec {
    name: "update",
    description: "Apply a SPARQL 1.1 Update to the pod, enforcing this session's \
                  per-document WRITE authorization on every graph the update could \
                  touch (fail-closed: one unwritable target rejects the whole request \
                  before anything is applied; the default graph is never writable). \
                  Only available when the server was started with updates enabled.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "sparql": {
                    "type": "string",
                    "description": "A SPARQL 1.1 Update request string."
                }
            },
            "required": ["sparql"],
            "additionalProperties": false
        })
    },
};

/// The `resource_put` tool: create or replace one document (LDP PUT).
pub const RESOURCE_PUT: ToolSpec = ToolSpec {
    name: "resource_put",
    description: "Create or replace ONE pod resource's RDF representation (LDP PUT \
                  semantics): replacement atomically swaps the document's named graph; \
                  creation also links the document into its parent containers' \
                  ldp:contains listings. Writing an access-control document (.acl/.acr) \
                  routes through the authoritative write-through: the policy swap and \
                  the authorization-view rebuild succeed or roll back as one unit. \
                  Requires write access; only available when updates are enabled.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "The resource IRI to write, without a fragment. A new \
                                    resource must not differ only in its last slash from \
                                    an existing one."
                },
                "content": { "type": "string", "description": "The full new RDF body." },
                "content_type": {
                    "type": "string",
                    "description": "\"text/turtle\" or \"application/n-triples\" — RDF \
                                    sources only. Non-RDF (binary) resources are out of \
                                    scope: this pod is an RDF dataset with nowhere to \
                                    store bytes, so a binary body is refused, not stored."
                }
            },
            "required": ["url", "content", "content_type"],
            "additionalProperties": false
        })
    },
};

/// The `resource_delete` tool: delete one document (LDP DELETE).
pub const RESOURCE_DELETE: ToolSpec = ToolSpec {
    name: "resource_delete",
    description: "Delete ONE pod resource (LDP DELETE semantics): removes the \
                  document's named graph, its own access-control documents and its parent's \
                  ldp:contains link. Deleting a non-empty container or the \
                  root container is rejected. Deleting \
                  an access-control document (.acl/.acr) by itself routes through the \
                  authoritative write-through, so the removed rules stop granting \
                  immediately. Requires write access to the resource and to its parent \
                  container; only available when updates are enabled.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "The resource IRI to delete." }
            },
            "required": ["url"],
            "additionalProperties": false
        })
    },
};

/// The `container_create` tool: create one empty container.
pub const CONTAINER_CREATE: ToolSpec = ToolSpec {
    name: "container_create",
    description: "Create ONE empty pod container (typed ldp:BasicContainer) and link it \
                  into its parent containers' ldp:contains listings. The IRI must be \
                  slash-terminated. Creating an existing container is an error. Requires \
                  write access; only available when updates are enabled.",
    input_schema: || {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "The container IRI (must end in \"/\")." }
            },
            "required": ["url"],
            "additionalProperties": false
        })
    },
};

/// The tool names only reachable when [`SolidServerConfig::allow_update`] is on.
const MUTATING: [&str; 4] = [
    "update",
    "resource_put",
    "resource_delete",
    "container_create",
];

/// The existence-non-disclosure error (ERR-3): used **byte-identically** for a
/// resource that does not exist and for one this session may not read, so no
/// resource-addressed tool discloses existence to a session without read access.
pub fn not_found_error(url: &str) -> String {
    format!("resource not found: <{url}>")
}

/// The distinguishable write-denied error for a session that CAN read the target but
/// lacks the required write mode (the draft permits distinguishing this case).
fn write_denied_error(url: &str) -> String {
    format!("write access denied: <{url}>")
}

/// Map a `content_type` / `accept` value to the engine's RDF format name. Media-type
/// parameters (`; charset=…`) are ignored; only the RDF text formats a pod document
/// can round-trip are accepted.
fn rdf_format(content_type: &str) -> Option<&'static str> {
    let base = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "text/turtle" | "turtle" | "ttl" => Some("turtle"),
        "application/n-triples" | "ntriples" | "n-triples" | "nt" => Some("ntriples"),
        #[cfg(feature = "jsonld")]
        "application/ld+json" | "jsonld" | "json-ld" => Some("jsonld"), //
        _ => None,
    }
}

/// The media types `resource_put` will INGEST, for the refusal message. RDF sources only
/// — non-RDF (binary) bodies are scoped out, see the module docs. sq-wbsf5
#[cfg(not(feature = "jsonld"))]
const INGESTED_MEDIA_TYPES: &str = "text/turtle, application/n-triples";
#[cfg(feature = "jsonld")]
const INGESTED_MEDIA_TYPES: &str = "text/turtle, application/n-triples, application/ld+json";

/// The media types `resource_get` will SERVE, for the refusal message. Hand-kept in step
/// with the arms of `negotiate`; `negotiate_refuses_an_unservable_accept_naming_what_is_served`
/// asserts the refusal names both, so a representation added without updating this string
/// is caught by the tests rather than shipped as a wrong advertisement. sq-wbsf5
const SERVED_MEDIA_TYPES: &str = "application/n-triples, text/turtle";

/// The representation `resource_get` serves, chosen by [`negotiate`] from the caller's
/// `accept`. Both variants render the SAME triples from the SAME read path — the choice
/// is syntax only, never content. sq-wbsf5
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Representation {
    /// `application/n-triples` — the default when no `accept` is supplied.
    NTriples,
    /// `text/turtle`, written by `oxttl`'s `TurtleSerializer`.
    Turtle,
}

impl Representation {
    /// The media type this representation is reported as in the tool result.
    fn media_type(self) -> &'static str {
        match self {
            Representation::NTriples => "application/n-triples",
            Representation::Turtle => "text/turtle",
        }
    }
}

/// Content negotiation for `resource_get` (READ-2): resolve the caller's `accept` to
/// the representation to serve.
///
/// A **pure function of the `accept` value** — it never touches the store, so it cannot
/// become an existence oracle no matter where the caller runs it. Absent `accept` keeps
/// the v1 default (N-Triples). An unsupported value is refused with a message naming
/// exactly what IS served: no silent coercion to a syntax the caller did not ask for.
/// One media type only (`;`-parameters such as `q=` are ignored) — an HTTP-style
/// comma-separated `Accept` list matches nothing and is refused rather than guessed at.
fn negotiate(accept: Option<&str>) -> Result<Representation, String> {
    let Some(accept) = accept else {
        return Ok(Representation::NTriples);
    };
    match rdf_format(accept) {
        Some("ntriples") => Ok(Representation::NTriples),
        Some("turtle") => Ok(Representation::Turtle),
        // Includes `Some("jsonld")` under the `jsonld` feature: that parser is INGEST-only
        // (`resource_put`), there is no JSON-LD writer here, so serving it would be a lie.
        _ => Err(format!(
            "unsupported accept `{}`: this server serves {}",
            accept, SERVED_MEDIA_TYPES
        )),
    }
}

/// Prefixes registered on the Turtle writer so the vocabularies that dominate pod
/// documents compact to `prefix:local`. Purely cosmetic and purely additive: a
/// non-matching IRI simply renders in full, so the set can never make output wrong —
/// only more or less compact. Kept short and stable on purpose (there is no per-request
/// prefix input to negotiate against). sq-wbsf5
const TURTLE_PREFIXES: &[(&str, &str)] = &[
    ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("xsd", "http://www.w3.org/2001/XMLSchema#"),
    ("ldp", "http://www.w3.org/ns/ldp#"),
    ("acl", "http://www.w3.org/ns/auth/acl#"),
    ("acp", "http://www.w3.org/ns/solid/acp#"),
    ("solid", "http://www.w3.org/ns/solid/terms#"),
    ("foaf", "http://xmlns.com/foaf/0.1/"),
    ("dcterms", "http://purl.org/dc/terms/"),
    ("schema", "https://schema.org/"),
];

/// Serialize a document's triples as **Turtle** through `oxttl`'s `TurtleSerializer` —
/// the oxigraph writer, so the body is guaranteed well-formed Turtle rather than
/// hand-rolled — with [`TURTLE_PREFIXES`] registered for compaction.
///
/// Writing into an in-memory `Vec<u8>` cannot actually fail, but a serializer-internal
/// error is propagated as `Err` rather than swallowed: a truncated body reported as a
/// successful read would be exactly the kind of silent lie this surface must not tell.
fn triples_to_turtle(triples: &[Triple]) -> Result<String, String> {
    let mut ser = oxttl::TurtleSerializer::new();
    for (name, iri) in TURTLE_PREFIXES {
        // `with_prefix` fails only on a syntactically invalid namespace IRI; ours are
        // constants, so fall back to the un-prefixed writer rather than panic if a future
        // edit breaks one (less compaction, never wrong output).
        ser = ser
            .with_prefix(*name, *iri)
            .unwrap_or_else(|_| oxttl::TurtleSerializer::new());
    }
    let mut w = ser.for_writer(Vec::new());
    for t in triples {
        w.serialize_triple(t.as_ref())
            .map_err(|e| format!("Turtle serialization failed: {}", e))?;
    }
    let bytes = w
        .finish()
        .map_err(|e| format!("Turtle serialization failed: {}", e))?;
    String::from_utf8(bytes).map_err(|e| format!("Turtle serialization was not UTF-8: {}", e))
}

/// Whether `iri` names an access-control document by the `.acl`/`.acr` convention
/// (mirrors `sparq-solid`'s write-through targeting rule).
fn is_control_doc(iri: &str) -> bool {
    iri.ends_with(".acl") || iri.ends_with(".acr")
}

/// The resource an access-control document (see [`is_control_doc`]) governs.
fn governed_iri(control_doc: &str) -> &str {
    &control_doc[..control_doc.len() - 4] // strip ".acl"/".acr" (both len 4)
}

/// The parent container of `iri` under LDP slash semantics, or `None` at (or above)
/// the origin root: `https://h/a/b` → `https://h/a/`, `https://h/a/` → `https://h/`,
/// `https://h/` → `None`.
fn parent_iri(iri: &str) -> Option<String> {
    sparq_solid::parent_container(iri).map(str::to_owned)
}

/// Parse + validate a write-target IRI: syntactically an IRI and outside the reserved
/// `urn:sparq:` space.
fn valid_target(url: &str, budget: sparq_solid::AuthBudget) -> Result<NamedNode, String> {
    let name = valid_target_name(url)?;
    // Control documents are excluded from the materializer's resource enumeration.
    if !is_control_doc(url) {
        budget
            .validate_resource_iri(url)
            .map_err(|e| format!("invalid target <{url}>: {e}; write refused"))?;
    }
    Ok(name)
}

fn valid_target_name(url: &str) -> Result<NamedNode, String> {
    if url.starts_with(RESERVED_PREFIX) {
        return Err(format!(
            "invalid target <{url}>: the `{RESERVED_PREFIX}` graph space is reserved"
        ));
    }
    NamedNode::new(url).map_err(|e| format!("invalid resource IRI <{url}>: {e}"))
}

/// Extract the required string `uri` of a `resources/*` request, or the JSON-RPC
/// invalid-params error naming the method. sq-cmjmr
fn resource_uri_param<'a>(params: &'a Value, method: &str) -> Result<&'a str, RpcError> {
    params.get("uri").and_then(Value::as_str).ok_or_else(|| {
        RpcError::new(
            INVALID_PARAMS,
            format!("{} requires a string `uri`", method),
        )
    })
}

/// Pretty-print a JSON tool result.
fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

/// One recorded containment-link addition (for rollback): the parent graph's name and
/// the `(parent, ldp:contains, child)` triple inserted into it.
type AddedLink = (Term, [Term; 3]);

impl SolidMcpServer {
    /// Build a read-only pod server over `store` with the default
    /// [`SolidServerConfig`] (anonymous session, WAC, writes disabled), materializing
    /// the WAC authorization view.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the initial materialization fails (e.g. an ACL names a
    /// reserved-encoding principal); no server is built on an unevaluable policy.
    pub fn new(store: PodStore) -> Result<Self, String> {
        Self::with_config(store, SolidServerConfig::default())
    }

    /// Set the pre-parse JSON-RPC byte cap; `None` disables it.
    /// New servers use the same default as the core MCP server.
    pub fn set_max_request_bytes(&mut self, max: Option<usize>) {
        self.max_request_bytes = max;
    }

    /// Build a pod server over `store` with an explicit [`SolidServerConfig`],
    /// (re-)materializing the authorization view under the configured model so the
    /// served view is never stale and always matches [`SolidServerConfig::acp`].
    ///
    /// Directory-backed input retains its durable storage. SPARQL updates are journaled;
    /// resource put/delete and container creation refuse directory-backed stores because
    /// their slot replacement and rollback require an in-memory dataset.
    ///
    /// # Errors
    ///
    /// Returns `Err` if that materialization fails, or if an ACP configuration names an
    /// agent without its client and issuer. ACP rules can exclude a named client or issuer
    /// (`acp:noneOf`, `acp:deny`), which applies only to a session that states it.
    pub fn with_config(store: PodStore, config: SolidServerConfig) -> Result<Self, String> {
        let stated = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.trim().is_empty());
        if config.acp
            && config.agent.is_some()
            && !(stated(&config.client) && stated(&config.issuer))
        {
            return Err(
                "an ACP server with an `agent` needs its `client` and `issuer` too: rules that \
                 exclude a client or issuer cannot be applied to a session that does not state it"
                    .to_string(),
            );
        }
        let mut server = SolidMcpServer {
            store,
            config,
            max_request_bytes: Some(crate::server::DEFAULT_MAX_REQUEST_BYTES),
            subs: Subscriptions::default(),
        };
        server.rematerialize()?;
        Ok(server)
    }

    /// Whether the mutating tools are exposed (mirrors
    /// [`SolidServerConfig::allow_update`]).
    pub fn allow_update(&self) -> bool {
        self.config.allow_update
    }

    /// Read-only borrow of the served pod store (for embedders / tests).
    pub fn store(&self) -> &PodStore {
        &self.store
    }

    /// Consume the server, returning the pod store it served (for embedders / tests).
    pub fn into_store(self) -> PodStore {
        self.store
    }

    /// Handle one raw JSON-RPC message — the pod twin of
    /// [`crate::McpServer::handle_message`], sharing the very same framing core
    /// (`Some(response)` for a request, `None` for a notification, and top-level
    /// JSON-RPC batch arrays accepted per JSON-RPC 2.0 §6). An oversized message
    /// returns `INVALID_REQUEST` before parsing, even for a notification.
    pub fn handle_message(&mut self, raw: &str) -> Option<String> {
        if let Some(max) = self.max_request_bytes {
            if raw.len() > max {
                return Some(crate::server::oversized(max));
            }
        }
        handle_raw(raw, |req| self.dispatch(req))
    }

    /// The session this server is bound to (borrowing the config's owned strings).
    fn session(&self) -> Session<'_> {
        Session {
            agent: self.config.agent.as_deref(),
            client: self.config.client.as_deref(),
            issuer: self.config.issuer.as_deref(),
            now: self.config.now.as_deref(),
        }
    }

    /// The per-call query budget (same defaults as the base server).
    fn budget(&self) -> QueryBudget {
        let mut b = QueryBudget::unlimited();
        if let Some(d) = crate::server::timeout_duration(
            self.config.query_timeout_secs,
            self.config.query_timeout_ms,
        ) {
            b.deadline = Some(std::time::Instant::now() + d);
        }
        b.max_rows = self.config.max_rows;
        b
    }

    /// Fail-closed point decision: may this session do `mode` on `url`?
    fn allowed(&self, url: &str, mode: Mode) -> bool {
        self.store.decide(&self.session(), url, mode).allow
    }

    /// Rebuild the authorization view after this call changed the store's graphs since
    /// `before`: the store's provenance follows the change (see
    /// [`PodStore::rematerialize_after_edit`]), with the session agent recorded as the creator
    /// of each resource in `created` — the document this call wrote, or the container it was
    /// asked to create — that has no `.acr` of its own stored already. A container the call
    /// brings into being only by linking containment above what it created is not one of them,
    /// so no write makes its writer the creator of a container above it. On error nothing of
    /// the view or provenance changed, and the caller restores the graphs.
    fn rematerialize_after(
        &mut self,
        before: &StoredGraphs,
        created: &[&str],
    ) -> Result<(), String> {
        let agent = self.config.agent.clone();
        self.store
            .rematerialize_after_edit(before, agent.as_deref(), created, self.config.acp)
            .map(|_| ())
    }

    /// Supply the store's trusted ACP context again and rebuild the ACP view from it.
    ///
    /// The creator/owner facts and the verified-credential holdings an ACP view is built from
    /// are asserted by the embedder, never read from pod content. The store refuses to rebuild
    /// from facts that may no longer describe the stored graphs — after a change that failed
    /// part way — and an ACP pod then denies everything until the context is supplied again;
    /// this is how an embedder supplies it. Passing a default [`AccessProvenance`] and
    /// [`VerifiedCredentials`] rebuilds the view with no creator, owner or credential facts at
    /// all, which is the conservative choice when the embedder cannot restate them.
    ///
    /// The configured model must be ACP ([`SolidServerConfig::acp`]); under WAC the view holds
    /// no such context and there is nothing to supply.
    ///
    /// # Trusted embedder only
    ///
    /// This takes the facts at their word, as the store's own `materialize_acp_*` entry points
    /// do: what it is given becomes the creator, owner and credential facts the view grants by.
    /// It is for the embedder that owns this server, and it is the CALLER'S responsibility to
    /// pass the context of THIS server's pod — nothing here ties a context to a store, so a
    /// context restated for one pod and handed to another is installed as given. Do not reach
    /// it from a request, a tool argument or pod content.
    ///
    /// # Errors
    ///
    /// As [`PodStore::materialize_acp_with_credentials`], or when the server is configured for
    /// WAC. On error the view in force is unchanged.
    pub fn supply_acp_context(
        &mut self,
        provenance: &AccessProvenance,
        credentials: &VerifiedCredentials,
    ) -> Result<(), String> {
        if !self.config.acp {
            return Err(
                "supply_acp_context needs an ACP server (`acp: true`): a WAC view holds no \
                 trusted ACP context"
                    .to_string(),
            );
        }
        self.store
            .materialize_acp_with_credentials(provenance, credentials)
            .map(|_| ())
    }

    /// (Re-)materialize the authorization view under the configured model.
    fn rematerialize(&mut self) -> Result<(), String> {
        if self.config.acp {
            self.store.materialize_acp().map(|_| ())
        } else {
            self.store.materialize_wac().map(|_| ())
        }
    }

    /// The advertised tool list: read tools always; mutating tools only when enabled.
    pub fn advertised(&self) -> Vec<&'static ToolSpec> {
        let mut tools: Vec<&'static ToolSpec> = vec![
            &POD_QUERY,
            &RESOURCE_GET,
            &CONTAINER_LIST,
            &POD_INTROSPECT,
            &POD_SHAPES,
            &POD_STATS,
        ];
        if self.allow_update() {
            tools.extend([
                &POD_UPDATE,
                &RESOURCE_PUT,
                &RESOURCE_DELETE,
                &CONTAINER_CREATE,
            ]);
        }
        tools
    }

    /// Route a request to its method handler (same protocol surface as the base
    /// server: `initialize`, `ping`, `tools/list`, `tools/call`).
    fn dispatch(&mut self, req: &Request) -> Result<Value, RpcError> {
        match req.method.as_str() {
            "initialize" => Ok(json!({
                "protocolVersion": crate::server::negotiate_protocol_version(&req.params),
                // sq-cmjmr: `resources` with `subscribe: true` — pod
                // documents are MCP resources and a client may subscribe to one.
                // `listChanged` stays FALSE: this server never pushes an unsolicited
                // list-changed notification, and declaring a capability it does not
                // implement would be an overclaim.
                "capabilities": {
                    "tools": {},
                    "resources": { "subscribe": true, "listChanged": false },
                },
                "serverInfo": {
                    "name": self.config.server_name,
                    "version": env!("CARGO_PKG_VERSION"),
                }
            })),
            "notifications/initialized" | "initialized" => Ok(Value::Null),
            "ping" => Ok(json!({})),
            "tools/list" => {
                let listing = |t: &&ToolSpec| t.listing(!MUTATING.contains(&t.name));
                let tools: Vec<Value> = self.advertised().iter().map(listing).collect();
                Ok(json!({ "tools": tools }))
            }
            "tools/call" => self.tools_call(&req.params),
            "resources/list" => Ok(self.resources_list()),
            "resources/read" => self.resources_read(&req.params),
            "resources/subscribe" => self.resources_subscribe(&req.params),
            "resources/unsubscribe" => self.resources_unsubscribe(&req.params),
            other => Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!("method not found: {other}"),
            )),
        }
    }

    /// Handle a `tools/call`: gate the mutating tools, run, wrap as `CallToolResult`.
    fn tools_call(&mut self, params: &Value) -> Result<Value, RpcError> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(INVALID_PARAMS, "tools/call requires a string `name`"))?;
        let mutating = MUTATING.contains(&name);

        // Reject every mutating tool up front when writes are disabled — before any
        // argument is even parsed (the same fail-closed shape as the base server).
        if mutating && !self.allow_update() {
            return Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!(
                    "tool `{name}` is not available: this server is read-only \
                     (start it with updates enabled to allow writes)"
                ),
            ));
        }

        let args = match crate::tools::call_arguments(&self.advertised(), params) {
            Ok(args) => args,
            Err(message) => return Ok(tool_text_result(message, true)),
        };

        // sq-cmjmr: snapshot every subscribed topic BEFORE a mutating tool
        // runs, so the change it causes is detected uniformly — including the SPARQL
        // `update` tool, which does not report which documents it touched. Costs nothing
        // when nothing is subscribed. The read-authorization snapshot is taken at the same
        // instant: a topic the mutation DELETES no longer has a policy afterwards, so its
        // pre-mutation readability is the only honest record of whether this session was
        // still allowed to learn about it (see `queue_topic_changes`).
        let (before, readable_before) = if mutating {
            (self.digest_subscribed(), self.readable_subscribed())
        } else {
            (BTreeMap::new(), BTreeSet::new())
        };

        let result = match name {
            "query" => self.tool_query(&args),
            "resource_get" => self.tool_resource_get(&args),
            "container_list" => self.tool_container_list(&args),
            "introspect" => self.tool_introspect(&args),
            "shapes" => self.tool_shapes(&args),
            "stats" => self.tool_stats(),
            "update" => self.tool_update(&args),
            "resource_put" => self.tool_resource_put(&args),
            "resource_delete" => self.tool_resource_delete(&args),
            "container_create" => self.tool_container_create(&args),
            other => {
                return Err(RpcError::new(
                    METHOD_NOT_FOUND,
                    format!("unknown tool: {other}"),
                ))
            }
        };

        if mutating {
            // A tool that failed (or that rolled back) leaves every digest equal, so this
            // emits nothing — no bespoke per-tool success plumbing needed.
            self.queue_topic_changes(&before, &readable_before);
        }

        match result {
            Ok(text) => Ok(tool_text_result(text, false)),
            Err(msg) => Ok(tool_text_result(msg, true)),
        }
    }

    /// `query`: session-scoped SELECT/ASK through the zero-copy dataset view, with the
    /// spec-conformant empty-default-graph / union-opt-in rewrite and the configured
    /// budget. Authorization never errors: unauthorized graphs are invisible.
    fn tool_query(&self, args: &Value) -> Result<String, String> {
        let sparql = arg_str(args, "sparql")?;
        self.store.query_json_as_with_budget(&self.session(), Mode::Read, sparql, &self.budget())
    }

    /// Borrow the named graph stored under `url`, if any.
    fn find_doc(&self, url: &str) -> Option<&Graph> {
        let name = NamedNode::new(url).ok()?;
        let term = Term::NamedNode(name);
        self.store.graph().named_graph(&term)
    }

    /// The index of the named-graph slot for `term`, if present.
    fn slot_index(&self, term: &Term) -> Option<usize> {
        self.store.graph().named_graph_index(term)
    }

    /// `resource_get`: serve one document from the shared dataset (READ-4), with
    /// existence non-disclosure (ERR-3).
    fn tool_resource_get(&self, args: &Value) -> Result<String, String> {
        let url = arg_str(args, "url")?;
        NamedNode::new(url).map_err(|e| format!("invalid resource IRI <{url}>: {e}"))?;
        // Negotiate BEFORE the read gate: the choice depends only on `accept`, so an
        // unsupported media type answers identically whether or not the resource exists.
        let representation = negotiate(args.get("accept").and_then(Value::as_str))?;
        let content = self.document_as(url, representation)?;
        Ok(pretty(&json!({
            "url": url,
            "content_type": representation.media_type(),
            "content": content,
        })))
    }

    /// One pod document rendered in the negotiated `representation`, behind the read gate.
    /// Both syntaxes come from the SAME `document_triples` call, so negotiation can only
    /// change the spelling, never the content. sq-wbsf5
    fn document_as(&self, url: &str, representation: Representation) -> Result<String, String> {
        let triples = self.document_triples(url)?;
        match representation {
            Representation::NTriples => Ok(sparq_engine::triples_to_ntriples(&triples)),
            Representation::Turtle => triples_to_turtle(&triples),
        }
    }

    /// The N-Triples representation of one pod document — what the `resources/read`
    /// RESOURCE surface serves (MCP has no per-request `accept`, so it is not negotiable
    /// there). It is the SAME rendering of the SAME triples the `resource_get` TOOL
    /// serves by default, so the two surfaces cannot disagree (READ-4, NOTIFY-1).
    fn document_ntriples(&self, url: &str) -> Result<String, String> {
        self.document_as(url, Representation::NTriples)
    }

    /// The triples of one pod document — THE read gate every representation passes
    /// through, under the configured budget.
    ///
    /// NON-DISCLOSURE (ERR-3): unauthorized-read and nonexistent produce the SAME
    /// error, so no surface built on this reveals that a resource exists.
    fn document_triples(&self, url: &str) -> Result<Vec<Triple>, String> {
        if !self.allowed(url, Mode::Read) {
            return Err(not_found_error(url));
        }
        let Some(doc) = self.find_doc(url) else {
            return Err(not_found_error(url));
        };
        sparq_engine::construct_with_budget(
            doc,
            "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            &self.budget(),
        )
    }

    /// `container_list`: direct `ldp:contains` members from the container's OWN stored
    /// graph — data-derived, never IRI-path guessing (READ-3).
    ///
    /// A member is listed only when `resource_get` would serve it (READ-3, gh #5287): the
    /// session may read it AND it is a stored document. The second half matters because
    /// the authorization view also grants inherited modes to STRUCTURAL container
    /// prefixes that have no document of their own; listing such a prefix would reveal
    /// that something exists beneath it while `resource_get` reports it absent. A
    /// dangling `ldp:contains` link is omitted for the same reason.
    ///
    /// The read decision is the point decision [`PodStore::decide`] makes (a governing
    /// ACL exists and the resource is in the session's materialized Read set), evaluated
    /// against the session's cached Read set plus one scan of the stored graph names, so
    /// filtering costs no whole-origin sweep per member. It runs under the same deadline
    /// as the containment query.
    ///
    /// Scope: this filters the LISTING only. `query`, `resource_get` and `resources/read`
    /// still return a readable container's own `ldp:contains` triples verbatim, so member
    /// NAMES in a readable container are not confidential pod-wide.
    fn tool_container_list(&self, args: &Value) -> Result<String, String> {
        let url = arg_str(args, "url")?;
        NamedNode::new(url).map_err(|e| format!("invalid container IRI <{url}>: {e}"))?;
        if !self.allowed(url, Mode::Read) {
            return Err(not_found_error(url));
        }
        let Some(doc) = self.find_doc(url) else {
            return Err(not_found_error(url));
        };
        let budget = self.budget();
        let q = format!("SELECT ?m WHERE {{ <{url}> <{LDP_CONTAINS}> ?m }}");
        let res = sparq_engine::query_with_budget(doc, &q, &budget)?;
        let readable = self.store.accessible_set(&self.session(), Mode::Read);
        let timed_out = || {
            budget
                .deadline
                .is_some_and(|d| std::time::Instant::now() >= d)
        };
        // Pass 1: members the session may read (point-decision semantics).
        let mut candidates: BTreeSet<&str> = BTreeSet::new();
        for row in &res.rows {
            if timed_out() {
                return Err("query budget exceeded (timeout)".to_owned());
            }
            if let Some(Some(term @ Term::NamedNode(m))) = row.first() {
                if readable.contains(term) && self.store.resolve_acl(m.as_str()).is_some() {
                    candidates.insert(m.as_str());
                }
            }
        }
        // Pass 2: keep only those that are stored documents (one scan of the graph names).
        let mut members: Vec<Value> = Vec::with_capacity(candidates.len());
        if !candidates.is_empty() {
            for (name, _) in self.store.graph().named() {
                if let Term::NamedNode(m) = name {
                    if candidates.contains(m.as_str()) {
                        members.push(json!({
                            "url": m.as_str(),
                            "container": m.as_str().ends_with('/'),
                        }));
                    }
                }
            }
            if timed_out() {
                return Err("query budget exceeded (timeout)".to_owned());
            }
        }
        members.sort_by(|a, b| a["url"].as_str().cmp(&b["url"].as_str()));
        Ok(pretty(&json!({ "url": url, "members": members })))
    }

    // ───────── session-scoped aggregates (schema / statistics), sq-8n6iv ─────────

    /// The session's authorized data as ONE standalone graph — the single input every
    /// aggregate tool below is derived from.
    ///
    /// It is built by CONSTRUCTing `GRAPH ?g { ?s ?p ?o }` **through the same
    /// [`DatasetView`](sparq_engine::DatasetView) the `query` tool evaluates under**
    /// ([`PodStore::view_for`]), so the set of documents it can possibly contain is
    /// exactly the set `query` can read: a document this session may not read is not
    /// enumerated by `GRAPH ?g` at all, and therefore contributes to no count. That
    /// shared view is the whole point — an aggregate derived from `store.graph()` directly
    /// would be a whole-pod summary handed to one principal, which in a multi-principal
    /// deployment leaks the shape (and the size) of documents it cannot open.
    ///
    /// The projection is a COPY (the authorized sub-graphs each own a private
    /// dictionary, so there is no zero-copy union to introspect over) and is rebuilt per
    /// call rather than cached, because a mutating tool or an `.acl` write can change
    /// either the data or the authorized set between calls and a stale schema would be a
    /// silent lie. Cost is linear in authorized data — the same order as the
    /// `Introspection::build` it feeds.
    ///
    /// It runs under the configured [budget](Self::budget), whose `max_rows` **refuses
    /// rather than truncates**, so an over-budget pod yields an error, never a quietly
    /// undercounted schema.
    fn authorized_projection(&self) -> Result<Graph, String> {
        let view = self.store.view_for(&self.session(), Mode::Read);
        let budget = self.budget();
        let triples = sparq_engine::with_view(&view, || {
            sparq_engine::construct_with_budget(
                view.base,
                "CONSTRUCT { ?s ?p ?o } WHERE { GRAPH ?g { ?s ?p ?o } }",
                &budget,
            )
        })?;
        Graph::load_str(&sparq_engine::triples_to_ntriples(&triples), "ntriples")
            .map_err(|e| format!("authorized projection did not round-trip: {}", e))
    }

    /// The mined schema of [the authorized projection](Self::authorized_projection).
    fn introspection(&self) -> Result<Introspection, String> {
        Ok(Introspection::build(&self.authorized_projection()?))
    }

    /// `introspect`: the effective schema of the documents THIS session may read, as
    /// JSON (default) or a token-budgeted text summary.
    fn tool_introspect(&self, args: &Value) -> Result<String, String> {
        let format = args.get("format").and_then(Value::as_str).unwrap_or("json");
        let ix = self.introspection()?;
        match format {
            "json" => Ok(ix.to_json()),
            "text" => Ok(ix.to_text_summary(arg_count(args, "budget_chars", 4000))),
            other => Err(format!(
                "unknown format `{}` (expected \"json\" or \"text\")",
                other
            )),
        }
    }

    /// `shapes`: one class's data-grounded shape, mined from the authorized projection
    /// only — the same miner the base server uses, over a session-scoped graph.
    fn tool_shapes(&self, args: &Value) -> Result<String, String> {
        let class_iri = arg_str(args, "class")?;
        let shape = crate::shapes::class_shape(&self.authorized_projection()?, class_iri)?;
        Ok(pretty(&shape))
    }

    /// `stats`: dataset totals over the authorized projection. A session with no read
    /// grants gets zeros — the fail-closed answer, not the pod's totals.
    ///
    /// `triples` is the size of the projection, i.e. of the RDF **merge** of the readable
    /// documents: a triple asserted in two of them is one triple here, not two. That is
    /// the number every other figure in this object is consistent with, which is why it is
    /// reported rather than the sum of the per-document sizes.
    fn tool_stats(&self) -> Result<String, String> {
        let projection = self.authorized_projection()?;
        let ix = Introspection::build(&projection);
        Ok(pretty(&json!({
            "triples": projection.len(),
            "distinct_subjects": ix.subjects,
            "typed_entities": ix.entities,
            "classes": ix.classes.len(),
            "predicates": ix.predicates.len(),
            "namespaces": ix.vocabularies.distinct,
        })))
    }

    // ───────── the MCP `resources` surface + notifications (the `Notify` class) ─────────

    /// Drain every notification queued since the last call, each a complete JSON-RPC
    /// notification message (`notifications/resources/updated`) ready to write to the
    /// transport verbatim.
    ///
    /// Delivery is PULL-based because this crate's dispatch core owns no transport: call
    /// this after each [`SolidMcpServer::handle_message`] and write whatever it returns
    /// alongside the response. Each message carries only the topic IRI and the
    /// ActivityStreams 2.0 activity type — the payload is content-free by construction
    /// (NOTIFY-4). Only topics that passed the read check at delivery time appear.
    /// sq-cmjmr
    pub fn take_notifications(&mut self) -> Vec<String> {
        self.drop_unreadable_notifications();
        self.subs.take()
    }

    /// Keep the queued notifications whose topic this session may read now, by the same
    /// check that admitted them to the queue. Run on each drain and after each mutation: a
    /// later change, such as the topic's deletion, can leave a different policy to ask.
    fn drop_unreadable_notifications(&mut self) {
        let mut pending = std::mem::take(&mut self.subs.pending);
        pending.retain(|(topic, _)| self.allowed(&self.auth_anchor(topic), Mode::Read));
        self.subs.pending = pending;
    }

    /// The topic IRIs this session currently subscribes to, sorted (for embedders and
    /// tests). sq-cmjmr
    pub fn subscribed_topics(&self) -> Vec<String> {
        self.subs.topics()
    }

    /// Digest every subscribed topic that currently exists. Topics absent from the map
    /// do not exist right now — [`classify`] turns an absent→present transition into
    /// `Create` and present→absent into `Delete`.
    fn digest_subscribed(&self) -> BTreeMap<String, TopicDigest> {
        let mut digests = BTreeMap::new();
        if self.subs.is_empty() {
            return digests;
        }
        for topic in self.subs.topics() {
            if let Some(doc) = self.find_doc(&topic) {
                digests.insert(topic, TopicDigest::of(doc));
            }
        }
        digests
    }

    /// The subscribed topics this session may read RIGHT NOW, checked against each topic
    /// ITSELF (never an ancestor). Snapshotted alongside [`Self::digest_subscribed`] so a
    /// `Delete` delivery can be held to the topic's own pre-deletion policy — the policy
    /// that vanishes with the resource. sq-cmjmr
    fn readable_subscribed(&self) -> BTreeSet<String> {
        let mut readable = BTreeSet::new();
        if self.subs.is_empty() {
            return readable;
        }
        for topic in self.subs.topics() {
            if self.allowed(&topic, Mode::Read) {
                readable.insert(topic);
            }
        }
        readable
    }

    /// Compare the current topic digests against `before` and queue one notification per
    /// changed topic — after RE-CHECKING read access against the post-mutation
    /// authorization view.
    ///
    /// A session whose read access was revoked (possibly by this very write, e.g. an
    /// `.acl` replacement) is dropped SILENTLY: no notification, no error, no "you were
    /// unsubscribed" message. Telling it would itself disclose that a resource it may no
    /// longer read had changed (NOTIFY-5). The subscription survives, so restoring
    /// access resumes deliveries.
    ///
    /// The check runs at the topic's [authorization anchor](Self::auth_anchor), which is
    /// the topic itself whenever the topic still exists. That matters for a `Delete`: a
    /// just-deleted resource has no policy of its own left to evaluate, so a literal
    /// check against it would fail closed and make deletion permanently unnotifiable.
    /// The anchor — the nearest existing ancestor container, the same rule that
    /// authorizes creating and deleting that IRI — is the policy that governs it.
    ///
    /// The ancestor fallback must not RE-GRANT what a resource-specific policy took away.
    /// A session whose read access to the topic itself had been revoked (by an ACL on the
    /// topic) can typically still read the parent container, so anchoring a `Delete` at
    /// the parent alone would deliver — disclosing the deletion of a resource the session
    /// was no longer allowed to read. So a `Delete` needs BOTH: the topic was readable
    /// immediately BEFORE the mutation (`readable_before`, from
    /// [`Self::readable_subscribed`] — the topic's own vanished policy), AND the surviving
    /// governing policy at the anchor still permits disclosure.
    fn queue_topic_changes(
        &mut self,
        before: &BTreeMap<String, TopicDigest>,
        readable_before: &BTreeSet<String>,
    ) {
        self.drop_unreadable_notifications();
        if self.subs.is_empty() {
            return;
        }
        let after = self.digest_subscribed();
        for topic in self.subs.topics() {
            let Some(activity) = classify(before.get(&topic), after.get(&topic)) else {
                continue;
            };
            // A deleted topic's OWN pre-deletion policy still has to have allowed the
            // read: the anchor stands in for a missing policy, never for a revoked one.
            if activity == ActivityType::Delete && !readable_before.contains(&topic) {
                continue;
            }
            // DELIVERY-TIME authorization — the second of the two checks (NOTIFY-5).
            if !self.allowed(&self.auth_anchor(&topic), Mode::Read) {
                continue;
            }
            self.subs.enqueue(&topic, activity);
        }
    }

    /// `resources/list`: the pod documents THIS session may read, as MCP resources whose
    /// `uri` IS the resource IRI. A document the session cannot read is simply absent —
    /// the listing never errors and never hints that something was filtered.
    fn resources_list(&self) -> Value {
        let mut resources: Vec<Value> = Vec::new();
        for (name, _) in self.store.graph().named() {
            let Term::NamedNode(node) = name else {
                continue;
            };
            let uri = node.as_str();
            // The reserved space holds the materialized auth view, not pod content.
            if uri.starts_with(RESERVED_PREFIX) || !self.allowed(uri, Mode::Read) {
                continue;
            }
            resources.push(json!({
                "uri": uri,
                // The IRI is the name: deriving a prettier label would be guessing, and
                // the pod is the only authority on what a document is called.
                "name": uri,
                "mimeType": "application/n-triples",
            }));
        }
        resources.sort_by(|a, b| a["uri"].as_str().cmp(&b["uri"].as_str()));
        json!({ "resources": resources })
    }

    /// `resources/read`: the same representation the `resource_get` tool serves, in the
    /// MCP `contents` shape. Unreadable and nonexistent are the same error (ERR-3).
    fn resources_read(&self, params: &Value) -> Result<Value, RpcError> {
        let uri = resource_uri_param(params, "resources/read")?;
        let text = self
            .document_ntriples(uri)
            .map_err(|message| RpcError::new(RESOURCE_NOT_FOUND, message))?;
        Ok(json!({
            "contents": [ {
                "uri": uri,
                "mimeType": "application/n-triples",
                "text": text,
            } ]
        }))
    }

    /// `resources/subscribe`: bind an MCP subscription to a Solid Notifications
    /// subscription on `uri` as the topic.
    ///
    /// SUBSCRIBE-TIME authorization (the first of the two checks, NOTIFY-5): a session
    /// that cannot read the topic gets the existence-non-disclosure not-found error, so
    /// subscribing cannot be used to probe which resources exist. v1 additionally
    /// requires the topic to exist NOW — the fail-closed reading, since a decision on an
    /// absent resource has no policy to evaluate.
    fn resources_subscribe(&mut self, params: &Value) -> Result<Value, RpcError> {
        let uri = resource_uri_param(params, "resources/subscribe")?;
        NamedNode::new(uri).map_err(|e| {
            RpcError::new(
                INVALID_PARAMS,
                format!("invalid resource IRI <{}>: {}", uri, e),
            )
        })?;
        if uri.starts_with(RESERVED_PREFIX)
            || !self.allowed(uri, Mode::Read)
            || self.find_doc(uri).is_none()
        {
            return Err(RpcError::new(RESOURCE_NOT_FOUND, not_found_error(uri)));
        }
        self.subs.subscribe(uri);
        Ok(json!({}))
    }

    /// `resources/unsubscribe`: drop the subscription. Idempotent and uniform — an
    /// unknown topic gets the SAME empty result as a known one, so an unsubscribe never
    /// discloses what this session was watching (or whether the topic exists).
    fn resources_unsubscribe(&mut self, params: &Value) -> Result<Value, RpcError> {
        let uri = resource_uri_param(params, "resources/unsubscribe")?;
        self.subs.unsubscribe(uri);
        Ok(json!({}))
    }

    /// `update`: session-checked SPARQL Update (`PodStore::update_as_with_budget` — every
    /// touched graph needs this session's write permission, fail-closed) under the SAME
    /// per-call [budget](Self::budget) the read tools enforce, so a tool-issued update's
    /// SPARQL *evaluation* is bounded exactly as a tool-issued query is (LIMIT-1).
    /// sq-yhlf0.
    ///
    /// The budget bounds the one place an update evaluates SPARQL, its
    /// `DELETE`/`INSERT … WHERE`. It
    /// does NOT make the whole call bounded — see the module-level *Honest v1 limits*: only
    /// the inline `INSERT`/`DELETE DATA` forms are bounded by the accepted request size,
    /// `CLEAR`/`DROP` cost whatever the session may write, and `LOAD` is refused unless the
    /// embedder installs an allowlisted base.
    fn tool_update(&mut self, args: &Value) -> Result<String, String> {
        let sparql = arg_str(args, "sparql")?.to_string();
        let config = self.config.clone();
        let session = Session {
            agent: config.agent.as_deref(),
            client: config.client.as_deref(),
            issuer: config.issuer.as_deref(),
            now: config.now.as_deref(),
        };
        let budget = self.budget();
        if self.config.acp {
            self.store
                .update_as_acp_with_budget(&session, &sparql, &budget)?;
        } else {
            self.store
                .update_as_with_budget(&session, &sparql, &budget)?;
        }
        Ok("ok".to_string())
    }

    /// The authorization anchor for `url`: `url` itself when it is a resource of the store's
    /// authorization view (a stored document, or a container with something stored below it —
    /// those carry materialized grants), else the NEAREST ancestor container that is one —
    /// the Solid creation rule: a `PUT` to a nonexistent resource is authorized by
    /// the closest existing parent container's policy. When no ancestor is known the
    /// url itself is returned and the decision fails closed (`NoAcl`).
    ///
    /// "Known" is the store's own resource enumeration ([`PodStore::holds_resource`]) — which
    /// uses the one container traversal the view uses — plus a name whose OWN access-control
    /// document is stored, since that document governs it and is what a decision about it
    /// rests on. Neither takes a container to exist because some graph merely shares its name
    /// as a textual prefix: a container known only by the access-control document of a
    /// resource BELOW it that does not exist is not an anchor, and the write is judged at the
    /// nearest name that is.
    fn auth_anchor(&self, url: &str) -> String {
        let known = |iri: &str| {
            if self.store.holds_resource(iri) {
                return true;
            }
            let (acl, acr) = (format!("{iri}.acl"), format!("{iri}.acr"));
            self.slot_index(&Term::NamedNode(NamedNode::new_unchecked(acl))).is_some()
                || self.slot_index(&Term::NamedNode(NamedNode::new_unchecked(acr))).is_some()
        };
        if known(url) {
            return url.to_string();
        }
        let mut cur = url.to_string();
        while let Some(p) = parent_iri(&cur) {
            if known(&p) {
                return p;
            }
            cur = p;
        }
        url.to_string()
    }

    /// The uniform read/write gate for a mutating resource tool, evaluated at the
    /// target's [authorization anchor](Self::auth_anchor): both read and `write_mode`
    /// there, or a refusal. The refusal is the distinguishable denied error only for a
    /// target `resource_get` would serve this session, and otherwise the non-disclosure
    /// not-found error, whatever the anchor grants.
    fn gate_write(&self, url: &str, write_mode: Mode) -> Result<(), String> {
        let anchor = self.auth_anchor(url);
        if self.allowed(&anchor, Mode::Read) && self.allowed(&anchor, write_mode) {
            return Ok(());
        }
        if self.allowed(url, Mode::Read) && self.find_doc(url).is_some() {
            return Err(write_denied_error(url));
        }
        Err(not_found_error(url))
    }

    /// Refuse a name that no new resource can have. A URL with a fragment names a part of a
    /// document, and one with `.` or `..` segments is another spelling of a shorter URL. Two
    /// URLs that differ only in their last slash cannot both name a resource (Solid Protocol,
    /// URI Slash Semantics), which also holds for the containers that the creation would add.
    fn check_new_name(&self, url: &str) -> Result<(), String> {
        if url.contains('#') {
            return Err(format!("<{url}> cannot be created: it has a fragment"));
        }
        let path = url.split('?').next().unwrap_or(url);
        let is_dots = |segment: &str| {
            let segment = segment.to_ascii_lowercase().replace("%2e", ".");
            segment == "." || segment == ".."
        };
        if path.split('/').any(is_dots) {
            return Err(format!(
                "<{url}> cannot be created: it has a `.` or `..` segment"
            ));
        }
        let mut name = url.to_string();
        while !self.store.holds_resource(&name) {
            let twin = match name.strip_suffix('/') {
                Some(document) => document.to_string(),
                None => format!("{name}/"),
            };
            if self.store.holds_resource(&twin) {
                if !self.allowed(&twin, Mode::Read) {
                    return Err(not_found_error(url));
                }
                return Err(format!(
                    "<{url}> cannot be created: <{twin}> exists, and <{name}> differs from it \
                     only in the last slash"
                ));
            }
            match parent_iri(&name) {
                Some(parent) => name = parent,
                None => break,
            }
        }
        Ok(())
    }

    /// The gate for writing an access-control document: `acl:Control` of the GOVERNED
    /// resource (the WAC/ACP rule — Control gates the control document), anchored the
    /// same way for a not-yet-existing subtree, with the same non-disclosure shape
    /// (no Control ⇒ not-found, never "denied").
    fn gate_acl_write(&self, acl_url: &str) -> Result<(), String> {
        let governed = governed_iri(acl_url);
        let anchor = self.auth_anchor(governed);
        if !self.allowed(&anchor, Mode::Control) {
            return Err(not_found_error(acl_url));
        }
        Ok(())
    }

    /// Slot replacement and rollback require a dataset without a durable root.
    fn require_resource_slots(&self) -> Result<(), String> {
        if self.store.graph().is_directory_backed() {
            return Err("resource-slot tools (resource put/delete, container creation, and ACL slot edits) are unavailable on directory-backed stores; use SPARQL update for durable writes".into());
        }
        Ok(())
    }

    /// `resource_put`: create/replace one document (LDP PUT). ACL documents route
    /// through the authoritative write-through; content documents are parse-first,
    /// containment-linked on create, and re-materialized with rollback-on-error.
    fn tool_resource_put(&mut self, args: &Value) -> Result<String, String> {
        self.require_resource_slots()?;
        let url = arg_str(args, "url")?.to_string();
        let content = arg_str(args, "content")?.to_string();
        let content_type = arg_str(args, "content_type")?.to_string();
        let name = valid_target(&url, self.store.auth_budget())?;
        // RDF sources only. The refusal NAMES the scope-out (module docs: non-RDF
        // resources are a `sparq-solid` storage decision, not an MCP surface one) so a
        // caller learns the shape of the limit, not just that its body was rejected.
        let fmt = rdf_format(&content_type).ok_or_else(|| {
            format!(
                "unsupported content_type `{}`: this server stores RDF sources only ({}); \
                 non-RDF (binary) resources are out of scope",
                content_type, INGESTED_MEDIA_TYPES
            )
        })?;

        if is_control_doc(&url) {
            // ACL write-through (WRITE-7): authorize on Control of the governed
            // resource, then let sparq-solid swap + re-materialize atomically
            // (fail-closed rollback on an unevaluable policy).
            self.gate_acl_write(&url)?;
            check_one_graph(&content, fmt, &url)?;
            let out = if self.config.acp {
                self.store.put_acl_acp(&url, &content, fmt)?
            } else {
                self.store.put_acl(&url, &content, fmt)?
            };
            return Ok(pretty(&json!({
                "url": url,
                "created": !out.existed,
                "triples": out.triples,
                "access_control": true,
            })));
        }

        if url.ends_with('/') {
            return Err(format!(
                "<{url}> is a container IRI — use `container_create` to create containers"
            ));
        }
        self.gate_write(&url, Mode::Write)?;
        if self.find_doc(&url).is_none() {
            self.check_new_name(&url)?;
        }
        check_one_graph(&content, fmt, &url)?;

        // PARSE FIRST — a malformed body is rejected before anything mutates.
        let new_graph = if self.store.input_group_docs().contains(&url) {
            let mut ledger = sparq_solid::AuthLedger::with_source_limit(
                self.store.auth_budget(),
                self.max_request_bytes.unwrap_or(usize::MAX),
            );
            ledger
                .load_document(&content, fmt, &url)
                .map_err(|error| match error {
                    sparq_core::meter::LoadError::Parse(error) => {
                        format!("content for <{url}> did not parse as {fmt}: {error}")
                    }
                    sparq_core::meter::LoadError::Ledger(error) => {
                        format!(
                            "content for <{url}> was refused: {}",
                            ledger.document_refusal(error, &url)
                        )
                    }
                })?
        } else {
            sparq_core::untrusted::check_untrusted(content.as_bytes(), fmt, Some(&url))
                .and_then(|()| Graph::load_str_with_base(&content, fmt, &url).map_err(|e| e.to_string()))
                .map_err(|e| format!("content for <{url}> did not parse as {fmt}: {e}"))?
        };
        let new_graph = own_blank_nodes(new_graph, &url);
        let triples = new_graph.len();

        // Swap the document slot (capturing the prior content for rollback).
        let term = Term::NamedNode(name);
        let before = self.store.stored_graphs();
        self.store.graph().check_writable()?;
        let prior = self.take_slot(&term)?;
        let existed = prior.is_some();
        self.store.graph_unchecked_mut().add_named(term.clone(), new_graph).expect("the dataset accepts writes (checked first) and the graph is in memory");

        // A CREATED document becomes a member of its parent containers (WRITE-4).
        let links = if existed {
            Ok((Vec::new(), Vec::new()))
        } else {
            self.link_containment(&url)
        };
        let (created_graphs, added_links) = match links {
            Ok(x) => x,
            Err(e) => {
                self.restore_slot(&term, prior);
                return Err(e);
            }
        };

        // Re-materialize so the write is visible (a created doc enters the authorized
        // sets; a replaced group document takes effect) — rollback on error.
        let created: &[&str] = if existed { &[] } else { &[url.as_str()] };
        if let Err(e) = self.rematerialize_after(&before, created) {
            self.unlink_containment(&created_graphs, &added_links);
            self.restore_slot(&term, prior);
            let _ = self.rematerialize(); // restore the prior (already-valid) view
            return Err(format!("resource_put rolled back for <{url}>: {e}"));
        }
        Ok(pretty(
            &json!({ "url": url, "created": !existed, "triples": triples }),
        ))
    }

    /// `resource_delete`: delete one document (LDP DELETE). Rejects non-empty
    /// containers; ACL documents route through the authoritative write-through.
    fn tool_resource_delete(&mut self, args: &Value) -> Result<String, String> {
        self.require_resource_slots()?;
        let url = arg_str(args, "url")?.to_string();
        let name = valid_target_name(&url)?;

        if is_control_doc(&url) {
            self.gate_acl_write(&url)?;
            // Deleting rules that are not stored is a no-op for a resource `resource_get`
            // serves this session, and not found for any other name.
            let governed = governed_iri(&url);
            if self.find_doc(&url).is_none()
                && !(self.allowed(governed, Mode::Read) && self.find_doc(governed).is_some())
            {
                return Err(not_found_error(&url));
            }
            let out = if self.config.acp {
                self.store.delete_acl_acp(&url)?
            } else {
                self.store.delete_acl(&url)?
            };
            return Ok(pretty(&json!({
                "url": url,
                "deleted": out.existed,
                "access_control": true,
            })));
        }

        if !self.allowed(&url, Mode::Read) {
            return Err(not_found_error(&url));
        }
        let term = Term::NamedNode(name);
        if self.slot_index(&term).is_none() {
            return Err(not_found_error(&url));
        }
        // Removing a document is graph management: attached ODRL permissions grant data
        // changes only, so this needs `Write` from the static view, on the resource and on
        // the container it is removed from (WAC 1.0 §5.3.1). Without one there is nothing
        // that rules for the name could be inherited from once its own are gone: this is
        // the root container, which the Solid Protocol keeps, or a name outside any container.
        let removable = |iri: &str| self.store.decide_removal(&self.session(), iri).allow;
        let Some(parent) = parent_iri(&url) else {
            return Err(format!("<{url}> has no parent container and cannot be deleted"));
        };
        if !removable(&url) || !removable(&self.auth_anchor(&parent)) {
            return Err(write_denied_error(&url));
        }
        if url.ends_with('/') {
            // A container: reject when any resource is stored below it (whatever its
            // containment listing says), or when that listing still names a member.
            let (acl, acr) = (format!("{url}.acl"), format!("{url}.acr"));
            let has_member = self.store.graph().named().iter().any(|(n, _)| {
                matches!(n, Term::NamedNode(n)
                    if n.as_str().len() > url.len()
                        && n.as_str().starts_with(url.as_str())
                        && n.as_str() != acl
                        && n.as_str() != acr)
            });
            let doc = self.find_doc(&url).expect("slot checked above");
            let q = format!("ASK {{ <{url}> <{LDP_CONTAINS}> ?m }}");
            if has_member || sparq_engine::ask(doc, &q)? {
                return Err(format!(
                    "container <{url}> is not empty — delete its members first"
                ));
            }
        }

        // Remove the document, its own access-control documents and its parent's containment
        // link, as one unit: all of them, or on an error none.
        let before = self.store.stored_graphs();
        self.store.graph().check_writable()?;
        let mut removed: Vec<(Term, Graph)> = Vec::new();
        let mut removed_link = None;
        let taken = ["", ".acl", ".acr"].iter().try_for_each(|suffix| {
            let slot = Term::NamedNode(NamedNode::new_unchecked(format!("{url}{suffix}")));
            if let Some(graph) = self.take_slot(&slot)? {
                removed.push((slot, graph));
            }
            Ok(())
        });
        let result = taken.and_then(|()| {
            removed_link = self.unlink_parent(&url);
            self.rematerialize_after(&before, &[])
        });
        if let Err(e) = result {
            if let Some((pterm, t)) = &removed_link {
                if let Some(i) = self.slot_index(pterm) {
                    let _ = self.store.graph_unchecked_mut().apply_delta_to_named(i, &[[t[0].clone(), t[1].clone(), t[2].clone()]], &[]);
                }
            }
            for (slot, graph) in removed {
                self.restore_slot(&slot, Some(graph));
            }
            let _ = self.rematerialize();
            return Err(format!("resource_delete rolled back for <{url}>: {e}"));
        }
        Ok(pretty(&json!({ "url": url, "deleted": true })))
    }

    /// `container_create`: create one empty, typed container and link it into its
    /// parent containers.
    fn tool_container_create(&mut self, args: &Value) -> Result<String, String> {
        self.require_resource_slots()?;
        let url = arg_str(args, "url")?.to_string();
        let name = valid_target(&url, self.store.auth_budget())?;
        if !url.ends_with('/') {
            return Err(format!("container IRI must be slash-terminated: <{url}>"));
        }
        self.gate_write(&url, Mode::Write)?;
        let term = Term::NamedNode(name);
        if self.slot_index(&term).is_some() {
            return Err(format!("container <{url}> already exists"));
        }
        self.check_new_name(&url)?;

        let before = self.store.stored_graphs();
        let container = container_graph(&url)?;
        self.store.graph().check_writable()?;
        self.store.graph_unchecked_mut().add_named(term.clone(), container).expect("the dataset accepts writes (checked first) and the graph is in memory");
        let (created_graphs, added_links) = match self.link_containment(&url) {
            Ok(x) => x,
            Err(e) => {
                self.restore_slot(&term, None);
                return Err(e);
            }
        };
        if let Err(e) = self.rematerialize_after(&before, &[url.as_str()]) {
            self.unlink_containment(&created_graphs, &added_links);
            self.restore_slot(&term, None);
            let _ = self.rematerialize();
            return Err(format!("container_create rolled back for <{url}>: {e}"));
        }
        Ok(pretty(&json!({ "url": url, "created": true })))
    }

    /// Remove and return the named-graph slot for `term`, if present.
    /// `Err`, changing nothing, when it is a named graph of a directory-backed dataset's
    /// store, or one follows it (those are never taken out or moved).
    fn take_slot(&mut self, term: &Term) -> Result<Option<Graph>, String> {
        self.store.graph_unchecked_mut().remove_named(term)
    }

    /// Put `prior` back into the slot for `term` (dropping whatever is there now).
    fn restore_slot(&mut self, term: &Term, prior: Option<Graph>) {
        let _ = self.take_slot(term);
        if let Some(g) = prior {
            self.store.graph_unchecked_mut().add_named(term.clone(), g).expect("the dataset accepts writes (checked first) and the graph is in memory");
        }
    }

    /// Walk the parent chain of a CREATED resource up to the origin root, inserting
    /// each missing `(parent, ldp:contains, child)` triple into the parent container's
    /// stored graph (creating a typed container graph for a missing parent). Returns
    /// what was added — `(created container-graph names, inserted links)` — so a
    /// failed re-materialization can roll every addition back precisely.
    ///
    /// On its own error it rolls back what it had already added, so a caller that only
    /// restores the document slot is left with no half-linked containment: either every link
    /// and container graph of the chain is added, or none is.
    fn link_containment(&mut self, url: &str) -> Result<(Vec<Term>, Vec<AddedLink>), String> {
        let mut created: Vec<Term> = Vec::new();
        let mut added: Vec<AddedLink> = Vec::new();
        match self.link_chain(url, &mut created, &mut added) {
            Ok(()) => Ok((created, added)),
            Err(e) => {
                self.unlink_containment(&created, &added);
                Err(e)
            }
        }
    }

    /// One pass of [`SolidMcpServer::link_containment`], recording what it adds into `created`
    /// and `added` as it goes so its caller can undo a partial pass.
    fn link_chain(
        &mut self,
        url: &str,
        created: &mut Vec<Term>,
        added: &mut Vec<AddedLink>,
    ) -> Result<(), String> {
        let contains = NamedNode::new(LDP_CONTAINS).expect("valid constant IRI");
        let mut child = url.to_string();
        while let Some(parent) = parent_iri(&child) {
            let pnode = NamedNode::new(parent.as_str())
                .map_err(|e| format!("invalid parent container IRI <{parent}>: {e}"))?;
            let pterm = Term::NamedNode(pnode.clone());
            let pos = match self.slot_index(&pterm) {
                Some(i) => i,
                None => {
                    self.store
                        .graph_unchecked_mut()
                        .add_named(pterm.clone(), container_graph(&parent)?)?;
                    created.push(pterm.clone());
                    self.store.graph().named().len() - 1
                }
            };
            let q = format!("ASK {{ <{parent}> <{LDP_CONTAINS}> <{child}> }}");
            let present = sparq_engine::ask(&self.store.graph().named()[pos].1, &q)?;
            if !present {
                let cnode = NamedNode::new(child.as_str())
                    .map_err(|e| format!("invalid member IRI <{child}>: {e}"))?;
                let triple = [
                    Term::NamedNode(pnode.clone()),
                    Term::NamedNode(contains.clone()),
                    Term::NamedNode(cnode),
                ];
                self.store.graph_unchecked_mut().apply_delta_to_named(pos, &[[triple[0].clone(), triple[1].clone(), triple[2].clone()]], &[])?;
                added.push((pterm, triple));
            }
            child = parent;
        }
        Ok(())
    }

    /// Roll back exactly what [`SolidMcpServer::link_containment`] added.
    fn unlink_containment(&mut self, created: &[Term], added: &[AddedLink]) {
        for (pterm, t) in added.iter().rev() {
            if let Some(i) = self.slot_index(pterm) {
                let _ = self.store.graph_unchecked_mut().apply_delta_to_named(i, &[], &[[t[0].clone(), t[1].clone(), t[2].clone()]]);
            }
        }
        for term in created.iter().rev() {
            let _ = self.take_slot(term);
        }
    }

    /// Remove the `(parent, ldp:contains, url)` link from the parent container's
    /// stored graph, returning it for rollback (`None` when absent).
    fn unlink_parent(&mut self, url: &str) -> Option<AddedLink> {
        let parent = parent_iri(url)?;
        let pterm = Term::NamedNode(NamedNode::new(parent.as_str()).ok()?);
        let pos = self.slot_index(&pterm)?;
        let q = format!("ASK {{ <{parent}> <{LDP_CONTAINS}> <{url}> }}");
        if !sparq_engine::ask(&self.store.graph().named()[pos].1, &q).unwrap_or(false) {
            return None;
        }
        let triple = [
            Term::NamedNode(NamedNode::new(parent.as_str()).ok()?),
            Term::NamedNode(NamedNode::new(LDP_CONTAINS).expect("valid constant IRI")),
            Term::NamedNode(NamedNode::new(url).ok()?),
        ];
        let _ = self.store.graph_unchecked_mut().apply_delta_to_named(pos, &[], &[[triple[0].clone(), triple[1].clone(), triple[2].clone()]]);
        Some((pterm, triple))
    }
}

/// Refuse a document with named graphs: a resource is one graph, and the parser would add their
/// triples to it. Of the formats that `resource_put` takes, only JSON-LD has them.
fn check_one_graph(content: &str, format: &str, url: &str) -> Result<(), String> {
    if format != "jsonld" {
        return Ok(());
    }
    let refuse = |e: String| format!("content for <{url}> did not parse as {format}: {e}");
    sparq_core::untrusted::check_untrusted(content.as_bytes(), format, Some(url))
        .map_err(refuse)?;
    let dataset = Graph::load_dataset_with_base(content, format, url).map_err(refuse)?;
    if dataset.named().is_empty() {
        return Ok(());
    }
    Err(format!(
        "content for <{url}> has named graphs, and a resource is a single graph"
    ))
}

/// Give the blank nodes of a document labels of its own. The same label in two documents means
/// two nodes, but a query over both would take them for one. The labels depend only on `url`
/// and the order of the nodes, so writing the same content again changes nothing.
fn own_blank_nodes(graph: Graph, url: &str) -> Graph {
    let has_blank = |(_, term)| matches!(term, TermParts::Blank(_) | TermParts::Triple(_));
    if !graph.dict().iter().any(has_blank) {
        return graph;
    }
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    let document = hasher.finish();
    let mut labels: HashMap<String, BlankNode> = HashMap::new();
    let mut dict = Dict::new();
    let ids: Vec<Id> = (1..=graph.dict().len() as Id)
        .map(|id| {
            dict.intern(&with_own_label(
                graph.dict().term(id),
                document,
                &mut labels,
            ))
        })
        .collect();
    let own = |id: Id| {
        if is_inline(id) {
            id
        } else {
            ids[id as usize - 1]
        }
    };
    let triples = graph.iter_ids().map(|triple| triple.map(own)).collect();
    Graph::from_parts(dict, triples)
}

/// `term` with the label of each blank node in it replaced, see [`own_blank_nodes`].
fn with_own_label(term: Term, document: u64, labels: &mut HashMap<String, BlankNode>) -> Term {
    let mut own = |node: BlankNode| {
        let next = labels.len();
        let own = || BlankNode::new_unchecked(format!("b{next}-{document:016x}"));
        labels.entry(node.into_string()).or_insert_with(own).clone()
    };
    match term {
        Term::BlankNode(node) => Term::BlankNode(own(node)),
        Term::Triple(triple) => {
            let subject = match triple.subject {
                NamedOrBlankNode::BlankNode(node) => NamedOrBlankNode::BlankNode(own(node)),
                subject => subject,
            };
            let object = with_own_label(triple.object, document, labels);
            Term::Triple(Box::new(Triple::new(subject, triple.predicate, object)))
        }
        term => term,
    }
}

/// A fresh, typed container document: `<url> a ldp:BasicContainer, ldp:Container .`
fn container_graph(url: &str) -> Result<Graph, String> {
    let nt = format!(
        "<{url}> <{RDF_TYPE}> <{LDP_BASIC_CONTAINER}> .\n<{url}> <{RDF_TYPE}> <{LDP_CONTAINER}> .\n"
    );
    Graph::load_str(&nt, "ntriples")
}

#[cfg(test)]
mod unit {
    use super::*;

    // Direct unit tests for the new public functions/consts (coverage-floor rule:
    // one direct test per new public fn), plus the private path helpers.

    #[test]
    fn oversized_messages_never_reach_json_parsing() {
        let mut server = SolidMcpServer::with_config(
            PodStore::new(Graph::default()),
            SolidServerConfig::default(),
        )
        .unwrap();
        server.set_max_request_bytes(Some(4));
        crate::server::RAW_PARSES.with(|count| count.set(0));
        let response = server.handle_message("invalid JSON").unwrap();
        assert_eq!(response, crate::server::oversized(4));
        crate::server::RAW_PARSES.with(|count| assert_eq!(count.get(), 0));
        server.max_request_bytes = None;
        assert!(server
            .handle_message(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
            .is_some());
        crate::server::RAW_PARSES.with(|count| assert_eq!(count.get(), 1));
    }

    fn write_server() -> SolidMcpServer {
        let dataset = concat!(
            "<https://pod.ex/> <urn:p> <urn:o> <https://pod.ex/> .\n",
            "<https://pod.ex/group> <urn:p> <urn:o> <https://pod.ex/group> .\n",
            "<https://pod.ex/.acl#r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#r> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Control> <https://pod.ex/.acl> .\n",
            "<https://pod.ex/.acl#g> <http://www.w3.org/ns/auth/acl#agentGroup> <https://pod.ex/group#members> <https://pod.ex/.acl> .\n",
        );
        SolidMcpServer::with_config(
            PodStore::new(Graph::load_dataset(dataset, "nquads").unwrap()),
            SolidServerConfig {
                agent: Some("https://alice.ex/card#me".into()),
                allow_update: true,
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn pod_bytes(server: &SolidMcpServer) -> Vec<u8> {
        let graph = server.store.graph();
        let mut text = format!(
            "{:?}",
            graph
                .iter_ids()
                .map(|row| row.map(|id| graph.dict().term(id)))
                .collect::<Vec<_>>()
        );
        for (name, part) in graph.named() {
            text.push_str(&format!(
                "{name} {:?}",
                part.iter_ids()
                    .map(|row| row.map(|id| part.dict().term(id)))
                    .collect::<Vec<_>>()
            ));
        }
        text.into_bytes()
    }

    #[test]
    fn refused_delete_keeps_the_pod_and_view() {
        // A slot put back lands at the end, so compare without the order of the slots.
        let stored = |server: &SolidMcpServer| {
            let mut slots: Vec<String> = server
                .store
                .graph()
                .named()
                .iter()
                .filter(|(name, _)| !name.to_string().contains(RESERVED_PREFIX))
                .map(|(name, part)| {
                    let row = |row: [sparq_core::dict::Id; 3]| format!("{:?}", row.map(|id| part.dict().term(id)));
                    let mut rows: Vec<String> = part.iter_ids().map(row).collect();
                    rows.sort();
                    format!("{name} {rows:?}")
                })
                .collect();
            slots.sort();
            slots
        };
        let mut server = write_server();
        let doc = "https://pod.ex/doc";
        for (url, content) in [
            (doc, "<#it> <urn:p> <urn:o> .".to_owned()),
            ("https://pod.ex/doc.acl", format!(
                "@prefix acl: <http://www.w3.org/ns/auth/acl#> . <#r> a acl:Authorization ; \
                 acl:accessTo <{doc}> ; acl:agent <https://alice.ex/card#me> ; \
                 acl:mode acl:Read, acl:Write, acl:Control ."
            )),
        ] {
            server.tool_resource_put(&json!({"url": url, "content": content, "content_type": "text/turtle"})).unwrap();
        }
        let before = stored(&server);
        let mut budget = server.store.auth_budget();
        budget.max_input_facts = 0;
        server.store.set_auth_budget(budget);
        let error = server.tool_resource_delete(&json!({"url": doc})).unwrap_err();
        assert!(sparq_solid::auth_allowance_refusal(&error).is_some(), "{error}");
        assert_eq!(stored(&server), before);
        server.store.set_auth_budget(sparq_solid::default_auth_budget());
        server.rematerialize().unwrap();
        server.tool_resource_delete(&json!({"url": doc})).unwrap();
        assert!(server.find_doc(doc).is_none() && server.find_doc("https://pod.ex/doc.acl").is_none());
    }

    #[test]
    fn refused_acl_put_keeps_the_pod_and_view() {
        let mut server = write_server();
        let before = pod_bytes(&server);
        let generation = server.store.auth_generation();
        let mut budget = server.store.auth_budget();
        budget.max_input_facts = 0;
        server.store.set_auth_budget(budget);
        let error = server.tool_resource_put(&json!({"url":"https://pod.ex/.acl", "content":"<#r> <urn:p> <urn:o> .", "content_type":"text/turtle"})).unwrap_err();
        assert!(
            sparq_solid::auth_allowance_refusal(&error).is_some(),
            "{error}"
        );
        assert_eq!(pod_bytes(&server), before);
        assert_eq!(server.store.auth_generation(), generation);
        assert!(server.allowed("https://pod.ex/group", Mode::Read));
    }

    #[test]
    fn refused_acr_put_keeps_the_pod_and_view() {
        let mut source =
            String::from("<https://pod.ex/n1> <urn:p> <urn:o> <https://pod.ex/n1> .\n");
        for (subject, predicate, object) in [
            (
                "https://pod.ex/n1.acr",
                "accessControl",
                "https://pod.ex/n1.acr#c",
            ),
            (
                "https://pod.ex/n1.acr#c",
                "apply",
                "https://pod.ex/n1.acr#p",
            ),
            (
                "https://pod.ex/n1.acr#p",
                "allow",
                "http://www.w3.org/ns/auth/acl#Control",
            ),
            (
                "https://pod.ex/n1.acr#p",
                "allow",
                "http://www.w3.org/ns/auth/acl#Read",
            ),
            (
                "https://pod.ex/n1.acr#p",
                "anyOf",
                "https://pod.ex/n1.acr#m",
            ),
            (
                "https://pod.ex/n1.acr#m",
                "agent",
                "https://alice.ex/card#me",
            ),
        ] {
            source.push_str(&format!("<{subject}> <http://www.w3.org/ns/solid/acp#{predicate}> <{object}> <https://pod.ex/n1.acr> .\n"));
        }
        let mut server = SolidMcpServer::with_config(
            PodStore::new(Graph::load_dataset(&source, "nquads").unwrap()),
            SolidServerConfig {
                acp: true,
                agent: Some("https://alice.ex/card#me".into()),
                client: Some("https://app.ex".into()),
                issuer: Some("https://idp.ex".into()),
                allow_update: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(server.allowed("https://pod.ex/n1", Mode::Control));
        let before = pod_bytes(&server);
        let generation = server.store.auth_generation();
        let mut budget = server.store.auth_budget();
        budget.max_input_facts = 0;
        server.store.set_auth_budget(budget);
        let error = server.tool_resource_put(&json!({"url":"https://pod.ex/n1.acr", "content":"<#r> <urn:p> <urn:o> .", "content_type":"text/turtle"})).unwrap_err();
        assert!(
            sparq_solid::auth_allowance_refusal(&error).is_some(),
            "{error}"
        );
        assert_eq!(pod_bytes(&server), before);
        assert_eq!(server.store.auth_generation(), generation);
        assert!(server.allowed("https://pod.ex/n1", Mode::Read));
    }

    #[test]
    fn only_accepted_wac_group_documents_use_document_ingestion_caps() {
        for acp in [false, true] {
            let mut server = write_server();
            let graph = server.store.graph();
            let acl=&graph.named().iter().find(|(name,_)| matches!(name,Term::NamedNode(n) if n.as_str()=="https://pod.ex/.acl")).unwrap().1;
            let acl = acl
                .iter_ids()
                .map(|row| {
                    let terms = row.map(|id| acl.dict().term(id));
                    format!("{} {} {} .", terms[0], terms[1], terms[2])
                })
                .collect::<Vec<_>>()
                .join("\n");
            let acl = acl
                .lines()
                .filter(|line| !line.contains("agentGroup"))
                .collect::<Vec<_>>()
                .join("\n");
            let mut data =
                String::from("<https://pod.ex/group> <urn:p> <urn:o> <https://pod.ex/group> .\n");
            if acp {
                for (subject, predicate, object) in [
                    (
                        "https://pod.ex/.acr",
                        "memberAccessControl",
                        "https://pod.ex/.acr#c",
                    ),
                    ("https://pod.ex/.acr#c", "apply", "https://pod.ex/.acr#p"),
                    (
                        "https://pod.ex/.acr#p",
                        "allow",
                        "http://www.w3.org/ns/auth/acl#Read",
                    ),
                    (
                        "https://pod.ex/.acr#p",
                        "allow",
                        "http://www.w3.org/ns/auth/acl#Write",
                    ),
                    ("https://pod.ex/.acr#p", "allOf", "https://pod.ex/.acr#m"),
                    ("https://pod.ex/.acr#m", "agent", "https://alice.ex/card#me"),
                ] {
                    data.push_str(&format!("<{subject}> <http://www.w3.org/ns/solid/acp#{predicate}> <{object}> <https://pod.ex/.acr> .\n"));
                }
                data.push_str(concat!(
                    "<https://pod.ex/a.acr#r> <http://www.w3.org/ns/solid/acp#apply> <https://pod.ex/b.acr#p> <https://pod.ex/a.acr> .\n",
                    "<https://pod.ex/a.acr#r> <http://www.w3.org/ns/auth/acl#agentGroup> <https://pod.ex/group#t> <https://pod.ex/a.acr> .\n",
                    "<https://outside.ex/s> <urn:p> <urn:o> <https://pod.ex/b.acr> .\n"));
            } else {
                for line in acl.lines() {
                    data.push_str(&format!(
                        "{} <https://pod.ex/.acl> .\n",
                        line.trim_end_matches('.').trim()
                    ));
                }
                data.push_str("<https://pod.ex/bad.acl#g> <http://www.w3.org/ns/auth/acl#agentGroup> <https://pod.ex/group#team> <https://pod.ex/bad.acl> .\n<https://outside.ex/s> <urn:p> <urn:o> <https://pod.ex/bad.acl> .\n");
            }
            server = SolidMcpServer::with_config(
                PodStore::new(Graph::load_dataset(&data, "nquads").unwrap()),
                SolidServerConfig {
                    acp,
                    agent: Some("https://alice.ex/card#me".into()),
                    client: Some("https://app.ex".into()),
                    issuer: Some("https://idp.ex".into()),
                    allow_update: true,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(server.store.input_group_docs().is_empty());
            assert!(server.store.group_docs().contains("https://pod.ex/group"));
            let payload = format!("<#s> <urn:p> \"{}\" .", "x".repeat(70_000));
            let result=server.tool_resource_put(&json!({"url":"https://pod.ex/group","content":payload,"content_type":"text/turtle"}));
            assert!(result.is_ok(), "ACP={acp}: {result:?}");
        }
    }

    #[test]
    fn duplicate_group_rows_keep_stored_document_accounting() {
        let mut server = write_server();
        let content = "<#team> <urn:p> <urn:o> .\n".repeat(60000);
        assert!(content.len() > 1 << 20);
        let result = server.tool_resource_put(
            &json!({"url":"https://pod.ex/group","content":content,"content_type":"text/turtle"}),
        );
        assert!(result.is_ok(), "{result:?}");
        let name = Term::NamedNode(NamedNode::new("https://pod.ex/group").unwrap());
        assert_eq!(server.store.graph().named_graph(&name).unwrap().len(), 1);
    }

    #[test]
    fn refused_group_put_is_metered_before_the_slot_is_taken() {
        let mut server = write_server();
        assert!(server.store.group_docs().contains("https://pod.ex/group"));
        let before = pod_bytes(&server);
        let generation = server.store.auth_generation();
        let mut budget = server.store.auth_budget();
        budget.max_input_facts = 0;
        server.store.set_auth_budget(budget);
        let error = server.tool_resource_put(&json!({"url":"https://pod.ex/group", "content":"<urn:s> <urn:p> <urn:o> .\ninvalid", "content_type":"text/turtle"})).unwrap_err();
        assert!(error.contains("facts"), "{error}");
        assert_eq!(pod_bytes(&server), before);
        assert_eq!(server.store.auth_generation(), generation);
        assert!(server.allowed("https://pod.ex/group", Mode::Read));
        let mut budget = sparq_solid::default_auth_budget();
        budget.max_document_bytes = 1;
        server.store.set_auth_budget(budget);
        let error = server.tool_resource_put(&json!({"url":"https://pod.ex/group", "content":"<urn:s> <urn:p> <urn:o> .\ninvalid", "content_type":"text/turtle"})).unwrap_err();
        assert_eq!(
            sparq_solid::auth_allowance_refusal(&error),
            Some(sparq_solid::AuthAllowance::InputBytes)
        );
        assert!(error.contains("document <https://pod.ex/group>"), "{error}");
        assert!(!error.contains("request input"), "{error}");
        assert_eq!(pod_bytes(&server), before);
        assert_eq!(server.store.auth_generation(), generation);
        server
            .store
            .set_auth_budget(sparq_solid::default_auth_budget());
        let syntax = Graph::load_str_with_base("invalid", "turtle", "https://pod.ex/group")
            .err()
            .unwrap();
        let error = server.tool_resource_put(&json!({"url":"https://pod.ex/group", "content":"invalid", "content_type":"text/turtle"})).unwrap_err();
        assert_eq!(
            error,
            format!("content for <https://pod.ex/group> did not parse as turtle: {syntax}")
        );
    }

    #[test]
    fn parent_iri_walks_slash_semantics_to_the_origin_root() {
        assert_eq!(
            parent_iri("https://h.ex/a/b/doc.ttl").as_deref(),
            Some("https://h.ex/a/b/")
        );
        assert_eq!(
            parent_iri("https://h.ex/a/b/").as_deref(),
            Some("https://h.ex/a/")
        );
        assert_eq!(
            parent_iri("https://h.ex/a/").as_deref(),
            Some("https://h.ex/")
        );
        assert_eq!(
            parent_iri("https://h.ex/doc"),
            Some("https://h.ex/".to_string())
        );
        assert_eq!(parent_iri("https://h.ex/"), None);
        assert_eq!(parent_iri("urn:sparq:auth"), None); // no slash hierarchy
    }

    #[test]
    fn rdf_format_maps_media_types_and_rejects_non_rdf() {
        assert_eq!(rdf_format("text/turtle"), Some("turtle"));
        assert_eq!(rdf_format("text/turtle; charset=utf-8"), Some("turtle"));
        assert_eq!(rdf_format("application/n-triples"), Some("ntriples"));
        assert_eq!(rdf_format("application/octet-stream"), None);
        #[cfg(not(feature = "jsonld"))]
        assert_eq!(rdf_format("application/ld+json"), None); // fail closed without parser
    }

    #[test]
    fn negotiate_defaults_to_ntriples_and_maps_turtle() {
        // sq-wbsf5 — absent `accept` must keep the v1 default, or every
        // existing caller silently changes syntax.
        assert_eq!(negotiate(None), Ok(Representation::NTriples));
        assert_eq!(
            negotiate(Some("application/n-triples")),
            Ok(Representation::NTriples)
        );
        assert_eq!(negotiate(Some("text/turtle")), Ok(Representation::Turtle));
        // Media-type parameters are ignored, so a `q=` weight still resolves.
        assert_eq!(
            negotiate(Some("text/turtle; q=0.9")),
            Ok(Representation::Turtle)
        );
    }

    #[test]
    fn negotiate_refuses_an_unservable_accept_naming_what_is_served() {
        // No silent coercion, and the message must enumerate the real served set.
        for accept in [
            "application/rdf+xml",
            "image/png",
            "application/n-triples, text/turtle",
        ] {
            let err = negotiate(Some(accept)).expect_err("unservable accept is an error");
            assert!(err.contains("unsupported accept"), "honest error: {err}");
            assert!(err.contains("application/n-triples") && err.contains("text/turtle"));
        }
    }

    #[cfg(feature = "jsonld")]
    #[test]
    fn negotiate_refuses_jsonld_even_though_it_can_be_ingested() {
        // The `jsonld` feature adds a PARSER, not a writer: serving it would be a lie.
        assert!(negotiate(Some("application/ld+json")).is_err());
    }

    #[test]
    fn representation_media_types_are_the_wire_spellings() {
        assert_eq!(
            Representation::NTriples.media_type(),
            "application/n-triples"
        );
        assert_eq!(Representation::Turtle.media_type(), "text/turtle");
    }

    #[test]
    fn triples_to_turtle_writes_well_formed_prefix_compacted_turtle() {
        let graph = Graph::load_str(
            "<https://pod.ex/a> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/a/b> .\n",
            "ntriples",
        )
        .expect("fixture parses");
        let triples = sparq_engine::construct(&graph, "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }")
            .expect("CONSTRUCT evaluates");
        let ttl = triples_to_turtle(&triples).expect("in-memory serialization succeeds");
        assert!(
            ttl.contains("ldp:contains"),
            "registered prefixes compact: {ttl}"
        );
        // Well-formed: it parses back to the same one triple.
        let back = Graph::load_str(&ttl, "turtle").expect("output is valid Turtle");
        assert_eq!(back.len(), 1);
        assert!(sparq_engine::ask(
            &back,
            "ASK { <https://pod.ex/a> <http://www.w3.org/ns/ldp#contains> <https://pod.ex/a/b> }"
        )
        .expect("ASK evaluates"));
    }

    #[test]
    fn triples_to_turtle_of_no_triples_is_an_empty_document() {
        assert_eq!(triples_to_turtle(&[]).expect("empty serializes"), "");
    }

    #[cfg(feature = "jsonld")]
    #[test]
    fn rdf_format_accepts_jsonld_when_feature_on() {
        assert_eq!(rdf_format("application/ld+json"), Some("jsonld"));
        assert_eq!(
            rdf_format("application/ld+json; charset=utf-8"),
            Some("jsonld")
        );
        assert_eq!(rdf_format("jsonld"), Some("jsonld"));
        assert_eq!(rdf_format("json-ld"), Some("jsonld"));
    }

    #[cfg(feature = "jsonld")]
    #[test]
    fn resource_put_ingests_jsonld_into_the_named_resource_graph() {
        // The root ACL grants Alice write access inherited by the new
        // resource, so this exercises resource_put's parse-first path rather than
        // calling Graph::load_str in isolation.
        let fixture = r#"
<https://pod.ex/> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/ldp#Container> <https://pod.ex/> .
<https://pod.ex/.acl#owner> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
<https://pod.ex/.acl#owner> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> <https://pod.ex/.acl> .
"#;
        let store = PodStore::new(Graph::load_dataset(fixture, "nquads").expect("fixture parses"));
        let config = SolidServerConfig {
            agent: Some("https://alice.ex/card#me".to_string()),
            allow_update: true,
            ..SolidServerConfig::default()
        };
        let mut server = SolidMcpServer::with_config(store, config).expect("materializes");
        let result = server
            .tool_resource_put(&json!({
                "url": "https://pod.ex/profile",
                "content_type": "application/ld+json",
                "content": r#"{
                    "@id": "https://pod.ex/profile#me",
                    "https://schema.org/name": "Alice"
                }"#
            }))
            .expect("JSON-LD resource_put succeeds");

        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap()["triples"],
            1
        );
        let graph = server
            .store()
            .graph()
            .named()
            .iter()
            .find(|(name, _)| name.to_string() == "<https://pod.ex/profile>")
            .map(|(_, graph)| graph)
            .expect("resource graph was stored");
        assert!(sparq_engine::ask(
            graph,
            "ASK { <https://pod.ex/profile#me> <https://schema.org/name> \"Alice\" }"
        )
        .expect("ASK evaluates"));
    }

    #[test]
    fn not_found_error_is_a_pure_function_of_the_url() {
        // Load-bearing for ERR-3: the SAME template must serve both the nonexistent
        // and the unauthorized case, so it may depend on nothing but the URL.
        assert_eq!(
            not_found_error("https://p.ex/x"),
            "resource not found: <https://p.ex/x>"
        );
    }

    #[test]
    fn valid_target_rejects_the_reserved_graph_space() {
        assert!(valid_target("urn:sparq:auth", sparq_solid::default_auth_budget()).is_err());
        assert!(valid_target("not an iri", sparq_solid::default_auth_budget()).is_err());
        assert!(valid_target("https://p.ex/ok", sparq_solid::default_auth_budget()).is_ok());
    }

    #[test]
    fn default_config_is_read_only_wac_and_bounded() {
        let c = SolidServerConfig::default();
        assert!(!c.allow_update);
        assert!(!c.acp);
        assert_eq!(c.query_timeout_secs, Some(30));
        assert_eq!(c.max_rows, Some(1_000_000));
        assert_eq!(c.server_name, "sparq-mcp-solid");
        assert!(c.agent.is_none() && c.client.is_none() && c.issuer.is_none() && c.now.is_none());
    }

    /// Updates retain their WAL; slot tools refuse before changing the dataset.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn directory_backed_updates_survive_reopen_and_slot_tools_refuse() {
        let root =
            std::env::temp_dir().join(format!("sparq-mcp-working-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("store");
        let nq = r#"
<https://pod.ex/> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/ldp#Container> <https://pod.ex/> .
<https://pod.ex/.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/.acl> .
<https://pod.ex/.acl#a> <http://www.w3.org/ns/auth/acl#accessTo> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#a> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/> <https://pod.ex/.acl> .
<https://pod.ex/.acl#a> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/.acl> .
<https://pod.ex/.acl#a> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/.acl> .
<https://pod.ex/.acl#a> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Write> <https://pod.ex/.acl> .
"#;
        Graph::load_dataset(nq, "nquads")
            .unwrap()
            .save(&dir)
            .unwrap();
        let store = PodStore::new(Graph::open(&dir).unwrap());
        let config = SolidServerConfig {
            agent: Some("https://alice.ex/card#me".into()),
            allow_update: true,
            ..Default::default()
        };
        let mut server = SolidMcpServer::with_config(store, config).unwrap();
        let response: Value = serde_json::from_str(&server.handle_message(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "update", "arguments": {"sparql":
                "INSERT DATA { GRAPH <https://pod.ex/> { <https://pod.ex/#new> <https://ex.dev/p> \"saved\" } }"}}
        }).to_string()).unwrap()).unwrap();
        assert_eq!(response["result"]["isError"], false, "{response}");
        let mut slot_responses = Vec::new();
        for (tool, arguments) in [
            ("resource_put", json!({"url": "https://pod.ex/note", "content": "", "content_type": "text/turtle"})),
            ("resource_delete", json!({"url": "https://pod.ex/"})),
            ("container_create", json!({"url": "https://pod.ex/created/"})),
            ("resource_put", json!({"url": "https://pod.ex/.acl", "content": "", "content_type": "text/turtle"})),
            ("resource_delete", json!({"url": "https://pod.ex/.acl"})),
        ] {
            let response: Value = serde_json::from_str(&server.handle_message(&json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}
            }).to_string()).unwrap()).unwrap();
            slot_responses.push(response);
        }
        drop(server);
        let graph = Graph::open(&dir).unwrap();
        assert!(sparq_engine::ask(&graph,
            "ASK { GRAPH <https://pod.ex/> { <https://pod.ex/#new> <https://ex.dev/p> \"saved\" } }").unwrap());
        for response in slot_responses {
            assert_eq!(response["result"]["isError"], true, "{response}");
            assert!(response.to_string().contains("unavailable on directory-backed stores"), "{response}");
        }
        assert!(graph.named_graph(&Term::NamedNode(NamedNode::new_unchecked("https://pod.ex/created/"))).is_none());
        drop(graph);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A two-principal pod: alice reads `pub/`, bob reads `priv/` — and neither can
    /// read the other's document. Both documents use a DIFFERENT class and predicate,
    /// so any aggregate that spilled across the boundary is visible as a name, not just
    /// as a count. sq-8n6iv
    fn split_pod() -> PodStore {
        let nq = r#"
<https://pod.ex/pub/d#it> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ex.dev/ns#Public> <https://pod.ex/pub/d> .
<https://pod.ex/pub/d#it> <https://ex.dev/ns#openField> "open" <https://pod.ex/pub/d> .
<https://pod.ex/priv/d#it> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ex.dev/ns#Secret> <https://pod.ex/priv/d> .
<https://pod.ex/priv/d#it> <https://ex.dev/ns#secretField> "shh" <https://pod.ex/priv/d> .
<https://pod.ex/pub/.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/pub/.acl> .
<https://pod.ex/pub/.acl#a> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/pub/> <https://pod.ex/pub/.acl> .
<https://pod.ex/pub/.acl#a> <http://www.w3.org/ns/auth/acl#agent> <https://alice.ex/card#me> <https://pod.ex/pub/.acl> .
<https://pod.ex/pub/.acl#a> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/pub/.acl> .
<https://pod.ex/priv/.acl#a> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/auth/acl#Authorization> <https://pod.ex/priv/.acl> .
<https://pod.ex/priv/.acl#a> <http://www.w3.org/ns/auth/acl#default> <https://pod.ex/priv/> <https://pod.ex/priv/.acl> .
<https://pod.ex/priv/.acl#a> <http://www.w3.org/ns/auth/acl#agent> <https://bob.ex/card#me> <https://pod.ex/priv/.acl> .
<https://pod.ex/priv/.acl#a> <http://www.w3.org/ns/auth/acl#mode> <http://www.w3.org/ns/auth/acl#Read> <https://pod.ex/priv/.acl> .
"#;
        PodStore::new(Graph::load_dataset(nq, "nquads").expect("fixture parses"))
    }

    fn split_server(agent: Option<&str>) -> SolidMcpServer {
        let config = SolidServerConfig {
            agent: agent.map(str::to_string),
            ..SolidServerConfig::default()
        };
        SolidMcpServer::with_config(split_pod(), config).expect("materializes")
    }

    /// Linking containment is all-or-nothing: when a step of the parent chain cannot be
    /// completed, the container graphs and links the earlier steps added are gone again, so a
    /// caller that only restores the document slot is left with no half-linked containment.
    /// (The write tools filter the IRIs that reach this, so the helper is tested directly.)
    #[test]
    fn a_containment_chain_that_cannot_be_completed_adds_nothing() {
        let mut s = split_server(Some("https://alice.ex/card#me"));
        let fresh = Term::NamedNode(NamedNode::new("https://pod.ex/fresh/").expect("valid IRI"));
        assert!(s.slot_index(&fresh).is_none(), "nothing stored at /fresh/ yet");
        // The member IRI of the last step cannot be named, so the chain fails after its first
        // step has already created the container graph for /fresh/.
        let err = s
            .link_containment("https://pod.ex/fresh/doc\u{7f}")
            .expect_err("the chain cannot be completed");
        assert!(!err.is_empty(), "the refusal says what went wrong");
        assert!(
            s.slot_index(&fresh).is_none(),
            "the container graph the failed chain created is gone again"
        );
    }

    #[test]
    fn authorized_projection_holds_exactly_the_readable_documents() {
        // sq-8n6iv — THE aggregate boundary: the projection every schema
        // and statistics tool is mined from must contain alice's document and nothing
        // of bob's. Widening it to `store.graph()` flips this red.
        let alice = split_server(Some("https://alice.ex/card#me"));
        let projection = alice.authorized_projection().expect("projection builds");
        assert_eq!(projection.len(), 2, "exactly the two triples of pub/d");
        assert!(sparq_engine::ask(
            &projection,
            "ASK { <https://pod.ex/pub/d#it> <https://ex.dev/ns#openField> \"open\" }"
        )
        .expect("ASK evaluates"));
        assert!(
            !sparq_engine::ask(&projection, "ASK { ?s <https://ex.dev/ns#secretField> ?o }")
                .expect("ASK evaluates"),
            "the unreadable document must contribute nothing"
        );
    }

    #[test]
    fn authorized_projection_is_empty_for_a_grant_less_session() {
        // Fail-closed: no grants ⇒ no aggregate at all, not the pod's totals.
        let anon = split_server(None);
        assert_eq!(
            anon.authorized_projection()
                .expect("projection builds")
                .len(),
            0
        );
    }

    #[test]
    fn stats_and_introspect_count_only_the_session_view() {
        let alice = split_server(Some("https://alice.ex/card#me"));
        let bob = split_server(Some("https://bob.ex/card#me"));

        let stats: Value =
            serde_json::from_str(&alice.tool_stats().expect("stats")).expect("stats is JSON");
        assert_eq!(stats["triples"], 2);
        assert_eq!(stats["classes"], 1);

        let ix = alice.tool_introspect(&json!({})).expect("introspect");
        assert!(
            ix.contains("ns#Public"),
            "the readable class is present: {ix}"
        );
        assert!(
            !ix.contains("ns#Secret"),
            "the unreadable class must not appear: {ix}"
        );
        assert!(!ix.contains("secretField"), "nor its predicate: {ix}");

        // The mirror image: bob sees his own document and none of alice's.
        let ix = bob.tool_introspect(&json!({})).expect("introspect");
        assert!(
            ix.contains("ns#Secret") && !ix.contains("ns#Public"),
            "{ix}"
        );
    }

    #[test]
    fn shapes_reports_a_class_only_unreadable_documents_use_as_absent() {
        let alice = split_server(Some("https://alice.ex/card#me"));
        // Alice's own class resolves…
        let shape = alice
            .tool_shapes(&json!({ "class": "https://ex.dev/ns#Public" }))
            .expect("the readable class has a shape");
        assert!(shape.contains("openField"), "{shape}");
        // …and bob's does not, exactly as if the instances were absent.
        let err = alice
            .tool_shapes(&json!({ "class": "https://ex.dev/ns#Secret" }))
            .expect_err("an unreadable class is not describable");
        assert!(
            !err.contains("secretField"),
            "the error must not leak the shape: {err}"
        );
    }

    #[test]
    fn tool_spec_consts_serialize_with_schema() {
        for spec in [
            &POD_QUERY,
            &RESOURCE_GET,
            &CONTAINER_LIST,
            &POD_INTROSPECT,
            &POD_SHAPES,
            &POD_STATS,
            &POD_INTROSPECT,
            &POD_SHAPES,
            &POD_STATS,
            &POD_UPDATE,
            &RESOURCE_PUT,
            &RESOURCE_DELETE,
            &CONTAINER_CREATE,
        ] {
            let j = spec.to_json();
            assert_eq!(j["name"].as_str(), Some(spec.name));
            assert_eq!(j["inputSchema"]["type"], "object");
        }
    }
}
