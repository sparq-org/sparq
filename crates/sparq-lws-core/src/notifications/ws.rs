// AUTHORED-BY Claude Opus 4.8
//! The WebSocketChannel2023 HTTP surface: discovery, subscribe, and the WS receive endpoint.
//!
//! Route layout (mounted by [`crate::app::build_router`]):
//! - `POST /.notifications/WebSocketChannel2023/`  — subscribe; returns a channel description with a
//!   `receiveFrom` `ws(s)://` URL that carries a minted receive token. **Auth-gated** (behind the
//!   DPoP middleware — fail-closed) **and WAC-gated** (the subscriber must hold `acl:Read` on the
//!   topic, `acl:Control` for an `.acl`); the token binds receive to the authenticated
//!   subscriber+topic.
//! - `GET  /.notifications/WebSocketChannel2023/receive?topic=<iri>&token=<tok>` — upgrade to a
//!   WebSocket and register the connection under `<iri>`. **Token-gated:** the `token` must be a
//!   valid, unexpired receive token whose bound topic matches `<iri>`, else the upgrade is rejected
//!   (401, no socket), as is a second connect while a socket the token opened is still open.
//!   **Then WAC-gated again** for the WebID that token names, so a revoked grant
//!   cannot be replayed within the token's TTL (403, no socket). The server then pushes AS2.0
//!   notifications on change.
//! - `GET  /.well-known/solid`                     — a storage-description document advertising the
//!   subscription service (discovery; unauthenticated, like a storage description).
//!
//! ## Discovery (per the Solid Notifications Protocol)
//! A client finds the channel two ways, both implemented here:
//! 1. the `/.well-known/solid` storage description lists the notification subscription
//!    service + its supported `channelType`, and
//! 2. [`link_headers`] returns the `Link` rels (`describedby` + `solid:storageDescription`) the LDP
//!    GET/HEAD handler can attach so a client can `HEAD` a resource and discover the same service.
//!    (Attaching them to the LDP responses is a one-line wire in the handler; this module owns the
//!    values so the discovery contract lives in one place.)

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::json;

use crate::auth::VerifiedToken;
use crate::authz::system::InForce;
use crate::authz::{AccessControl, AccessMode, Caller, Decision, Subscriber};
use crate::ldp::handler::{request_origin, LdpState};
use crate::notifications::activity::{AS2_CONTEXT, NOTIFICATIONS_CONTEXT};
use crate::notifications::{Notification, NotificationHub};
use crate::store::Store;

/// The WebSocketChannel2023 channel-type IRI (the spec's `type` value).
pub const WEBSOCKET_CHANNEL_2023_TYPE: &str =
    "http://www.w3.org/ns/solid/notifications#WebSocketChannel2023";
/// The path of the subscription service (the POST target).
pub const SUBSCRIPTION_PATH: &str = "/.notifications/WebSocketChannel2023/";
/// The path of the WS receive endpoint (the GET-upgrade target; topic in `?topic=`).
pub const RECEIVE_PATH: &str = "/.notifications/WebSocketChannel2023/receive";
/// The storage-description / well-known discovery document path.
pub const WELL_KNOWN_SOLID_PATH: &str = "/.well-known/solid";

// Keep the hot-path counters private so callers can observe but cannot mutate them.
struct NotificationMetricCounters {
    dropped_subscribers_total: AtomicU64,
    lagged_events_total: AtomicU64,
}

static NOTIFICATION_METRICS: LazyLock<NotificationMetricCounters> =
    LazyLock::new(|| NotificationMetricCounters {
        dropped_subscribers_total: AtomicU64::new(0),
        lagged_events_total: AtomicU64::new(0),
    });

/// Process-wide WebSocket notification overflow counters.
///
/// Obtain the current values with [`NotificationMetrics::snapshot`]. Counts are monotonic for the
/// lifetime of the process and use relaxed atomic ordering because they are observability-only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotificationMetrics {
    /// Overflow closes after confirmed read access, including reconciliation when a tick
    /// pre-empts a lag check and confirms read access.
    /// Revoked or undecided timer closes do not count, even after a pre-empted lag check.
    pub dropped_subscribers_total: u64,
    /// Events skipped by lagged subscribers counted in `dropped_subscribers_total`.
    pub lagged_events_total: u64,
}

impl NotificationMetrics {
    /// Returns a point-in-time snapshot of the process-wide notification overflow counters.
    #[must_use]
    pub fn snapshot() -> Self {
        Self {
            dropped_subscribers_total: NOTIFICATION_METRICS
                .dropped_subscribers_total
                .load(Ordering::Relaxed),
            lagged_events_total: NOTIFICATION_METRICS
                .lagged_events_total
                .load(Ordering::Relaxed),
        }
    }
}

/// The single WAC-denial response for a notification topic, shared by the subscribe and receive
/// seams so a non-reader sees the SAME `403` on both — and the same one whether or not the topic
/// exists (the decision never probes the resource). Carries no topic-specific detail.
fn topic_denied() -> Response {
    (
        StatusCode::FORBIDDEN,
        "not authorized to read notifications for this topic",
    )
        .into_response()
}

/// The response when the ACL chain could NOT be resolved (a store fault). A backend failure must
/// never read as a grant, so it is a `500` — never an accept. (Under ACP it is the `503` every
/// other path answers.)
pub(crate) fn authorization_unavailable() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "authorization could not be evaluated",
    )
        .into_response()
}

/// State for the notification routes: the hub + the server's public base URL (for building the
/// absolute `receiveFrom` / subscription-service URLs in discovery + subscribe responses) + the LDP
/// state the per-resource WAC check runs against.
///
/// It holds the SAME [`LdpState`] the LDP routes carry, so the notification surface authorizes a
/// topic through the SAME store, base URL and parsed-ACL cache as a GET of that resource would —
/// the two gates cannot drift onto different views of the ACL graph.
pub struct NotifyState<S: Store> {
    pub hub: NotificationHub,
    pub base_url: String,
    /// The services mounted by this host, snapshotted in the description at construction.
    pub catalog: crate::describe::ServiceCatalog,
    description_jsonld: CachedDescription,
    description_turtle: CachedDescription,
    /// The LDP state — the store and the access control system that decides over it.
    ldp: Arc<LdpState<S>>,
    /// How often an open socket's subscriber is checked for read access apart from any event
    /// ([`ACCESS_RECHECK`]): what closes the socket once access is gone.
    access_recheck: std::time::Duration,
    /// Runs every open socket's access check now, as its timer would (tests drive the timer
    /// with it, so its phase is theirs).
    #[cfg(test)]
    recheck_now: Arc<tokio::sync::Notify>,
    #[cfg(test)]
    recheck_ticks: std::sync::atomic::AtomicUsize,
    /// Counts lag checks started by this state, independently of process-wide metrics.
    #[cfg(test)]
    lag_checks: Arc<AtomicU64>,
    /// Overflow closes and skipped events for this state's sockets alone.
    #[cfg(test)]
    overflow_counts: Arc<NotificationMetricCounters>,
}

/// How often an open receive socket checks, on a timer of its own, that its subscriber may still
/// read the topic. Within two periods of losing Read the socket closes: 1008 for a confirmed
/// denial, or 1011 if the timer check is undecided. Each check has at most one period; a
/// slower check counts as undecided and the client must resubscribe. Every event is checked,
/// and one the subscriber may not read is dropped, but only this timer closes the socket for it, so when the
/// socket closes, and why, follows the subscriber's access and the clock alone, never an event it
/// may not read.
pub const ACCESS_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// One representation of the static storage description, rendered before serving requests.
struct CachedDescription {
    body: bytes::Bytes,
    etag: axum::http::HeaderValue,
}

impl CachedDescription {
    fn render(
        catalog: &crate::describe::ServiceCatalog,
        storage: &str,
        format: crate::ldp::content::RdfFormat,
    ) -> Result<Self, crate::error::ServerError> {
        use sha2::{Digest, Sha256};
        let body = bytes::Bytes::from(catalog.solid(storage, format)?);
        let etag = format!(
            "\"sd-{}\"",
            crate::lws::jose::b64url(&Sha256::digest(&body))
        )
        .parse()
        .expect("valid description ETag");
        Ok(Self { body, etag })
    }
}

impl<S: Store> NotifyState<S> {
    /// Derive the notification state from the LDP state: the hub and base URL are TAKEN from it
    /// (single-sourced), so a subscriber registered via `…/receive` is on the same registry the LDP
    /// emit path fans to and the advertised URLs match the LDP layer's own base.
    ///
    /// # Panics
    /// Panics if the static storage description cannot be rendered.
    pub fn new(ldp: Arc<LdpState<S>>) -> Self {
        Self::with_catalog(ldp, crate::describe::ServiceCatalog::default())
    }

    pub(crate) fn with_catalog(
        ldp: Arc<LdpState<S>>,
        catalog: crate::describe::ServiceCatalog,
    ) -> Self {
        use crate::ldp::content::RdfFormat;
        let storage = format!("{}/", ldp.base_url().trim_end_matches('/'));
        let description_jsonld = CachedDescription::render(&catalog, &storage, RdfFormat::JsonLd)
            .expect("render static JSON-LD storage description before boot");
        let description_turtle = CachedDescription::render(&catalog, &storage, RdfFormat::Turtle)
            .expect("render static Turtle storage description before boot");
        Self {
            catalog,
            description_jsonld,
            description_turtle,
            hub: ldp.notifications.clone(),
            base_url: ldp.base_url().to_string(),
            ldp,
            access_recheck: ACCESS_RECHECK,
            #[cfg(test)]
            recheck_now: Default::default(),
            #[cfg(test)]
            recheck_ticks: Default::default(),
            #[cfg(test)]
            lag_checks: Default::default(),
            #[cfg(test)]
            overflow_counts: Arc::new(NotificationMetricCounters {
                dropped_subscribers_total: AtomicU64::new(0),
                lagged_events_total: AtomicU64::new(0),
            }),
        }
    }

    fn count_lag_close(&self, skipped: u64) {
        let count = |counters: &NotificationMetricCounters| {
            counters
                .dropped_subscribers_total
                .fetch_add(1, Ordering::Relaxed);
            counters
                .lagged_events_total
                .fetch_add(skipped, Ordering::Relaxed);
        };
        count(&NOTIFICATION_METRICS);
        #[cfg(test)]
        count(&self.overflow_counts);
    }

    /// The same state, with an open socket's access checked every `every` apart from events.
    #[cfg(test)]
    fn rechecking_every(mut self, every: std::time::Duration) -> Self {
        self.access_recheck = every;
        self
    }

    /// Run one open socket's timer check now (each call wakes one socket, or the next to wait).
    #[cfg(test)]
    fn tick_now(&self) {
        self.recheck_now.notify_one();
    }

    /// The next tick of an open socket's access timer `recheck`.
    async fn next_tick(&self, recheck: &mut tokio::time::Interval) {
        #[cfg(test)]
        tokio::select! {
            _ = recheck.tick() => {}
            () = self.recheck_now.notified() => {}
        }
        #[cfg(not(test))]
        recheck.tick().await;
    }

    /// The per-resource WAC gate for a notification topic, shared by BOTH the subscribe seam and the
    /// receive seam so the two cannot drift (the design's lock-step requirement).
    ///
    /// A change notification discloses that — and when — the topic changed, so watching a resource is
    /// a READ of it: the required mode is [`AccessMode::Read`], overridden to
    /// [`AccessMode::Control`] for an access control document as topic exactly as the LDP read path overrides it
    /// (managing access rules is always Control) — i.e. the same mode
    /// [`mode_for_operation`](crate::authz::mode_for_operation) yields for a `GET` of the topic.
    /// `origin` is threaded so an `acl:origin`-restricted grant is honoured, identically to a GET.
    ///
    /// Under WAC it uses the SEQUENTIAL walk ([`LdpState::decide`]) rather than the read path's planned
    /// variant: subscribe/connect are not the hot path, and the planned walk exists only to collapse
    /// the per-candidate probes into one round-trip — the two are differentially tested to produce
    /// identical decisions, so the gate is the same, just without the batching machinery.
    ///
    /// Returns the response to send on a DENIAL, or `None` when the WebID is authorized:
    /// - denied → a uniform `403` (the caller is always an authenticated WebID here, so WAC's
    ///   anonymous-`401` branch is unreachable; it is mapped to the same `403` rather than left to
    ///   fall through, so no code path can turn a denial into an accept);
    /// - a store fault while resolving the ACL chain → `500`, never an accept (fail-closed).
    ///
    /// **Existence non-disclosure** (`research/lws-design-records.md` §6): this resolves the ACL
    /// chain ONLY — it never probes the topic resource — so the `403` is byte-identical whether the
    /// topic exists or not, and it adds no new existence oracle on the topic IRI.
    async fn deny_unless_may_read(&self, topic: &str, caller: &Caller<'_>) -> Option<Response> {
        match self.read_access(topic, caller, None).await {
            ReadAccess::Allowed => None,
            ReadAccess::Denied => Some(topic_denied()),
            ReadAccess::Undecided => Some(match self.ldp.access_control() {
                AccessControl::Wac => authorization_unavailable(),
                #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
                AccessControl::Acp(_) => {
                    crate::error::ServerError::AuthorizationUnavailable(topic.to_string())
                        .into_response()
                }
            }),
        }
    }

    /// Whether `caller` may watch `topic` ([`NotifyState::deny_unless_may_read`]'s decision),
    /// telling a decision that could not be made (a backend fault) apart from a denial. Decided
    /// by the rules stored now, or by `rules` where a notification carries its own.
    async fn read_access(
        &self,
        topic: &str,
        caller: &Caller<'_>,
        rules: Option<Arc<InForce>>,
    ) -> ReadAccess {
        let required = self.ldp.required_mode(topic, AccessMode::Read);
        let decision = match rules {
            Some(rules) => self.ldp.decide_by(&rules, required, caller).await,
            None => self.ldp.decide(topic, required, caller).await,
        };
        let allowed = match decision {
            Ok(Decision::Allow(_)) => true,
            Ok(Decision::Forbidden | Decision::Unauthenticated) => false,
            // A backend fault resolving the ACL chain must never read as a grant.
            Err(_) => return ReadAccess::Undecided,
        };
        // Compose the opt-in ODRL gate exactly as the LDP read path does (deny-overrides,
        // permit-extends only for a plain Read), so watching a resource is never allowed where a
        // GET of it is refused.
        #[cfg(all(feature = "odrl-authz", not(target_arch = "wasm32")))]
        let allowed = self
            .ldp
            .compose_odrl(topic, caller.web_id, required, allowed);
        match allowed {
            true => ReadAccess::Allowed,
            false => ReadAccess::Denied,
        }
    }

    /// The absolute subscription-service URL (the POST target).
    #[cfg(test)]
    fn subscription_service_url(&self) -> String {
        format!("{}{SUBSCRIPTION_PATH}", self.base_url.trim_end_matches('/'))
    }

    /// Whether `topic` names a resource on this storage: it must sit under the storage root
    /// (`<base>/`), the same root the WAC walk terminates at.
    fn is_on_this_storage(&self, topic: &str) -> bool {
        let base = self.base_url.trim_end_matches('/');
        topic
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
    }

    /// The one form a subscription topic is reserved, authorized, bound into a receive token and
    /// dispatched under: the IRI [`crate::ldp::target::parse_target`] gives the topic's path, so
    /// its query and fragment are dropped exactly as for an LDP request, and a topic that names no
    /// LDP resource has none. That is a topic `parse_target` refuses — a linkset record
    /// (`X.meta`, in any case, as sent or %-decoded), anything in the `/.lws/` service namespace
    /// or the reserved identity namespace, an empty interior segment or a dot segment — and a
    /// topic with a dot segment a URL normaliser could see
    /// ([`crate::ldp::target::has_normalisable_dot_segment`]: %-decoded, or between
    /// backslashes). No write creates such a name, so a topic naming one is refused, on its name
    /// alone, though a resource stored under one before writes refused it can still be read and
    /// deleted. A topic off this storage ([`NotifyState::is_on_this_storage`]) has none either.
    fn canonical_topic(&self, topic: &str) -> Result<String, TopicRefusal> {
        if !self.is_on_this_storage(topic) {
            return Err(TopicRefusal::OffStorage);
        }
        let base = self.base_url.trim_end_matches('/');
        let path = &topic[base.len()..];
        let target =
            crate::ldp::target::parse_target(base, path).map_err(|_| TopicRefusal::NotAResource)?;
        if crate::ldp::target::has_normalisable_dot_segment(&target.iri[base.len()..]) {
            return Err(TopicRefusal::NotAResource);
        }
        Ok(target.iri)
    }

    /// The `receiveFrom` WebSocket URL for a topic, carrying the minted receive `token`. The base
    /// URL's scheme is mapped http→ws / https→wss (WebSocketChannel2023 §receiveFrom — the receive
    /// endpoint is a WebSocket URL). The token authorizes the WS upgrade for this topic (a browser
    /// `WebSocket` cannot send the DPoP `Authorization` header, so the spec carries authz in the URL).
    fn receive_from_url(&self, topic: &str, token: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        let ws_base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            base.to_string()
        };
        // URL-encode the topic + token into the query string (minimal: encode the few reserved chars
        // that matter for a query value; the topic is a server-issued absolute IRI and the token is a
        // server-issued base64url string — neither is user free-text).
        format!(
            "{ws_base}{RECEIVE_PATH}?topic={}&token={}",
            encode_query_value(topic),
            encode_query_value(token),
        )
    }
}

/// What [`NotifyState::read_access`] decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadAccess {
    Allowed,
    Denied,
    /// The decision could not be made (a backend fault): neither a grant nor a denial.
    Undecided,
}

/// Why a subscription topic has no canonical form ([`NotifyState::canonical_topic`]).
enum TopicRefusal {
    /// It is not under this storage's root.
    OffStorage,
    /// It is on this storage, but names no LDP resource.
    NotAResource,
}

/// The JSON-LD subscription request body a client POSTs. Per WebSocketChannel2023 the client sends a
/// `type` (the channel-type IRI) and a `topic` (the resource/container to watch). We accept the flat
/// shape from the skill; extra JSON-LD framing fields are ignored.
#[derive(Debug, Deserialize)]
pub struct SubscriptionRequest {
    /// The channel type IRI; must be the WebSocketChannel2023 type. (Optional in the parse — a
    /// missing/other type is rejected in the handler with a clear 400, not a silent accept.)
    #[serde(rename = "type")]
    pub channel_type: Option<String>,
    /// The resource OR container IRI to watch.
    pub topic: Option<String>,
}

/// `POST /.notifications/WebSocketChannel2023/` — subscribe to a topic.
///
/// **Auth (fail-closed):** the caller MUST be authenticated (a WebID). An anonymous/public caller is
/// rejected with 401 — there are NO anonymous subscriptions. (This handler runs behind the DPoP auth
/// middleware, which injects the [`VerifiedToken`]; `is_public()` ⇒ unauthenticated.)
///
/// **Authorization (per-resource WAC):** the authenticated WebID must additionally hold `acl:Read`
/// on `topic` (`acl:Control` when the topic is an `.acl`) — a change notification discloses that and
/// when the resource changed, so watching it is a read of it. The decision comes from the SAME
/// access control system the LDP read path uses, over the same store — the shared private
/// `NotifyState::deny_unless_may_read` gate. A non-reader gets a uniform `403` and NO receive token
/// is minted. This closes the gap where any authenticated WebID could subscribe to any topic IRI.
///
/// On success the handler MINTS an unguessable, short-lived **receive token** bound to
/// `(authenticated WebID, topic, expiry)` and embeds it in the `receiveFrom` URL — this is what gates
/// the otherwise-headerless WS receive endpoint (see [`receive_handler`], which re-runs the SAME WAC
/// check at connect time so a revoked grant cannot be replayed within the token's TTL).
///
/// Ordering: the request-shape rejections (unknown channel type, missing topic — `400`) precede the
/// WAC call because it needs the topic, and they depend ONLY on the request body, never on the
/// resource, so they disclose nothing about it.
pub async fn subscribe_handler<S: Store>(
    State(state): State<Arc<NotifyState<S>>>,
    Extension(token): Extension<VerifiedToken>,
    headers: HeaderMap,
    Json(req): Json<SubscriptionRequest>,
) -> Response {
    // Fail-closed: no anonymous subscriptions. After this check there is a WebID.
    let subscriber = match &token.web_id {
        Some(web_id) => Subscriber {
            web_id: web_id.clone(),
            client: token.client_id.clone(),
            issuer: token.issuer.clone(),
        },
        None => {
            return (
                StatusCode::UNAUTHORIZED,
                "authentication required to subscribe",
            )
                .into_response();
        }
    };

    // Validate the channel type if the client sent one (reject a wrong type rather than silently
    // treating it as WebSocketChannel2023).
    if let Some(ty) = req.channel_type.as_deref() {
        if ty != WEBSOCKET_CHANNEL_2023_TYPE {
            return (
                StatusCode::BAD_REQUEST,
                "unsupported channel type (only WebSocketChannel2023)",
            )
                .into_response();
        }
    }

    let topic = match req.topic.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => return (StatusCode::BAD_REQUEST, "missing topic").into_response(),
    };
    // The topic must be a resource on THIS storage. The WAC walk derives its ancestor chain from the
    // IRI string and always ends at this pod's root, so an off-pod IRI (`https://elsewhere/x`) would
    // otherwise inherit the root ACL's `acl:default` grant. Nothing is ever emitted for such a topic,
    // so refuse it up front. This depends only on the request body and the server's own base URL, so
    // it discloses nothing about any resource.
    //
    // A topic on this storage is taken in its canonical form from here on: the WAC gate, the
    // receive token, the answer and the dispatch all use it. One with no canonical form (a linkset
    // record, the `/.lws/` service namespace, a dot segment) is answered exactly as one this caller
    // may not watch: the same `403`, no token minted, so which of the two a topic is cannot be
    // told apart from the response.
    let topic = match state.canonical_topic(topic) {
        Ok(topic) => topic,
        Err(TopicRefusal::OffStorage) => {
            return (
                StatusCode::BAD_REQUEST,
                "topic is not a resource on this storage",
            )
                .into_response();
        }
        Err(TopicRefusal::NotAResource) => return topic_denied(),
    };
    let topic = topic.as_str();

    // Per-resource WAC: this authenticated WebID must be able to READ the topic. A denial returns
    // before anything is minted or registered.
    if let Some(denial) = state
        .deny_unless_may_read(topic, &subscriber.caller(request_origin(&headers)))
        .await
    {
        return denial;
    }

    // Mint the receive token: unguessable, short-lived, bound to (this authenticated WebID, topic).
    // Without it the receive endpoint refuses the upgrade — so only this authenticated subscriber of
    // this topic can connect. The token (never logged) is embedded in `receiveFrom`.
    let receive_token = state.hub.mint_receive_token(subscriber, topic).await;
    let receive_from = state.receive_from_url(topic, &receive_token);

    // The channel description: per WebSocketChannel2023, `receiveFrom` is the ws(s):// URL the client
    // opens. We do NOT pre-register the topic here — registration happens when the WebSocket connects
    // (so a subscribe POST that is never followed by a connect leaks nothing).
    let body = json!({
        "@context": [NOTIFICATIONS_CONTEXT, AS2_CONTEXT],
        "id": receive_from,
        "type": WEBSOCKET_CHANNEL_2023_TYPE,
        "topic": topic,
        "receiveFrom": receive_from,
    });
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/ld+json")],
        body.to_string(),
    )
        .into_response()
}

/// Query params for the WS receive endpoint.
#[derive(Debug, Deserialize)]
pub struct ReceiveQuery {
    pub topic: Option<String>,
    /// The receive token minted by the authenticated subscribe (see [`subscribe_handler`]). Required.
    pub token: Option<String>,
}

/// `GET /.notifications/WebSocketChannel2023/receive?topic=<iri>&token=<tok>` — upgrade to a
/// WebSocket and stream notifications for `<iri>`.
///
/// ## Auth on the WS upgrade — token-gated (the spec reality, implemented)
/// A browser `WebSocket` cannot carry the DPoP-bound `Authorization` header, so per the spec the
/// `receiveFrom` URL carries its own short-lived authorization. We REQUIRE a valid **receive token**
/// here: it must exist, be unexpired, and its bound topic must equal the requested `topic`. The token
/// is minted ONLY by the authenticated subscribe (bound to that WebID + topic), so a connection
/// without a token — or with an invalid / expired / wrong-topic token — is rejected (401, NO socket,
/// NO subscriber registered). This closes the previously-open receive bypass (anyone who guessed a
/// resource IRI could receive its change notifications without subscribing).
///
/// ## Authorization — the same per-resource WAC check as subscribe, re-run here
/// The token identifies WHICH authenticated WebID subscribed
/// ([`NotificationHub::authorize_receive_token`]); this handler then re-runs
/// `NotifyState::deny_unless_may_read` — the SAME private gate [`subscribe_handler`] used — for that
/// WebID. Re-checking rather than trusting the mint keeps the two seams in lock-step and means a
/// grant REVOKED between subscribe and connect cannot be replayed for the remainder of the token's
/// TTL. A WebID that no longer holds `acl:Read` gets a `403` and NO socket, NO subscriber registered.
///
/// `ws` is taken as a `Result` (not a bare `WebSocketUpgrade`) ON PURPOSE: the token-gate must run
/// FIRST and UNCONDITIONALLY. If `WebSocketUpgrade` were a plain extractor, its rejection would
/// short-circuit BEFORE the token check — so a request with bad/missing upgrade headers would 426
/// without ever validating authorization, and (more importantly) the security gate would be coupled
/// to the WS extractor's success. By deferring the `Result`, we reject an absent/invalid/expired/
/// wrong-topic token with 401 regardless of the upgrade headers, and only surface the WS rejection
/// after the token has validated.
pub async fn receive_handler<S: Store + 'static>(
    State(state): State<Arc<NotifyState<S>>>,
    Query(q): Query<ReceiveQuery>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let topic = match q.topic {
        Some(t) if !t.is_empty() => t,
        _ => return (StatusCode::BAD_REQUEST, "missing topic").into_response(),
    };
    // Token-gate (runs FIRST, unconditionally): require a valid, unexpired, topic-matching receive
    // token. Reject (401, no socket) otherwise. We deliberately do NOT echo the token or distinguish
    // absent/invalid/expired in the response body — a uniform 401 avoids leaking which condition
    // failed.
    let token = match q.token {
        Some(t) if !t.is_empty() => t,
        _ => {
            return (
                StatusCode::UNAUTHORIZED,
                "a valid receive token is required",
            )
                .into_response()
        }
    };
    // The token is checked against the topic's canonical form, the one it was minted for, which
    // the socket is then registered under. A topic with no canonical form had no token minted for
    // it, and is answered as an invalid token is.
    let topic = state.canonical_topic(&topic).ok();
    let subscriber = match &topic {
        Some(topic) => state.hub.authorize_receive_token(&token, topic).await,
        None => None,
    };
    let (Some(topic), Some(subscriber)) = (topic, subscriber) else {
        return (
            StatusCode::UNAUTHORIZED,
            "a valid receive token is required",
        )
            .into_response();
    };
    // The token validated and named its subscriber. Re-run the SAME per-resource WAC gate subscribe
    // ran, so a grant revoked since the mint cannot be replayed for the rest of the token's TTL.
    if let Some(denial) = state
        .deny_unless_may_read(&topic, &subscriber.caller(request_origin(&headers)))
        .await
    {
        return denial;
    }
    // The token validated. Now the request MUST be a genuine WS upgrade; surface the extractor's own
    // rejection (e.g. 426 Upgrade Required) if not.
    let ws = match ws {
        Ok(ws) => ws,
        Err(rej) => return rej.into_response(),
    };
    // A token has at most one socket open at a time: a connect while one opened with it is still
    // open is refused as an invalid token is (the client subscribes again for a fresh token, as it
    // does for an expired one). The claim is held by the socket's task, and released when it ends
    // (or when the upgrade never completes and the task is dropped), so a reconnect after the
    // previous socket has closed is accepted within the window.
    let Some(claim) = state.hub.claim_receive_socket(&token, &topic).await else {
        return (
            StatusCode::UNAUTHORIZED,
            "a valid receive token is required",
        )
            .into_response();
    };
    // Only AFTER the token validates do we upgrade + register a subscriber.
    let origin = request_origin(&headers).map(str::to_string);
    ws.on_upgrade(move |socket| {
        stream_notifications(socket, state, topic, subscriber, origin, claim)
    })
}

/// The receive loop's frame transport, also exercised with an always-ready input in tests.
trait NotificationSocket: Send {
    fn recv(
        &mut self,
    ) -> impl std::future::Future<Output = Option<Result<Message, axum::Error>>> + Send;
    fn send(
        &mut self,
        frame: Message,
    ) -> impl std::future::Future<Output = Result<(), axum::Error>> + Send;
}

impl NotificationSocket for WebSocket {
    async fn recv(&mut self) -> Option<Result<Message, axum::Error>> {
        WebSocket::recv(self).await
    }

    async fn send(&mut self, frame: Message) -> Result<(), axum::Error> {
        WebSocket::send(self, frame).await
    }
}

/// Send a close frame (best effort: the client may be gone already).
async fn close<W: NotificationSocket>(
    socket: &mut W,
    code: u16,
    reason: &'static str,
    every: std::time::Duration,
) {
    let _ = tokio::time::timeout(
        every,
        socket.send(Message::Close(Some(axum::extract::ws::CloseFrame {
            code,
            reason: reason.into(),
        }))),
    )
    .await;
}

/// The close reason once the subscriber may no longer read the topic.
const REVOKED: &str = "access to the topic was revoked";
/// The close reason once the subscriber's access to the topic could not be decided.
const UNDECIDED: &str = "access to the topic could not be checked; reconnect";
/// The close reason once notifications may have been missed: one was dropped (the subscriber
/// could not read it then, or its access check could not be made) and the subscriber may now
/// read the topic.
const RECONCILE: &str = "notifications may have been missed; reconnect and reconcile";
/// The close reason once the backlog overflowed.
const OVERFLOW: &str = "notification backlog overflow; reconnect and reconcile";

/// What a socket's access check was made for (see [`stream_notifications`]).
enum Due {
    /// The access timer.
    Tick,
    /// A notification to send.
    Event(Notification),
    /// A backlog overflow, and how many notifications it skipped.
    Lag(u64),
}

/// No access check in progress, typed as one `start` would start.
fn no_check<F>(_start: &impl Fn(Option<Arc<InForce>>) -> F) -> Option<(F, Due)> {
    None
}

/// The per-connection task: register a subscriber, forward every notification to the socket, and
/// clean up (drop the receiver ⇒ the hub prunes the topic on its next emit) when the socket closes.
/// `_claim` is the receive token's one open socket, released when this task ends.
///
/// Concurrency: a `tokio::select!` over the access timer, the next broadcast notification, the
/// access check in progress (at most one at a time, for the tick or the notification that is due)
/// and the next inbound socket message. Inbound frames from the client are drained (a
/// WebSocketChannel2023 receive socket is server→client only; we read solely to observe a Close /
/// a transport error so we can tear down promptly and not hold the subscription open). The socket
/// is read while an access check is in progress too, so a ping is answered (the pong goes out on
/// the next read) whether or not a check is running: when it is answered says nothing of an event.
///
/// The socket lives until the client closes it, its subscriber loses read access (1008), its
/// backlog overflows, its access cannot be checked on the timer, or notifications may have been
/// missed (each 1011): the receive token that opened it gates connecting only. What the
/// subscriber learns follows its current access:
/// - Every notification is checked (the WAC and ODRL gate) right before it is sent; one the
///   subscriber may not read is dropped. A Delete is checked against the rules in force when the
///   resource went ([`NotificationHub::notify_deleted`]); one they left out gets the
///   revocation close at the next point where it may read the topic, or on the timer. A backlog overflow is checked the same way before it
///   closes the socket (1011): while the subscriber may not read the topic, the overflow is
///   dropped as the events it stands for are.
/// - The socket is closed for lost access (1008) only by the access timer ([`ACCESS_RECHECK`],
///   the state's `access_recheck`), so neither the close nor its timing depends on an event the
///   subscriber may not read. A due tick takes priority over inbound frames and queued
///   notifications, dropping any running Event or Lag check and noting it as missed. Within
///   two periods of losing Read the socket closes: 1008 for a confirmed denial, or 1011 if
///   the timer check is undecided. Each check has at most one period; a slower check counts
///   as undecided and the client must resubscribe. Sending a notification or close frame
///   has one further period at most before the connection task ends.
/// - A check that cannot be made is neither a grant nor a denial. On the timer it closes the
///   socket (1011).
/// - A notification (or an overflow) that is dropped, because the subscriber may not read it or
///   its check could not be made, is noted as missed. From then on, the next point where the
///   subscriber may read the topic (a notification, or a tick) closes the socket (1011) for the
///   client to reconcile, instead of delivering: nothing is sent after a gap without saying so,
///   and a subscriber whose Read was restored before the next tick is still told it missed
///   something. An Event check spanning a tick therefore asks a reader to reconcile; a
///   dropped Lag check does too (RECONCILE, rather than OVERFLOW). A tick that becomes ready
///   while a finished but unpolled Event decision waits drops it too, and a reader gets RECONCILE.
///   A subscriber that may not read the topic at that point gets the revocation close
///   (1008) on the timer and is never told.
async fn stream_notifications<S: Store + 'static, W>(
    mut socket: W,
    state: Arc<NotifyState<S>>,
    topic: String,
    subscriber: Subscriber,
    origin: Option<String>,
    _claim: crate::notifications::SocketClaim,
) where
    W: NotificationSocket,
{
    let mut rx = state.hub.subscribe(&topic).await;
    let every = state.access_recheck;
    let mut recheck = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Each check is given one timer period at most, and one that has not answered by then is
    // undecided: a store that never answers cannot hold the socket past the next tick.
    let caller = subscriber.caller(origin.as_deref());
    let access = |rules| {
        Box::pin(tokio::time::timeout(
            every,
            state.read_access(&topic, &caller, rules),
        ))
    };
    // At most one check runs. A due tick drops an event/lag check and notes the gap,
    // so the timer's decision never waits behind notifications or inbound frames.
    let mut check = no_check(&access);
    // Whether a notification (or an overflow) was dropped since the socket opened.
    let mut missed = false;
    // Whether the resource was deleted while its rules left the subscriber out.
    let mut left_out = false;
    let mut preempted_lag = 0;

    loop {
        tokio::select! {
            // A ready timer and decision take priority over inbound frames and events.
            biased;
            // A due tick pre-empts an event/lag check. A timer check already running
            // finishes (or times out) before another tick starts.
            () = state.next_tick(&mut recheck), if !matches!(check, Some((_, Due::Tick))) => {
                #[cfg(test)]
                state.recheck_ticks.fetch_add(1, Ordering::SeqCst);
                if let Some((_, due)) = check.take() {
                    if let Due::Lag(skipped) = due {
                        preempted_lag += skipped;
                    }
                    missed = true;
                }
                check = Some((access(None), Due::Tick));
            }
            decided = async {
                match check.as_mut() {
                    Some((decision, _)) => decision.as_mut().await,
                    None => std::future::pending().await,
                }
            }, if check.is_some() => {
                let Some((_, due)) = check.take() else {
                    continue;
                };
                let decided = decided.unwrap_or(ReadAccess::Undecided);
                match (due, decided) {
                    // The rules inherited since may let it in; that it was left out ends the
                    // socket as it would have with the rules still there.
                    (Due::Tick | Due::Event(_), ReadAccess::Allowed) if left_out => {
                        close(&mut socket, 1008, REVOKED, every).await;
                        break;
                    }
                    (Due::Tick, ReadAccess::Allowed) if missed => {
                        if preempted_lag > 0 {
                            state.count_lag_close(preempted_lag);
                        }
                        close(&mut socket, 1011, RECONCILE, every).await;
                        break;
                    }
                    (Due::Tick, ReadAccess::Allowed) => {}
                    (Due::Tick, ReadAccess::Denied) => {
                        close(&mut socket, 1008, REVOKED, every).await;
                        break;
                    }
                    (Due::Tick, ReadAccess::Undecided) => {
                        close(&mut socket, 1011, UNDECIDED, every).await;
                        break;
                    }
                    (Due::Event(_), ReadAccess::Allowed) if missed => {
                        close(&mut socket, 1011, RECONCILE, every).await;
                        break;
                    }
                    (Due::Event(body), ReadAccess::Allowed) => {
                        if !matches!(
                            tokio::time::timeout(
                                every,
                                socket.send(Message::text(body.to_string()))
                            ).await,
                            Ok(Ok(()))
                        ) {
                            break; // the client went away mid-send
                        }
                    }
                    (Due::Lag(skipped), ReadAccess::Allowed) => {
                        state.count_lag_close(skipped);
                        // "internal error" / server overload — client reconnects
                        close(&mut socket, 1011, OVERFLOW, every).await;
                        break;
                    }
                    (Due::Event(delete), ReadAccess::Denied) if delete.rules.is_some() => {
                        left_out = true;
                    }
                    // Dropped, and noted: the next point where the subscriber may read the
                    // topic closes the socket for it to reconcile.
                    (Due::Event(_) | Due::Lag(_), ReadAccess::Denied | ReadAccess::Undecided) => {
                        missed = true;
                    }
                }
            }
            // An inbound socket message — only meaningful as a Close / error signal. Read while
            // a check is in progress too, so pings are answered meanwhile.
            inbound = socket.recv() => {
                match inbound {
                    Some(Ok(Message::Close(_))) | None => break, // clean close or stream end
                    Some(Ok(_)) => { /* ignore any client frame; receive socket is server→client */ }
                    Some(Err(_)) => break, // transport error — tear down
                }
            }
            // A notification for this topic: forwarded only while the subscriber may read the
            // topic; dropped otherwise.
            received = rx.recv(), if check.is_none() => {
                match received {
                    Ok(body) => check = Some((access(body.rules.clone()), Due::Event(body))),
                    // The buffer overran for this slow client: frames were dropped. Tell the client
                    // to reconcile by closing — it should re-subscribe + re-read (missed-update
                    // safety) — once it is known that it may read what it missed.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        #[cfg(test)]
                        state.lag_checks.fetch_add(1, Ordering::Relaxed);
                        check = Some((access(None), Due::Lag(skipped)));
                    }
                    // The sender was dropped (the topic channel went away) — nothing more will arrive.
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
    // `rx` drops here ⇒ the broadcast receiver count for `topic` decrements; the hub prunes a
    // now-0-receiver topic on its next emit. No explicit deregister call is needed — the registry is
    // self-cleaning, which is leak-free even if this task is cancelled.
}

/// `GET /.well-known/solid` — the storage-description / discovery document.
///
/// Advertises the notification subscription service + the supported channel type so a client can find
/// where to subscribe WITHOUT hardcoding the path. Unauthenticated (discovery is public, like a
/// storage description).
pub async fn storage_description_handler<S: Store>(
    State(state): State<Arc<NotifyState<S>>>,
    headers: HeaderMap,
) -> Response {
    use crate::lws::resources::negotiate;
    let Some(media) = negotiate(
        headers
            .get(axum::http::header::ACCEPT)
            .and_then(|v| v.to_str().ok()),
        &["application/ld+json", "text/turtle"],
    ) else {
        return (
            StatusCode::NOT_ACCEPTABLE,
            [(axum::http::header::VARY, "Accept")],
        )
            .into_response();
    };
    let description = if media == "text/turtle" {
        &state.description_turtle
    } else {
        &state.description_jsonld
    };
    let etag = description.etag.to_str().expect("valid description ETag");
    use crate::ldp::conditional::{
        evaluate_read, evaluate_read_guard, Precondition, ReadPrecondition,
    };
    let if_match = crate::entity_tag::field(&headers, axum::http::header::IF_MATCH);
    let if_none_match = crate::entity_tag::field(&headers, axum::http::header::IF_NONE_MATCH);
    let status =
        if evaluate_read_guard(if_match.as_deref(), None, etag, None) == Precondition::Failed {
            StatusCode::PRECONDITION_FAILED
        } else if evaluate_read(if_none_match.as_deref(), None, etag, None)
            == ReadPrecondition::NotModified
        {
            StatusCode::NOT_MODIFIED
        } else {
            StatusCode::OK
        };
    let body = if status == StatusCode::OK {
        description.body.clone()
    } else {
        bytes::Bytes::new()
    };
    let mut response = (status, body).into_response();
    response
        .headers_mut()
        .insert(axum::http::header::ETAG, description.etag.clone());
    for (name, value) in [
        (axum::http::header::CONTENT_TYPE, media.as_str()),
        (axum::http::header::VARY, "Accept"),
    ] {
        response
            .headers_mut()
            .insert(name, value.parse().expect("valid description header"));
    }
    response
}

/// The discovery `Link` header VALUES the LDP GET/HEAD handler can attach to a resource response so a
/// client can `HEAD` the resource and find the storage description (which lists the subscription
/// service). Returns `(rel, target)` pairs; the caller formats `<target>; rel="rel"`.
///
/// This is the single home for the discovery contract — both the well-known document and the LDP
/// `Link` headers point at the same storage description, so the two never drift.
pub fn link_headers(base_url: &str) -> Vec<(&'static str, String)> {
    let base = base_url.trim_end_matches('/');
    let storage_desc = format!("{base}{WELL_KNOWN_SOLID_PATH}");
    vec![
        // The resource is described by the storage description (which lists notification channels).
        ("describedby", storage_desc.clone()),
        // The Solid storage-description rel (the protocol's discovery anchor).
        (
            "http://www.w3.org/ns/solid/terms#storageDescription",
            storage_desc,
        ),
    ]
}

/// Minimal percent-encoding for a URL query VALUE. Encodes the characters that would otherwise break
/// the query (`&`, `=`, `#`, `?`, space, `%`) and the IRI scheme separators are left as-is since the
/// topic is a server-issued absolute IRI. (Deliberately not a general URL-encoder — see the note in
/// [`NotifyState::receive_from_url`].)
fn encode_query_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            // unreserved per RFC 3986 + the IRI chars common in an http(s) IRI we keep readable.
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b':' | b'/' => {
                out.push(b as char)
            }
            other => {
                out.push('%');
                out.push(hex_digit(other >> 4));
                out.push(hex_digit(other & 0x0f));
            }
        }
    }
    out
}

fn hex_digit(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        _ => (b'A' + (n - 10)) as char,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    use crate::store::{CompositeStore, InMemoryBlobStore, InMemorySparqClient};
    use axum::body::Bytes;

    const BASE: &str = "https://pod.example";
    const ALICE: &str = "https://alice.example/profile#me";
    const BOB: &str = "https://bob.example/profile#me";

    type TestStore = CompositeStore<InMemorySparqClient, InMemoryBlobStore>;

    /// Notification state over an EMPTY store — no ACL exists anywhere, so WAC denies every topic
    /// (fail-closed). Used by the URL-shaping tests and by the request-shape rejections, which are
    /// all decided before the WAC gate.
    fn state() -> Arc<NotifyState<TestStore>> {
        state_over(CompositeStore::new(
            InMemorySparqClient::new(),
            InMemoryBlobStore::new(),
        ))
    }

    fn state_over(store: TestStore) -> Arc<NotifyState<TestStore>> {
        Arc::new(NotifyState::new(Arc::new(LdpState::new(store, BASE))))
    }

    /// State whose store carries a root `.acl` granting exactly `owner` Read+Write+Control over the
    /// whole pod (`acl:default`), so `owner` inherits Read on any topic and every other WebID
    /// inherits nothing.
    async fn state_owned_by(owner: &str) -> Arc<NotifyState<TestStore>> {
        use crate::store::Store;
        let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let body = format!(
            r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#owner> a acl:Authorization;
         acl:agent <{owner}>;
         acl:accessTo <{BASE}/>;
         acl:default <{BASE}/>;
         acl:mode acl:Read, acl:Write, acl:Control."#
        );
        store
            .write(&format!("{BASE}/.acl"), Bytes::from(body), "text/turtle")
            .await
            .expect("seed root acl");
        state_over(store)
    }

    fn web_id_token(web_id: &str) -> VerifiedToken {
        VerifiedToken {
            web_id: Some(web_id.to_string()),
            ..VerifiedToken::default()
        }
    }

    fn subscribe_to(topic: &str) -> SubscriptionRequest {
        SubscriptionRequest {
            channel_type: Some(WEBSOCKET_CHANNEL_2023_TYPE.to_string()),
            topic: Some(topic.to_string()),
        }
    }

    #[test]
    fn receive_from_maps_https_to_wss() {
        let s = state();
        let url = s.receive_from_url("https://pod.example/a", "tok123");
        assert!(
            url.starts_with("wss://pod.example/.notifications/WebSocketChannel2023/receive?topic="),
            "{url}"
        );
        // The topic IRI round-trips (its reserved query chars are encoded).
        assert!(
            url.contains("https%3A%2F%2Fpod.example%2Fa") || url.contains("https://pod.example/a"),
            "{url}"
        );
        // The receive token is carried in the URL.
        assert!(url.contains("&token=tok123"), "{url}");
    }

    #[test]
    fn receive_from_maps_http_to_ws() {
        let s = Arc::new(NotifyState::new(Arc::new(LdpState::new(
            CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new()),
            "http://localhost:3000",
        ))));
        let url = s.receive_from_url("http://localhost:3000/a", "tok123");
        assert!(url.starts_with("ws://localhost:3000/"), "{url}");
    }

    #[test]
    fn subscription_service_url_is_absolute() {
        assert_eq!(
            state().subscription_service_url(),
            "https://pod.example/.notifications/WebSocketChannel2023/"
        );
    }

    #[test]
    fn link_headers_point_at_well_known() {
        let links = link_headers("https://pod.example");
        assert!(links
            .iter()
            .any(|(rel, t)| *rel == "describedby" && t == "https://pod.example/.well-known/solid"));
        assert!(links
            .iter()
            .any(|(rel, _)| rel.contains("storageDescription")));
    }

    #[test]
    fn encode_query_value_escapes_reserved() {
        // `&` and `=` and space and `#` must be encoded so they cannot break out of the query value.
        let e = encode_query_value("a&b=c d#e");
        assert!(!e.contains('&'));
        assert!(!e.contains(' '));
        assert!(!e.contains('#'));
        assert!(e.contains("%26") && e.contains("%3D") && e.contains("%20") && e.contains("%23"));
    }

    #[tokio::test]
    async fn subscribe_handler_rejects_anonymous() {
        let resp = subscribe_handler(
            State(state()),
            Extension(VerifiedToken::public()),
            HeaderMap::new(),
            Json(subscribe_to("https://pod.example/a")),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn subscribe_handler_accepts_authenticated_and_returns_receive_from() {
        let resp = subscribe_handler(
            State(state_owned_by(ALICE).await),
            Extension(web_id_token(ALICE)),
            HeaderMap::new(),
            Json(subscribe_to("https://pod.example/a")),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_to_string(resp).await;
        assert!(body.contains("\"receiveFrom\""), "{body}");
        assert!(
            body.contains("wss://pod.example/.notifications/WebSocketChannel2023/receive"),
            "{body}"
        );
        assert!(body.contains(WEBSOCKET_CHANNEL_2023_TYPE), "{body}");
    }

    // --- per-resource WAC on subscribe (the authorization gap this closes) ----------------------

    /// THE headline guard: an AUTHENTICATED WebID who is not granted `acl:Read` on another agent's
    /// resource cannot subscribe to it — so it never receives that resource's change notifications.
    #[tokio::test]
    async fn subscribe_handler_denies_authenticated_non_reader() {
        // Alice owns the pod; Bob is authenticated but holds nothing.
        let s = state_owned_by(ALICE).await;
        let resp = subscribe_handler(
            State(s.clone()),
            Extension(web_id_token(BOB)),
            HeaderMap::new(),
            Json(subscribe_to("https://pod.example/alice/secret")),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "an authenticated non-reader must not be able to subscribe to another agent's resource"
        );
        // And nothing was handed back that would let Bob connect anyway.
        let body = body_to_string(resp).await;
        assert!(
            !body.contains("receiveFrom"),
            "a denied subscribe must not hand back a receiveFrom URL: {body}"
        );
        // The topic has no channel either — a denied subscribe registers nothing.
        assert_eq!(
            s.hub
                .subscriber_count("https://pod.example/alice/secret")
                .await,
            0
        );
    }

    /// An off-pod topic is refused before WAC runs: the ancestor walk always ends at this pod's
    /// root, so without this check the root ACL's `acl:default` would grant Read on a foreign IRI.
    #[tokio::test]
    async fn subscribe_handler_rejects_off_pod_topic() {
        let s = state_owned_by(ALICE).await;
        for topic in [
            "https://elsewhere.example/a",
            "https://pod.example.evil/a",
            "https://pod.exampleX/a",
        ] {
            let resp = subscribe_handler(
                State(s.clone()),
                Extension(web_id_token(ALICE)),
                HeaderMap::new(),
                Json(subscribe_to(topic)),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{topic}");
        }
        // The pod's own root is on this storage.
        assert!(s.is_on_this_storage("https://pod.example/"));
    }

    /// A topic naming a linkset record (`X.meta`, in any case, with or without a query or
    /// fragment), the `/.lws/` service namespace, or a path through a dot segment has no
    /// canonical form, so it is answered exactly as one the caller may not watch — byte for byte
    /// the denial — and nothing is minted or registered for it.
    #[tokio::test]
    async fn subscribe_handler_refuses_a_reserved_topic_as_a_denial() {
        // Alice owns the pod, so nothing but the topic's own name refuses her.
        let s = state_owned_by(ALICE).await;
        let denied = body_to_string(topic_denied()).await;
        for topic in [
            "https://pod.example/alice/doc.meta",
            "https://pod.example/alice/DOC.META",
            "https://pod.example/alice/doc%2Emeta",
            "https://pod.example/.lws/grants/g1",
            "https://pod.example/.LWS/subscriptions/s1",
            "https://pod.example//.lws/grants/g1",
            // The query and fragment are dropped before the name is checked, as for an LDP
            // request, and a dot segment names no resource.
            "https://pod.example/alice/doc.meta?x",
            "https://pod.example/alice/doc.meta#x",
            "https://pod.example/.lws?x",
            "https://pod.example/a/../.lws/g",
            "https://pod.example/a/%2E%2E/.lws/g",
        ] {
            let resp = subscribe_handler(
                State(s.clone()),
                Extension(web_id_token(ALICE)),
                HeaderMap::new(),
                Json(subscribe_to(topic)),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{topic}");
            assert_eq!(body_to_string(resp).await, denied, "{topic}");
            assert_eq!(s.hub.subscriber_count(topic).await, 0, "{topic}");
        }
        // The same owner subscribing to an ordinary topic is answered with a channel, so it is
        // the name that refuses, not the caller.
        let resp = subscribe_handler(
            State(s.clone()),
            Extension(web_id_token(ALICE)),
            HeaderMap::new(),
            Json(subscribe_to("https://pod.example/alice/doc")),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    /// Every reserved form is refused by the one canonical form, and an ordinary topic's
    /// canonical form drops its query and fragment as `parse_target` does.
    #[test]
    fn a_topic_has_one_canonical_form() {
        let s = state();
        for topic in [
            "https://pod.example/alice/doc.meta?x",
            "https://pod.example/alice/doc.meta#x",
            "https://pod.example/.lws?x",
            "https://pod.example/a/../.lws/g",
            "https://pod.example/a/./b",
            "https://pod.example/a/%2e/b",
            "https://pod.example/a//b",
        ] {
            assert!(
                matches!(s.canonical_topic(topic), Err(TopicRefusal::NotAResource)),
                "{topic}"
            );
        }
        assert!(matches!(
            s.canonical_topic("https://elsewhere.example/a"),
            Err(TopicRefusal::OffStorage)
        ));
        for topic in [
            "https://pod.example/alice/doc",
            "https://pod.example/alice/doc?x",
            "https://pod.example/alice/doc#x",
            "https://pod.example/alice/doc?x#y",
        ] {
            assert_eq!(
                s.canonical_topic(topic).ok().as_deref(),
                Some("https://pod.example/alice/doc"),
                "{topic}"
            );
        }
    }

    /// A subscription is authorized, answered, bound into its receive token and dispatched under
    /// the topic's canonical form: a topic sent with a query is the resource's own topic, and the
    /// receive endpoint takes it under that form too, while a reserved topic never passes its
    /// token check.
    #[tokio::test]
    async fn a_subscription_is_bound_to_the_canonical_topic() {
        use tower::ServiceExt;
        let s = state_owned_by(ALICE).await;
        let canonical = "https://pod.example/alice/doc";
        let resp = subscribe_handler(
            State(s.clone()),
            Extension(web_id_token(ALICE)),
            HeaderMap::new(),
            Json(subscribe_to("https://pod.example/alice/doc?x#y")),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_to_string(resp).await).unwrap();
        assert_eq!(body["topic"], canonical);
        let receive_from = body["receiveFrom"].as_str().unwrap();
        let token = receive_from.split("&token=").nth(1).unwrap();
        assert!(
            receive_from.contains(&format!("?topic={}&", encode_query_value(canonical))),
            "{receive_from}"
        );
        // The token is bound to the canonical topic, not to the form sent.
        assert_eq!(
            s.hub.authorize_receive_token(token, canonical).await,
            Some(ALICE.into())
        );
        let app = axum::Router::new()
            .route(RECEIVE_PATH, axum::routing::get(receive_handler))
            .with_state(s.clone());
        let receive = |topic: &str, token: &str| {
            let uri = format!(
                "{RECEIVE_PATH}?topic={}&token={}",
                encode_query_value(topic),
                encode_query_value(token)
            );
            let app = app.clone();
            async move {
                app.oneshot(
                    axum::http::Request::builder()
                        .uri(uri)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
            }
        };
        // The same topic with a query passes the token and WAC gates: what refuses it is only the
        // missing upgrade.
        let status = receive("https://pod.example/alice/doc?x", token).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED);
        assert_ne!(status, StatusCode::FORBIDDEN);
        // A reserved topic never passes the token check, whatever token is sent.
        let reserved = s
            .hub
            .mint_receive_token(ALICE, "https://pod.example/.lws")
            .await;
        assert_eq!(
            receive("https://pod.example/.lws?x", &reserved).await,
            StatusCode::UNAUTHORIZED
        );
    }

    /// Fail-closed: with NO ACL anywhere, even an authenticated caller is denied (WAC grants nothing
    /// by default) — the gate is not "allow unless explicitly denied".
    #[tokio::test]
    async fn subscribe_handler_denies_when_no_acl_exists() {
        let resp = subscribe_handler(
            State(state()),
            Extension(web_id_token(ALICE)),
            HeaderMap::new(),
            Json(subscribe_to("https://pod.example/a")),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    /// Existence non-disclosure (`research/lws-design-records.md` §6): the denial is decided from the
    /// ACL chain alone, so a non-reader gets the SAME response for a topic that EXISTS and one that
    /// does not — subscribe adds no new existence oracle on the topic IRI.
    #[tokio::test]
    async fn subscribe_denial_does_not_disclose_topic_existence() {
        use crate::store::Store;
        let s = state_owned_by(ALICE).await;
        // Create one of the two topics; leave the other absent.
        s.ldp
            .store
            .write(
                "https://pod.example/alice/exists",
                Bytes::from("<a> <b> <c> ."),
                "text/turtle",
            )
            .await
            .expect("seed topic");

        let mut seen = Vec::new();
        for topic in [
            "https://pod.example/alice/exists",
            "https://pod.example/alice/absent",
        ] {
            let resp = subscribe_handler(
                State(s.clone()),
                Extension(web_id_token(BOB)),
                HeaderMap::new(),
                Json(subscribe_to(topic)),
            )
            .await;
            seen.push((resp.status(), body_to_string(resp).await));
        }
        assert_eq!(
            seen[0], seen[1],
            "the denial for an existing topic must be byte-identical to the denial for a missing one"
        );
    }

    /// The receive seam stays in lock-step: a token minted while the subscriber HELD read is refused
    /// once the grant is revoked, rather than remaining a bearer for the rest of its TTL.
    #[tokio::test]
    async fn receive_handler_rejects_token_whose_grant_was_revoked() {
        use crate::store::Store;
        let s = state_owned_by(BOB).await;
        let topic = "https://pod.example/shared";
        // Bob holds Read via the root ACL, so subscribe succeeds and mints a token.
        let token = s.hub.mint_receive_token(BOB, topic).await;
        assert!(s
            .deny_unless_may_read(topic, &Subscriber::from(BOB).caller(None))
            .await
            .is_none());

        // The owner rewrites the root ACL, revoking Bob.
        s.ldp
            .store
            .write(
                &format!("{BASE}/.acl"),
                Bytes::from(format!(
                    r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#owner> a acl:Authorization;
         acl:agent <{ALICE}>;
         acl:accessTo <{BASE}/>;
         acl:default <{BASE}/>;
         acl:mode acl:Read, acl:Write, acl:Control."#
                )),
                "text/turtle",
            )
            .await
            .expect("rewrite root acl");

        // The token itself is still structurally valid...
        assert!(s.hub.validate_receive_token(&token, topic).await);
        // ...but the receive handler itself re-runs the WAC check and now refuses Bob. Driving the
        // real route (no upgrade headers) means the handler's own gate must answer: without it the
        // request would fall through to the WebSocket extractor's rejection instead of 403.
        use tower::ServiceExt;
        let app = axum::Router::new()
            .route(RECEIVE_PATH, axum::routing::get(receive_handler))
            .with_state(s.clone());
        let uri = format!(
            "{RECEIVE_PATH}?topic={}&token={}",
            encode_query_value(topic),
            encode_query_value(&token)
        );
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .uri(uri)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "a revoked grant must not be replayable through a still-unexpired receive token"
        );
    }

    /// With the opt-in ODRL gate attached, an ODRL deny overrides a WAC grant on the notification
    /// gate exactly as it does on GET, so a reader refused by policy cannot watch the resource.
    #[cfg(all(feature = "odrl-authz", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn odrl_deny_overrides_wac_grant_on_the_notification_gate() {
        use crate::authz::odrl::{OdrlGate, OdrlVerdict};
        use crate::store::Store;
        struct DenyAll;
        impl OdrlGate for DenyAll {
            fn decide_read(&self, _: &str, _: Option<&str>) -> OdrlVerdict {
                OdrlVerdict::Deny
            }
        }
        let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        store
            .write(
                &format!("{BASE}/.acl"),
                Bytes::from(format!(
                    r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#owner> a acl:Authorization; acl:agent <{ALICE}>; acl:accessTo <{BASE}/>;
         acl:default <{BASE}/>; acl:mode acl:Read, acl:Write, acl:Control."#
                )),
                "text/turtle",
            )
            .await
            .expect("seed root acl");
        // WAC alone grants Alice Read (see `subscribe_handler_accepts_authenticated_...`); the
        // attached gate must still refuse her.
        let mut ldp = LdpState::new(store, BASE);
        ldp.odrl_gate = Some(Arc::new(DenyAll));
        let state = Arc::new(NotifyState::new(Arc::new(ldp)));
        let denial = state
            .deny_unless_may_read(
                "https://pod.example/a",
                &Subscriber::from(ALICE).caller(None),
            )
            .await;
        assert_eq!(denial.map(|r| r.status()), Some(StatusCode::FORBIDDEN));
    }

    /// The token's WebID binding is what the receive-side WAC check reads — it must come back
    /// exactly as minted, and only for the bound topic.
    #[tokio::test]
    async fn authorize_receive_token_returns_the_bound_web_id() {
        let hub = NotificationHub::new();
        let topic = "https://pod.example/a";
        let token = hub.mint_receive_token(BOB, topic).await;
        assert_eq!(
            hub.authorize_receive_token(&token, topic).await,
            Some(BOB.into())
        );
        assert_eq!(
            hub.authorize_receive_token(&token, "https://pod.example/b")
                .await,
            None,
            "a token bound to another topic must yield no identity"
        );
    }

    #[tokio::test]
    async fn subscribe_handler_rejects_wrong_channel_type() {
        let resp = subscribe_handler(
            State(state()),
            Extension(web_id_token(ALICE)),
            HeaderMap::new(),
            Json(SubscriptionRequest {
                channel_type: Some("http://example/OtherChannel".to_string()),
                topic: Some("https://pod.example/a".to_string()),
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn subscribe_handler_rejects_missing_topic() {
        let resp = subscribe_handler(
            State(state()),
            Extension(web_id_token(ALICE)),
            HeaderMap::new(),
            Json(SubscriptionRequest {
                channel_type: None,
                topic: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn storage_description_advertises_subscription_service() {
        use tower::ServiceExt;
        let mut state = state();
        let mut service = crate::describe::entry(
            "notifications",
            &format!("{}SolidNotificationService", crate::describe::SSD),
            state.subscription_service_url(),
        );
        service.extras.insert(
            format!("{}channelType", crate::describe::NOTIFY),
            json!({"@id": WEBSOCKET_CHANNEL_2023_TYPE}),
        );
        Arc::get_mut(&mut state).unwrap().catalog.service(service);
        let state = Arc::new(NotifyState::with_catalog(
            state.ldp.clone(),
            state.catalog.clone(),
        ));
        let app = axum::Router::new()
            .route(
                SUBSCRIPTION_PATH,
                axum::routing::post(subscribe_handler::<TestStore>),
            )
            .route(
                WELL_KNOWN_SOLID_PATH,
                axum::routing::get(storage_description_handler::<TestStore>),
            )
            .with_state(state);
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .uri(WELL_KNOWN_SOLID_PATH)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = body_to_string(resp).await;
        assert!(body.contains("SolidNotificationService"), "{body}");
        assert!(body.contains(WEBSOCKET_CHANNEL_2023_TYPE), "{body}");
        assert!(
            body.contains("https://pod.example/.notifications/WebSocketChannel2023/"),
            "{body}"
        );
    }

    /// A root ACL granting `owner` every mode and `reader` Read alone, over the whole pod.
    fn acl_with_reader(owner: &str, reader: Option<&str>) -> String {
        let mut acl = format!(
            r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
<#owner> a acl:Authorization;
         acl:agent <{owner}>;
         acl:accessTo <{BASE}/>;
         acl:default <{BASE}/>;
         acl:mode acl:Read, acl:Write, acl:Control."#
        );
        if let Some(reader) = reader {
            acl.push_str(&format!(
                r#"
<#reader> a acl:Authorization;
         acl:agent <{reader}>;
         acl:accessTo <{BASE}/>;
         acl:default <{BASE}/>;
         acl:mode acl:Read."#
            ));
        }
        acl
    }

    /// State whose root ACL is [`acl_with_reader`]`(ALICE, Some(BOB))`, checking an open socket's
    /// access every `every`.
    async fn state_with_reader(every: std::time::Duration) -> Arc<NotifyState<TestStore>> {
        reader_state_over(
            CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new()),
            every,
        )
        .await
    }

    /// [`state_with_reader`] over `store`.
    async fn reader_state_over<S: crate::store::Store>(
        store: S,
        every: std::time::Duration,
    ) -> Arc<NotifyState<S>> {
        store
            .write(
                &format!("{BASE}/.acl"),
                Bytes::from(acl_with_reader(ALICE, Some(BOB))),
                "text/turtle",
            )
            .await
            .expect("seed root acl");
        let ldp = Arc::new(LdpState::new(store, BASE));
        Arc::new(NotifyState::new(ldp).rechecking_every(every))
    }

    /// Take Bob's Read away.
    async fn revoke_bob<S: crate::store::Store>(s: &NotifyState<S>) {
        s.ldp
            .store
            .write(
                &format!("{BASE}/.acl"),
                Bytes::from(acl_with_reader(ALICE, None)),
                "text/turtle",
            )
            .await
            .expect("rewrite root acl");
    }

    /// Serve the receive endpoint over `s` on a local port.
    async fn serve_receive<S: crate::store::Store + 'static>(
        s: Arc<NotifyState<S>>,
    ) -> std::net::SocketAddr {
        let app = axum::Router::new()
            .route(RECEIVE_PATH, axum::routing::get(receive_handler))
            .with_state(s);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.ok() });
        addr
    }

    type Socket = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    /// Connect to the receive endpoint at `addr` for `topic` with `token`; the handshake's
    /// status when it is refused.
    async fn connect(addr: std::net::SocketAddr, topic: &str, token: &str) -> Result<Socket, u16> {
        let url = format!(
            "ws://{addr}{RECEIVE_PATH}?topic={}&token={}",
            encode_query_value(topic),
            encode_query_value(token)
        );
        match tokio_tungstenite::connect_async(url).await {
            Ok((ws, _)) => Ok(ws),
            Err(tokio_tungstenite::tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
            Err(e) => panic!("connect: {e}"),
        }
    }

    /// Wait until `topic` has `n` sockets registered.
    async fn registered<S: crate::store::Store>(s: &NotifyState<S>, topic: &str, n: usize) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while s.hub.subscriber_count(topic).await != n {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("socket registered");
    }

    /// The next frame within `within`, if any: `Some(Ok(text))` or `Some(Err((code, reason)))`
    /// for a close.
    async fn next_frame(
        ws: &mut Socket,
        within: std::time::Duration,
    ) -> Option<Result<String, (u16, String)>> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message as M;
        let frame = tokio::time::timeout(within, ws.next()).await.ok()??.ok()?;
        Some(match frame {
            M::Text(t) => Ok(t.to_string()),
            M::Close(Some(c)) => Err((u16::from(c.code), c.reason.to_string())),
            M::Close(None) => Err((0, String::new())),
            other => panic!("unexpected frame {other:?}"),
        })
    }

    /// The access timer, in tests: an hour, so it ticks only when the test says
    /// ([`NotifyState::tick_now`]).
    const BY_HAND: std::time::Duration = std::time::Duration::from_secs(3600);

    /// How long a test waits to see that nothing is sent.
    const QUIET: std::time::Duration = std::time::Duration::from_millis(400);

    /// A socket whose subscriber loses Read hears nothing more, and is closed by its access
    /// timer, not by the next event: an event on the topic it may no longer read neither reaches
    /// it nor moves when, or why, it is closed. The timer is driven by hand, so its phase is the
    /// test's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_revoked_socket_is_closed_by_its_timer_not_by_an_event() {
        let s = state_with_reader(BY_HAND).await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        // Read held: an event is delivered.
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        let frame = next_frame(&mut ws, std::time::Duration::from_secs(2)).await;
        assert!(matches!(frame, Some(Ok(_))), "{frame:?}");
        revoke_bob(&s).await;
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        // Nothing follows the event: neither the notification nor a close.
        assert_eq!(
            next_frame(&mut ws, QUIET).await,
            None,
            "an event the subscriber may not read moved what it was sent"
        );
        // The timer closes it.
        s.tick_now();
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
            Some(Err((1008, REVOKED.to_string())))
        );
    }

    /// A backlog overflow is a signal of events: while the subscriber may not read the topic,
    /// it is not told of one (no `1011`), and the socket is closed by the access timer as for
    /// any event it may not read.
    #[tokio::test(flavor = "current_thread")]
    async fn an_overflow_the_subscriber_may_not_read_is_not_told() {
        let s = state_with_reader(BY_HAND).await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        revoke_bob(&s).await;
        // Past the topic's buffer before the socket's task can drain it.
        for _ in 0..(super::super::TOPIC_BUFFER + 1) {
            s.hub
                .notify(&topic, crate::notifications::ActivityType::Update, None)
                .await;
        }
        assert_eq!(
            next_frame(&mut ws, QUIET).await,
            None,
            "told of an overflow it may not read"
        );
        s.tick_now();
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
            Some(Err((1008, REVOKED.to_string()))),
        );
    }

    /// The receive token gates connecting only: a socket opened within its window stays open
    /// past it, and is delivered to. A token that has expired never connects again, even with
    /// its expiry moved later.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_open_socket_outlives_its_token_which_never_connects_again() {
        let s = state_with_reader(std::time::Duration::from_secs(60)).await;
        let topic = format!("{BASE}/doc");
        let ttl = std::time::Duration::from_millis(400);
        let token = s.hub.mint_receive_token_for(BOB, &topic, ttl).await;
        let addr = serve_receive(s.clone()).await;
        let mut ws = connect(addr, &topic, &token).await.expect("connects");
        registered(&s, &topic, 1).await;
        tokio::time::sleep(ttl * 2).await;
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_millis(300)).await,
            None,
            "the socket was closed when its token expired"
        );
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        let frame = next_frame(&mut ws, std::time::Duration::from_secs(2)).await;
        assert!(matches!(frame, Some(Ok(_))), "{frame:?}");
        assert_eq!(connect(addr, &topic, &token).await.err(), Some(401));
        // Its expiry moved later: the token stays expired.
        s.hub
            .receive_tokens
            .lock()
            .await
            .get_mut(&token)
            .expect("binding kept")
            .expiry
            .at = std::time::Instant::now() + std::time::Duration::from_secs(60);
        assert_eq!(connect(addr, &topic, &token).await.err(), Some(401));
        registered(&s, &topic, 1).await;
    }

    /// State over a store whose reads can fail on demand, and the store.
    async fn faulting_state() -> (
        Arc<NotifyState<crate::lws::test_store::FlakyStore>>,
        crate::lws::test_store::FlakyStore,
    ) {
        let store = crate::lws::test_store::FlakyStore::new();
        (reader_state_over(store.clone(), BY_HAND).await, store)
    }

    /// A socket open for `topic` to Bob over `s`.
    async fn open_for_bob<S: crate::store::Store + 'static>(
        s: &Arc<NotifyState<S>>,
        topic: &str,
    ) -> Socket {
        open_for(s, topic, BOB).await
    }

    async fn open_for<S: crate::store::Store + 'static>(
        s: &Arc<NotifyState<S>>,
        topic: &str,
        web_id: &str,
    ) -> Socket {
        let open = s.hub.subscriber_count(topic).await;
        let token = s.hub.mint_receive_token(web_id, topic).await;
        let addr = serve_receive(s.clone()).await;
        let ws = connect(addr, topic, &token).await.expect("connects");
        registered(s, topic, open + 1).await;
        ws
    }

    /// A Delete is told by the rules in force when the resource went, though they went with it:
    /// to a subscriber who could read it only by its own rules, and not to one whom those rules
    /// left out, though the rules inherited since would let it in.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_delete_is_told_by_the_rules_that_went_with_the_resource() {
        const CAROL: &str = "https://carol.example/profile#me";
        let within = std::time::Duration::from_secs(2);
        for (path, trash) in [("/doc", false), ("/doc", true), ("/box/", false)] {
            let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new())
                .with_history(crate::store::history::HistoryConfig {
                    trash,
                    ..Default::default()
                })
                .unwrap();
            let s = reader_state_over(store, BY_HAND).await;
            let topic = format!("{BASE}{path}");
            for iri in [format!("{BASE}/"), topic.clone()] {
                let body = Bytes::new();
                s.ldp.store.write(&iri, body, "text/turtle").await.unwrap();
            }
            // Bob reads by the inherited rules, until the resource gets rules of its own.
            let mut bob = open_for_bob(&s, &topic).await;
            let mut member = open_for_bob(&s, &format!("{BASE}/")).await;
            let own = acl_with_reader(ALICE, Some(CAROL))
                .replace(&format!("{BASE}/>"), &format!("{topic}>"));
            s.ldp
                .store
                .write(&format!("{topic}.acl"), Bytes::from(own), "text/turtle")
                .await
                .unwrap();
            let mut carol = open_for(&s, &topic, CAROL).await;

            let gone = crate::ldp::handler::delete_handler(
                State(s.ldp.clone()),
                Extension(web_id_token(ALICE)),
                path.parse().unwrap(),
                HeaderMap::new(),
            )
            .await
            .unwrap();
            assert_eq!(gone.status(), StatusCode::NO_CONTENT, "{path}");
            let frame = next_frame(&mut carol, within).await;
            let told = matches!(&frame, Some(Ok(t)) if t.contains("\"type\":\"Delete\""));
            assert!(told, "{path} trash={trash}: {frame:?}");
            assert_eq!(next_frame(&mut bob, QUIET).await, None, "{path}");
            // The container's subscribers are told by the container's rules, which let Bob read.
            let frame = next_frame(&mut member, within).await;
            let told = matches!(&frame, Some(Ok(t)) if t.contains("\"type\":\"Remove\""));
            assert!(told, "{path} trash={trash}: {frame:?}");
            // The timer closes both: the inherited rules leave Carol out, and Bob is not told
            // that anything happened while he could not read.
            for ws in [&mut bob, &mut carol] {
                // Each tick goes to one of the three open sockets.
                let mut frame = None;
                for _ in 0..40 {
                    s.tick_now();
                    frame = next_frame(ws, within / 40).await;
                    if frame.is_some() {
                        break;
                    }
                }
                assert_eq!(frame, Some(Err((1008, REVOKED.to_string()))), "{path}");
            }
        }
    }

    /// The same under ACP: Carol read the document by its own ACR alone, which kept Bob out.
    #[cfg(all(feature = "acp", not(target_arch = "wasm32")))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_delete_is_told_by_the_acr_that_went_with_the_resource() {
        const CAROL: &str = "https://carol.example/profile#me";
        let within = std::time::Duration::from_secs(2);
        let acr = |who: &str, modes: &str, bob: &str| {
            format!(
                "@prefix acp: <http://www.w3.org/ns/solid/acp#>.\n\
                 @prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
                 <> acp:accessControl <#c>, <#b>; acp:memberAccessControl <#c>, <#b>.\n\
                 <#c> acp:apply [ acp:allow {modes}; acp:anyOf [ acp:agent <{who}> ] ].\n\
                 <#b> acp:apply [ acp:{bob} acl:Read; acp:anyOf [ acp:agent <{BOB}> ] ]."
            )
        };
        let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        let topic = format!("{BASE}/doc");
        let all = "acl:Read, acl:Write, acl:Control";
        for (iri, body) in [
            (format!("{BASE}/"), String::new()),
            (format!("{BASE}/.acr"), acr(ALICE, all, "allow")),
            (topic.clone(), String::new()),
        ] {
            let body = Bytes::from(body);
            store.write(&iri, body, "text/turtle").await.unwrap();
        }
        let mut ldp = LdpState::new(store, BASE);
        ldp.set_access_control(AccessControl::from_setting("acp", 8, 300).unwrap());
        let s = Arc::new(NotifyState::new(Arc::new(ldp)).rechecking_every(BY_HAND));
        let mut bob = open_for_bob(&s, &topic).await;
        let own = Bytes::from(acr(CAROL, "acl:Read", "deny"));
        let iri = format!("{topic}.acr");
        s.ldp.store.write(&iri, own, "text/turtle").await.unwrap();
        let mut carol = open_for(&s, &topic, CAROL).await;

        let gone = crate::ldp::handler::delete_handler(
            State(s.ldp.clone()),
            Extension(web_id_token(ALICE)),
            "/doc".parse().unwrap(),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(gone.status(), StatusCode::NO_CONTENT);
        let frame = next_frame(&mut carol, within).await;
        let told = matches!(&frame, Some(Ok(t)) if t.contains("\"type\":\"Delete\""));
        assert!(told, "{frame:?}");
        assert_eq!(next_frame(&mut bob, QUIET).await, None);
    }

    /// The Delete of an access-control document is told to who had Control by its last rules, not to
    /// who only had Read, and its `Debug` text names nobody those rules name.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_deleted_acl_is_told_to_who_had_control() {
        const CAROL: &str = "https://carol.example/profile#me";
        let within = std::time::Duration::from_secs(2);
        let s = state_with_reader(BY_HAND).await;
        let (doc, topic) = (format!("{BASE}/doc"), format!("{BASE}/doc.acl"));
        let store = |iri: String, body: String| {
            let s = s.clone();
            async move { s.ldp.store.write(&iri, Bytes::from(body), "text/turtle").await.unwrap() }
        };
        let rules = |owner, reader| {
            acl_with_reader(owner, reader).replace(&format!("{BASE}/>"), &format!("{doc}>"))
        };
        store(doc.clone(), String::new()).await;
        store(topic.clone(), rules(CAROL, None)).await;
        let mut carol = open_for(&s, &topic, CAROL).await;
        store(topic.clone(), rules(ALICE, Some(CAROL))).await;
        let mut alice = open_for(&s, &topic, ALICE).await;
        let mut raw = s.hub.subscribe(&topic).await;

        let gone = crate::ldp::handler::delete_handler(
            State(s.ldp.clone()),
            Extension(web_id_token(ALICE)),
            "/doc.acl".parse().unwrap(),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(gone.status(), StatusCode::NO_CONTENT);
        let frame = next_frame(&mut alice, within).await;
        let told = matches!(&frame, Some(Ok(t)) if t.contains("\"type\":\"Delete\""));
        assert!(told, "{frame:?}");
        assert_eq!(next_frame(&mut carol, QUIET).await, None);
        let printed = format!("{:?}", raw.recv().await.unwrap());
        assert!(printed.contains("doc.acl") && !printed.contains("example/profile"), "{printed}");
    }

    /// An access check the timer cannot make is no denial: the socket is closed `1011`, not
    /// `1008`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_timer_check_that_fails_closes_as_a_fault() {
        let (s, store) = faulting_state().await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        store
            .fail_meta
            .store(true, std::sync::atomic::Ordering::SeqCst);
        s.tick_now();
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
            Some(Err((1011, UNDECIDED.to_string())))
        );
    }

    /// An event whose access check cannot be made is dropped, not sent, and noted: at the
    /// next tick where the subscriber may read the topic, the socket is closed `1011` for the
    /// client to reconcile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_event_that_could_not_be_checked_asks_a_reader_to_reconcile() {
        let (s, store) = faulting_state().await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        store
            .fail_meta
            .store(true, std::sync::atomic::Ordering::SeqCst);
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        assert_eq!(
            next_frame(&mut ws, QUIET).await,
            None,
            "an event that could not be checked was sent"
        );
        store
            .fail_meta
            .store(false, std::sync::atomic::Ordering::SeqCst);
        s.tick_now();
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
            Some(Err((1011, RECONCILE.to_string())))
        );
    }

    /// A subscriber that may not read the topic is never told an event went unchecked: at the
    /// next tick it is closed as one whose access was revoked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_event_that_could_not_be_checked_is_not_told_to_a_non_reader() {
        let (s, store) = faulting_state().await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        store
            .fail_meta
            .store(true, std::sync::atomic::Ordering::SeqCst);
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        assert_eq!(next_frame(&mut ws, QUIET).await, None);
        store
            .fail_meta
            .store(false, std::sync::atomic::Ordering::SeqCst);
        revoke_bob(&s).await;
        s.tick_now();
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
            Some(Err((1008, REVOKED.to_string())))
        );
    }

    /// Review of #7174: after an event whose check could not be made was dropped and noted,
    /// later events were still delivered until the next tick, so the client saw a stream with
    /// a gap in it and no signal. The next event the subscriber may read closes the socket for
    /// it to reconcile, instead of being delivered.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_event_after_a_missed_one_asks_to_reconcile_instead() {
        let (s, store) = faulting_state().await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        store
            .fail_meta
            .store(true, std::sync::atomic::Ordering::SeqCst);
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        assert_eq!(next_frame(&mut ws, QUIET).await, None);
        store
            .fail_meta
            .store(false, std::sync::atomic::Ordering::SeqCst);
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
            Some(Err((1011, RECONCILE.to_string()))),
            "an event was delivered after one was missed"
        );
    }

    /// Review of #7174: an event dropped while the subscriber's Read was revoked was never
    /// signalled once Read was restored before the next tick: the socket carried on with a gap
    /// in it. A dropped event is noted whatever dropped it, and the next tick where the
    /// subscriber may read the topic closes the socket for it to reconcile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_event_dropped_while_revoked_is_signalled_once_read_is_back() {
        let s = state_with_reader(BY_HAND).await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        revoke_bob(&s).await;
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        assert_eq!(next_frame(&mut ws, QUIET).await, None);
        // Read restored before the timer ticks.
        s.ldp
            .store
            .write(
                &format!("{BASE}/.acl"),
                Bytes::from(acl_with_reader(ALICE, Some(BOB))),
                "text/turtle",
            )
            .await
            .expect("restore root acl");
        s.tick_now();
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
            Some(Err((1011, RECONCILE.to_string())))
        );
    }

    /// Review of #7174: a receive token connected any number of sockets at once within its
    /// window. It has one open at a time: a second connect while the first is open is refused
    /// as an invalid token is (`401`), another token connects meanwhile, and the token
    /// reconnects once its socket has closed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_receive_token_has_one_socket_open_at_a_time() {
        let s = state_with_reader(BY_HAND).await;
        let topic = format!("{BASE}/doc");
        let token = s.hub.mint_receive_token(BOB, &topic).await;
        let addr = serve_receive(s.clone()).await;
        let mut first = connect(addr, &topic, &token).await.expect("connects");
        registered(&s, &topic, 1).await;
        assert_eq!(connect(addr, &topic, &token).await.err(), Some(401));
        let other = s.hub.mint_receive_token(BOB, &topic).await;
        let _other = connect(addr, &topic, &other).await.expect("connects");
        registered(&s, &topic, 2).await;
        first.close(None).await.expect("closed");
        registered(&s, &topic, 1).await;
        let mut again = None;
        for _ in 0..100 {
            match connect(addr, &topic, &token).await {
                Ok(ws) => {
                    again = Some(ws);
                    break;
                }
                Err(401) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                Err(status) => panic!("reconnect: {status}"),
            }
        }
        assert!(
            again.is_some(),
            "the token did not reconnect after its socket closed"
        );
        registered(&s, &topic, 2).await;
    }

    /// Review of #7174: the access check of an event ran on the socket's own task, so a ping
    /// went unanswered while it ran, and when the pong came back said that an event was being
    /// checked. Pings are answered while a check is in progress.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_ping_is_answered_while_an_access_check_runs() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as M;
        let (s, store) = faulting_state().await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *store.hold_next_meta.lock().unwrap() = Some(gate.clone());
        s.hub
            .notify(&topic, crate::notifications::ActivityType::Update, None)
            .await;
        // The event's check is held in the store.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while store.hold_next_meta.lock().unwrap().is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the check started");
        ws.send(M::Ping(b"p".to_vec().into())).await.expect("ping");
        let pong = tokio::time::timeout(std::time::Duration::from_secs(2), ws.next())
            .await
            .expect("the ping was answered while the check ran");
        assert!(
            matches!(pong, Some(Ok(M::Pong(ref p))) if p.as_ref() == b"p"),
            "{pong:?}"
        );
        gate.add_permits(1);
        let frame = next_frame(&mut ws, std::time::Duration::from_secs(2)).await;
        assert!(matches!(frame, Some(Ok(_))), "{frame:?}");
    }

    /// Review of #7183: an access check that never answered held the socket's task for good,
    /// so its timer never ticked again and a revocation was never acted on. A check is given
    /// one timer period, and one that has not answered by then is undecided (`1011`).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_check_that_never_answers_is_undecided_after_a_period() {
        let store = crate::lws::test_store::FlakyStore::new();
        let s = reader_state_over(store.clone(), std::time::Duration::from_millis(300)).await;
        let topic = format!("{BASE}/doc");
        let mut ws = open_for_bob(&s, &topic).await;
        // The next check's store read never answers.
        *store.hold_next_meta.lock().unwrap() = Some(Arc::new(tokio::sync::Semaphore::new(0)));
        assert_eq!(
            next_frame(&mut ws, std::time::Duration::from_secs(3)).await,
            Some(Err((1011, UNDECIDED.to_string())))
        );
    }

    /// A due tick replaces an event or lag check, and the dropped work is reconciled.
    #[tokio::test(flavor = "current_thread")]
    async fn a_tick_preempts_event_and_lag_checks() {
        for (lag, revoked) in [(false, false), (true, false), (true, true)] {
            let (s, store) = faulting_state().await;
            let topic = format!("{BASE}/doc");
            let mut ws = open_for_bob(&s, &topic).await;
            let gate = Arc::new(tokio::sync::Semaphore::new(0));
            *store.hold_next_meta.lock().unwrap() = Some(gate);
            let count = if lag {
                super::super::TOPIC_BUFFER + 1
            } else {
                1
            };
            // Fill the buffer before the connection task can consume it.
            tokio::task::unconstrained(async {
                for _ in 0..count {
                    s.hub
                        .notify(&topic, crate::notifications::ActivityType::Update, None)
                        .await;
                }
            })
            .await;
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while store.hold_next_meta.lock().unwrap().is_some() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("event/lag check started");
            assert_eq!(s.lag_checks.load(Ordering::Relaxed), u64::from(lag));
            if revoked {
                revoke_bob(&s).await;
            }
            s.tick_now();
            assert_eq!(
                next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
                Some(Err(if revoked {
                    (1008, REVOKED.to_string())
                } else {
                    (1011, RECONCILE.to_string())
                })),
                "lag={lag}, revoked={revoked}"
            );
            let counted = u64::from(lag && !revoked);
            assert_eq!(
                s.overflow_counts
                    .dropped_subscribers_total
                    .load(Ordering::Relaxed),
                counted
            );
            assert_eq!(
                s.overflow_counts
                    .lagged_events_total
                    .load(Ordering::Relaxed),
                counted
            );
        }
    }

    /// A completed denied or undecided lag check reconciles later without overflow counts.
    #[tokio::test(flavor = "current_thread")]
    async fn a_completed_unreadable_lag_check_is_not_counted_as_overflow() {
        for denied in [false, true] {
            let (s, store) = faulting_state().await;
            let topic = format!("{BASE}/doc");
            let mut ws = open_for_bob(&s, &topic).await;
            if denied {
                revoke_bob(&s).await;
            } else {
                store.fail_meta.store(true, Ordering::SeqCst);
            }
            // Overflow before the socket task can consume the first event.
            tokio::task::unconstrained(async {
                for _ in 0..super::super::TOPIC_BUFFER + 1 {
                    s.hub
                        .notify(&topic, crate::notifications::ActivityType::Update, None)
                        .await;
                }
            })
            .await;
            assert_eq!(next_frame(&mut ws, QUIET).await, None);
            assert_eq!(s.lag_checks.load(Ordering::Relaxed), 1);
            store.fail_meta.store(false, Ordering::SeqCst);
            if denied {
                s.ldp
                    .store
                    .write(
                        &format!("{BASE}/.acl"),
                        Bytes::from(acl_with_reader(ALICE, Some(BOB))),
                        "text/turtle",
                    )
                    .await
                    .expect("restore root acl");
            }
            s.tick_now();
            assert_eq!(
                next_frame(&mut ws, std::time::Duration::from_secs(2)).await,
                Some(Err((1011, RECONCILE.to_string())))
            );
            assert_eq!(
                s.overflow_counts
                    .dropped_subscribers_total
                    .load(Ordering::Relaxed),
                0
            );
            assert_eq!(
                s.overflow_counts
                    .lagged_events_total
                    .load(Ordering::Relaxed),
                0
            );
        }
    }

    /// A permanently stalled store closes at the same timer phase with or without an event.
    #[tokio::test]
    async fn an_event_does_not_delay_a_stalled_timer_check() {
        let every = std::time::Duration::from_millis(400);
        let mut elapsed = Vec::new();
        for event in [false, true] {
            let store = crate::lws::test_store::FlakyStore::new();
            let s = reader_state_over(store.clone(), every).await;
            let topic = format!("{BASE}/doc");
            let mut ws = open_for_bob(&s, &topic).await;
            store
                .hang_meta
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let began = tokio::time::Instant::now();
            if event {
                tokio::time::sleep(every * 3 / 4).await;
                s.hub
                    .notify(&topic, crate::notifications::ActivityType::Update, None)
                    .await;
            }
            assert_eq!(
                next_frame(&mut ws, every * 3).await,
                Some(Err((1011, UNDECIDED.to_string())))
            );
            elapsed.push(began.elapsed());
        }
        assert!(
            elapsed[0].abs_diff(elapsed[1]) < every / 3,
            "close times: {elapsed:?}"
        );
    }

    /// A finite, always-ready backlog avoids depending on TCP or cooperative I/O yielding.
    struct ReadyFrames {
        remaining: usize,
        received: Arc<AtomicUsize>,
        sent: Arc<std::sync::Mutex<Vec<Message>>>,
    }

    impl NotificationSocket for ReadyFrames {
        async fn recv(&mut self) -> Option<Result<Message, axum::Error>> {
            if self.remaining == 0 {
                None
            } else {
                self.remaining -= 1;
                self.received.fetch_add(1, Ordering::SeqCst);
                Some(Ok(Message::text("frame")))
            }
        }

        async fn send(&mut self, frame: Message) -> Result<(), axum::Error> {
            self.sent.lock().unwrap().push(frame);
            Ok(())
        }
    }

    /// A ready timer and its decision outrank every frame in an already-buffered flood.
    #[tokio::test]
    async fn ready_frames_cannot_starve_a_revocation_close() {
        // Repeat with fresh sockets so an unbiased select cannot pass by choosing the timer
        // and decision first by chance on one connection.
        for _ in 0..32 {
            let s = state_with_reader(BY_HAND).await;
            let topic = format!("{BASE}/doc");
            let token = s.hub.mint_receive_token(BOB, &topic).await;
            let claim = s.hub.claim_receive_socket(&token, &topic).await.unwrap();
            revoke_bob(&s).await;
            s.tick_now();
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let received = Arc::new(AtomicUsize::new(0));
            let socket = ReadyFrames {
                remaining: 1024,
                received: received.clone(),
                sent: sent.clone(),
            };
            stream_notifications(socket, s, topic, BOB.into(), None, claim).await;
            assert!(
                matches!(sent.lock().unwrap().as_slice(),
                             [Message::Close(Some(frame))]
                                 if frame.code == 1008 && frame.reason == REVOKED),
                "a ready frame backlog starved the timer or its decision"
            );
            assert_eq!(
                received.load(Ordering::SeqCst),
                0,
                "ready frames must not run before a ready timer and revocation decision"
            );
        }
    }

    /// A peer that never drains sends cannot retain a revoked connection.
    #[tokio::test(start_paused = true)]
    async fn a_nonreading_revoked_socket_ends_within_three_periods() {
        struct StalledSocket {
            ready: Arc<tokio::sync::Semaphore>,
            sending: Arc<tokio::sync::Semaphore>,
        }
        impl NotificationSocket for StalledSocket {
            async fn recv(&mut self) -> Option<Result<Message, axum::Error>> {
                self.ready.add_permits(1);
                std::future::pending().await
            }
            async fn send(&mut self, _: Message) -> Result<(), axum::Error> {
                self.sending.add_permits(1);
                std::future::pending().await
            }
        }
        for event in [false, true] {
            let every = std::time::Duration::from_millis(100);
            let s = state_with_reader(every).await;
            let topic = format!("{BASE}/doc");
            let token = s.hub.mint_receive_token(BOB, &topic).await;
            let claim = s.hub.claim_receive_socket(&token, &topic).await.unwrap();
            let ready = Arc::new(tokio::sync::Semaphore::new(0));
            let sending = Arc::new(tokio::sync::Semaphore::new(0));
            let task = tokio::spawn(stream_notifications(
                StalledSocket {
                    ready: ready.clone(),
                    sending: sending.clone(),
                },
                s.clone(),
                topic.clone(),
                BOB.into(),
                None,
                claim,
            ));
            ready.acquire().await.unwrap().forget();
            if event {
                s.hub
                    .notify(&topic, crate::notifications::ActivityType::Update, None)
                    .await;
                sending.acquire().await.unwrap().forget();
            }
            revoke_bob(&s).await;
            tokio::time::timeout(every * 3 + std::time::Duration::from_millis(1), task)
                .await
                .expect("a stalled send retained the revoked connection")
                .unwrap();
            assert!(
                s.hub.claim_receive_socket(&token, &topic).await.is_some(),
                "connection claim released"
            );
            if !event {
                assert_eq!(
                    sending.available_permits(),
                    1,
                    "revocation reached the close send"
                );
            }
        }
    }

    /// Inbound frames cannot starve the timer or its completed access decision.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_revoked_subscriber_flooding_frames_is_closed_within_two_recheck_ticks() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as M;
        let every = std::time::Duration::from_millis(500);
        let s = state_with_reader(every).await;
        let topic = format!("{BASE}/doc");
        let ws = open_for_bob(&s, &topic).await;
        let (mut tx, mut rx) = ws.split();
        tx.send(M::Text("frame".into())).await.unwrap();
        revoke_bob(&s).await;
        let at_revoke = s.recheck_ticks.load(Ordering::SeqCst);
        let close = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            // Poll the reader before each write. A separate task feeding large batches can
            // monopolize the client's split transport and delay observing an already-sent close.
            let mut writing = true;
            loop {
                tokio::select! {
                    biased;
                    frame = rx.next() => {
                        match frame.expect("socket ended without a close").unwrap() {
                            M::Close(Some(frame)) => return frame,
                            _ => continue,
                        }
                    }
                    sent = tx.send(M::Text("frame".into())), if writing => {
                        writing = sent.is_ok();
                    }
                }
            }
        })
        .await
        .expect("a_revoked_subscriber_flooding_frames_is_closed_within_two_recheck_ticks hung");
        assert!(
            s.recheck_ticks.load(Ordering::SeqCst) - at_revoke < 2,
            "frame flood delayed the revocation close by two timer ticks"
        );
        assert_eq!(u16::from(close.code), 1008);
        assert_eq!(close.reason, REVOKED);
    }

    /// Review of #7135: the canonical topic is the one the subscribe WAC check runs on, so a
    /// topic naming an ACL with a query is checked as the ACL (Control), not as an ordinary
    /// resource; and it is the one a socket is registered under.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_canonical_topic_is_checked_and_registered() {
        let s = state_with_reader(ACCESS_RECHECK).await;
        let subscribe = |who: &str, topic: String| {
            let s = s.clone();
            let who = who.to_string();
            async move {
                let resp = subscribe_handler(
                    State(s),
                    Extension(web_id_token(&who)),
                    HeaderMap::new(),
                    Json(subscribe_to(&topic)),
                )
                .await;
                (resp.status(), body_to_string(resp).await)
            }
        };
        let denial = subscribe("https://carol.example/#me", format!("{BASE}/doc")).await;
        assert_eq!(denial.0, StatusCode::FORBIDDEN);
        // Bob may read `doc` but not control it: its ACL, however named, is refused alike.
        assert_eq!(
            subscribe(BOB, format!("{BASE}/doc")).await.0,
            StatusCode::OK
        );
        assert_eq!(subscribe(BOB, format!("{BASE}/doc.acl")).await, denial);
        assert_eq!(subscribe(BOB, format!("{BASE}/doc.acl?x")).await, denial);
        // A socket connected with the topic as sent is registered under its canonical form.
        let canonical = format!("{BASE}/doc");
        let token = s.hub.mint_receive_token(BOB, &canonical).await;
        let addr = serve_receive(s.clone()).await;
        let _ws = connect(addr, &format!("{BASE}/doc?x"), &token)
            .await
            .expect("connects");
        registered(&s, &canonical, 1).await;
        assert_eq!(s.hub.subscriber_count(&format!("{BASE}/doc?x")).await, 0);
    }

    /// Drain a Response body to a String (test helper).
    async fn body_to_string(resp: Response) -> String {
        use http_body_util::BodyExt;
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("body collects")
            .to_bytes();
        String::from_utf8(bytes.to_vec()).expect("utf8 body")
    }
}
