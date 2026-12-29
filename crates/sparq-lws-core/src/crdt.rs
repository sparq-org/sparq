//! Optional Yjs collaboration routes for the native Solid and LWS routers.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRequestParts, Query, Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Deserialize;
use serde_json::json;
use sparq_lws_ysync::{Access, Agent, Authorizer, Fault, Limits, LogFile, Relay, RoomStore};

use crate::auth::VerifiedToken;
use crate::authz::system::Caller;
use crate::authz::wac::Decision;
use crate::authz::AccessMode;
use crate::drain::Drain;
use crate::error::ServerError;
use crate::ldp::handler::{delete_handler, post_handler, LdpState};
use crate::lws::{self, access::Action, LwsRequest, LwsState};
use crate::store::Store;

pub(crate) const SOLID_TICKETS: &str = "/.crdt/tickets";
pub(crate) const SOLID_SOCKET: &str = "/.crdt/socket";
const LWS_TICKETS: &str = "/.lws/crdt/tickets";
const LWS_SOCKET: &str = "/.lws/crdt/socket";

/// Native relay bounds from environment. Values must be positive integers.
/// See the collaboration reference in the Solid/LWS skill for names and defaults.
pub fn limits_from_env() -> Result<Limits, String> {
    let mut limits = Limits::default();
    for (name, field) in [
        ("MAX_ROOMS", &mut limits.max_rooms),
        ("PEERS_PER_ROOM", &mut limits.peers_per_room),
        ("MESSAGE_BYTES", &mut limits.message_bytes),
        ("FRAME_MESSAGES", &mut limits.frame_messages),
        ("DOCUMENT_BYTES", &mut limits.document_bytes),
        ("TICKETS_PER_AGENT", &mut limits.tickets_per_agent),
        ("MAX_TICKETS", &mut limits.max_tickets),
        ("MAX_LOG_FILES", &mut limits.max_log_files),
        ("AWARENESS_CLIENTS", &mut limits.awareness_clients),
        ("COMPACT_AFTER", &mut limits.compact_after),
    ] {
        let key = format!("SOLID_SERVER_CRDT_{name}");
        if let Ok(value) = std::env::var(&key) {
            *field = value
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0 && *n <= 1024 * 1024 * 1024)
                .ok_or_else(|| format!("{key} must be a positive bounded integer"))?;
        }
    }
    Ok(limits)
}

pub(crate) enum Backend<S: Store> {
    Solid(Arc<LdpState<S>>),
    Lws(lws::WeakState<S>),
}

fn room_path(base: &str, room: &str) -> Result<String, Fault> {
    let url = url::Url::parse(room).map_err(|_| Fault::Forbidden)?;
    if !room.starts_with(&format!("{}/", base.trim_end_matches('/')))
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.path().ends_with('/')
    {
        return Err(Fault::Forbidden);
    }
    let path = url.path();
    let target = crate::ldp::target::parse_target(base, path).map_err(|_| Fault::Forbidden)?;
    if target.iri != room || path.contains("/.crdt/") {
        return Err(Fault::Forbidden);
    }
    Ok(path.to_string())
}

fn token(agent: &Agent) -> VerifiedToken {
    VerifiedToken {
        web_id: Some(agent.subject.clone()),
        client_id: agent.client.clone(),
        issuer: agent.issuer.clone(),
        ..Default::default()
    }
}

fn headers(agent: &Agent) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/octet-stream"),
    );
    if let Some(origin) = &agent.origin {
        if let Ok(value) = origin.parse() {
            headers.insert(header::ORIGIN, value);
        }
    }
    headers
}

fn lws_agent(agent: &Agent) -> lws::Agent {
    lws::Agent {
        subject: Some(agent.subject.clone()),
        client: agent.client.clone(),
    }
}

fn request(method: Method, path: String, body: Bytes) -> LwsRequest {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/octet-stream"),
    );
    LwsRequest {
        method,
        path,
        query: None,
        headers,
        body,
        admission: None,
    }
}

/// Stands for any log file of `room` in an access check: it is governed by the ACL the room's
/// members inherit. No request path carries a `?`, so no resource, and no ACL of its own, can have
/// this name.
fn any_member(room: &str) -> String {
    format!("{room}?member")
}

/// Whether `agent` holds `mode` on `target`, which is `room` or a member of it. An attached policy
/// gate is asked about the room, whose verdict covers every room capability.
#[cfg_attr(not(feature = "odrl-authz"), allow(unused_variables))]
async fn solid_allows<S: Store>(
    state: &LdpState<S>,
    room: &str,
    target: &str,
    mode: AccessMode,
    agent: &Agent,
) -> Result<bool, Fault> {
    let caller = Caller {
        web_id: Some(&agent.subject),
        client: agent.client.as_deref(),
        issuer: agent.issuer.as_deref(),
        origin: agent.origin.as_deref(),
    };
    let allowed = matches!(
        state
            .decide(target, mode, &caller)
            .await
            .map_err(|_| Fault::Store)?,
        Decision::Allow(_)
    );
    #[cfg(feature = "odrl-authz")]
    let allowed = crate::authz::odrl::compose(
        state.odrl_gate.as_deref(),
        room,
        Some(&agent.subject),
        mode,
        allowed,
    );
    Ok(allowed)
}

#[async_trait]
impl<S: Store + 'static> Authorizer for Backend<S> {
    async fn access(&self, room: &str, agent: &Agent) -> Result<Access, Fault> {
        match self {
            Self::Solid(state) => {
                room_path(state.base_url(), room)?;
                if !solid_allows(state, room, room, AccessMode::Read, agent).await? {
                    return Ok(Access {
                        read: false,
                        write: false,
                        delete: false,
                    });
                }
                // Each bit repeats what the ordinary handler checks: `post_handler` asks for
                // Append on the container; `delete_handler` asks for Write on the member and on
                // its container. An ACL's `accessTo` and `default` rules can differ, so neither
                // half of the delete check stands in for the other.
                let write = solid_allows(state, room, room, AccessMode::Append, agent).await?;
                let member = any_member(room);
                let delete = solid_allows(state, room, room, AccessMode::Write, agent).await?
                    && solid_allows(state, room, &member, AccessMode::Write, agent).await?;
                Ok(Access {
                    read: state.store.exists(room).await.map_err(|_| Fault::Store)?,
                    write,
                    delete,
                })
            }
            Self::Lws(weak) => {
                let state = weak.upgrade().ok_or(Fault::Store)?;
                room_path(&state.cfg.base_url, room)?;
                let agent = lws_agent(agent);
                let read = state
                    .check(Action::Read, room, &agent)
                    .await
                    .map_err(|_| Fault::Store)?;
                if !read {
                    return Ok(Access {
                        read: false,
                        write: false,
                        delete: false,
                    });
                }
                let write = state
                    .check(Action::Create, room, &agent)
                    .await
                    .map_err(|_| Fault::Store)?;
                let delete = state
                    .check(
                        lws::resources::action_for_method(&Method::DELETE),
                        room,
                        &agent,
                    )
                    .await
                    .map_err(|_| Fault::Store)?;
                Ok(Access {
                    read: state.store.exists(room).await.map_err(|_| Fault::Store)?,
                    write,
                    delete,
                })
            }
        }
    }
}

#[async_trait]
impl<S: Store + 'static> RoomStore for Backend<S> {
    async fn list(&self, room: &str) -> Result<Vec<String>, Fault> {
        let children = match self {
            Self::Solid(s) => {
                s.store
                    .list_children_within(room, s.crdt_limits.max_log_files.saturating_mul(8192))
                    .await
            }
            Self::Lws(w) => {
                let state = w.upgrade().ok_or(Fault::Store)?;
                state
                    .store
                    .list_children_within(
                        room,
                        state.cfg.crdt_limits.max_log_files.saturating_mul(8192),
                    )
                    .await
            }
        }
        .map_err(|_| Fault::Store)?
        .ok_or(Fault::Capacity)?;
        Ok(children
            .into_iter()
            .filter(|c| !c.as_str().ends_with('/'))
            .map(|c| c.as_str().to_string())
            .collect())
    }

    async fn read(&self, file: &str) -> Result<Vec<u8>, Fault> {
        let resource = match self {
            Self::Solid(s) => s.store.read(file).await,
            Self::Lws(w) => w.upgrade().ok_or(Fault::Store)?.store.read(file).await,
        }
        .map_err(|error| match error {
            ServerError::NotFound => Fault::NotFound,
            _ => Fault::Store,
        })?;
        let limit = match self {
            Self::Solid(s) => s.crdt_limits.document_bytes,
            Self::Lws(w) => {
                w.upgrade()
                    .ok_or(Fault::Store)?
                    .cfg
                    .crdt_limits
                    .document_bytes
            }
        };
        if resource.body.len() > limit.saturating_add(16) {
            return Err(Fault::TooLarge);
        }
        Ok(resource.body.to_vec())
    }

    async fn create(&self, room: &str, agent: &Agent, file: &LogFile) -> Result<String, Fault> {
        // Re-evaluate at the write boundary, including retries after grant changes.
        let access = self.access(room, agent).await?;
        if !access.read || !access.write {
            return Err(Fault::Forbidden);
        }
        let body = Bytes::from(file.encode());
        let response = match self {
            Self::Solid(s) => {
                let path = room_path(s.base_url(), room)?;
                post_handler(
                    State(s.clone()),
                    Extension(token(agent)),
                    path.parse::<Uri>().map_err(|_| Fault::Store)?,
                    headers(agent),
                    body,
                )
                .await
                .map_err(|_| Fault::Store)?
            }
            Self::Lws(w) => {
                let state = w.upgrade().ok_or(Fault::Store)?;
                let path = room_path(&state.cfg.base_url, room)?;
                lws::resources::handle(
                    &state,
                    &request(Method::POST, path, body),
                    &lws_agent(agent),
                )
                .await
            }
        };
        if response.status() != StatusCode::CREATED {
            return Err(Fault::Store);
        }
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|h| h.to_str().ok())
            .ok_or(Fault::Store)?
            .to_string();
        if let Self::Solid(s) = self {
            // Solid's binary store has no creator field. Use the existing server metadata
            // representation so each flush retains its authenticated author.
            let meta = lws::ResourceMeta {
                creator: Some(agent.subject.clone()),
                ..Default::default()
            };
            s.store
                .write(
                    &lws::meta_key(&location),
                    Bytes::from(lws::encode_meta(&meta).map_err(|_| Fault::Store)?),
                    lws::LWS_JSON,
                )
                .await
                .map_err(|_| Fault::Store)?;
        }
        Ok(location)
    }

    async fn delete(&self, room: &str, agent: &Agent, file: &str) -> Result<(), Fault> {
        let access = self.access(room, agent).await?;
        if !access.read || !access.delete {
            return Err(Fault::Forbidden);
        }
        let path = url::Url::parse(file)
            .map_err(|_| Fault::Store)?
            .path()
            .to_string();
        let response = match self {
            Self::Solid(s) => {
                match delete_handler(
                    State(s.clone()),
                    Extension(token(agent)),
                    path.parse::<Uri>().map_err(|_| Fault::Store)?,
                    headers(agent),
                )
                .await
                {
                    Ok(response) => response,
                    Err(error) => {
                        return Err(match error {
                            ServerError::NotFound => Fault::NotFound,
                            // Ordinary Solid deletion also represents absence as a denial.
                            // Confirm absence before completing cleanup on that response.
                            ServerError::Forbidden
                                if matches!(s.store.exists(file).await, Ok(false)) =>
                            {
                                Fault::NotFound
                            }
                            _ => Fault::Store,
                        });
                    }
                }
            }
            Self::Lws(w) => {
                let state = w.upgrade().ok_or(Fault::Store)?;
                lws::resources::handle(
                    &state,
                    &request(Method::DELETE, path, Bytes::new()),
                    &lws_agent(agent),
                )
                .await
            }
        };
        if response.status() == StatusCode::NOT_FOUND {
            return Err(Fault::NotFound);
        }
        if !response.status().is_success() {
            return Err(Fault::Store);
        }
        if let Self::Solid(s) = self {
            let _ = s.store.delete(&lws::meta_key(file), None).await;
        }
        Ok(())
    }
}

pub(crate) struct CrdtState<S: Store> {
    relay: Relay<Backend<S>>,
    socket_url: String,
    cors: crate::ldp::cors::CorsPolicy,
    connections: Arc<tokio::sync::Semaphore>,
    /// Registered with the process drain by the first admitted socket.
    settle: std::sync::OnceLock<()>,
}

impl<S: Store + 'static> CrdtState<S> {
    pub(crate) fn solid(state: Arc<LdpState<S>>, cors: crate::ldp::cors::CorsPolicy) -> Arc<Self> {
        let socket_url = socket_url(state.base_url(), SOLID_SOCKET);
        let changes = state.notifications.crdt_changes.clone();
        let limits = state.crdt_limits.clone();
        let connections = Arc::new(tokio::sync::Semaphore::new(
            limits.max_rooms.saturating_mul(limits.peers_per_room),
        ));
        Arc::new(Self {
            relay: Relay::new(Backend::Solid(state), limits, changes),
            socket_url,
            cors,
            connections,
            settle: Default::default(),
        })
    }

    pub(crate) fn lws(state: &LwsState<S>) -> Arc<Self> {
        Arc::new(Self {
            relay: Relay::new(
                Backend::Lws(state.downgrade()),
                state.cfg.crdt_limits.clone(),
                state.notify.crdt_changes.clone(),
            ),
            connections: Arc::new(tokio::sync::Semaphore::new(
                state
                    .cfg
                    .crdt_limits
                    .max_rooms
                    .saturating_mul(state.cfg.crdt_limits.peers_per_room),
            )),
            socket_url: socket_url(&state.cfg.base_url, LWS_SOCKET),
            cors: state.cfg.cors.clone(),
            settle: Default::default(),
        })
    }
}

fn socket_url(base: &str, path: &str) -> String {
    format!("{}{path}", base.trim_end_matches('/'))
        .replacen("https:", "wss:", 1)
        .replacen("http:", "ws:", 1)
}

pub(crate) fn register(catalog: &mut crate::describe::ServiceCatalog, base: &str, solid: bool) {
    let path = if solid { SOLID_TICKETS } else { LWS_TICKETS };
    let socket = if solid { SOLID_SOCKET } else { LWS_SOCKET };
    let mut entry = crate::describe::entry(
        "crdt-sync",
        &format!("{}CrdtSyncService", crate::describe::SSD),
        format!("{}{path}", base.trim_end_matches('/')),
    );
    entry.extras.insert(
        "conformsTo".into(),
        json!([format!("{}y-protocol-v1", crate::describe::SSD)]),
    );
    entry.extras.insert(
        "roomTemplate".into(),
        json!(format!("{}?room={{room}}", socket_url(base, socket))),
    );
    catalog.service(entry);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TicketBody {
    room: String,
}

fn refused(fault: Fault) -> Response {
    let status = match fault {
        Fault::Capacity => StatusCode::TOO_MANY_REQUESTS,
        Fault::Forbidden => StatusCode::FORBIDDEN,
        Fault::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        Fault::Malformed => StatusCode::BAD_REQUEST,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    };
    lws::problem(status, None)
}

async fn issue<S: Store + 'static>(state: &CrdtState<S>, agent: Agent, body: &[u8]) -> Response {
    if body.len() > 8192 {
        return refused(Fault::TooLarge);
    }
    let Ok(body) = serde_json::from_slice::<TicketBody>(body) else {
        return refused(Fault::Malformed);
    };
    let mut secret = [0u8; 32];
    if rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(&mut secret)
        .is_err()
    {
        return refused(Fault::Store);
    }
    if let Err(error) = state.relay.ticket(secret, &body.room, agent).await {
        return refused(error);
    }
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("room", &body.room)
        .append_pair("ticket", &URL_SAFE_NO_PAD.encode(secret))
        .finish();
    let expires = lws::access::format_rfc3339(
        crate::clock::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
            + 60,
    );
    let mut response = (
        StatusCode::CREATED,
        axum::Json(json!({"url": format!("{}?{query}", state.socket_url), "expires": expires})),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

pub(crate) async fn solid_ticket<S: Store + 'static>(
    State(state): State<Arc<CrdtState<S>>>,
    Extension(token): Extension<VerifiedToken>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(subject) = token.web_id else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    issue(
        &state,
        Agent {
            subject,
            client: token.client_id,
            issuer: token.issuer,
            origin: headers
                .get(header::ORIGIN)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
        },
        &body,
    )
    .await
}

pub(crate) async fn lws_ticket<S: Store + 'static>(
    state: &LwsState<S>,
    req: &LwsRequest,
    agent: &lws::Agent,
) -> Response {
    if req.method != Method::POST {
        return lws::method_not_allowed("POST");
    }
    let Some(subject) = agent.subject.clone() else {
        return state.challenge(None);
    };
    issue(
        state.crdt.get().expect("mounted CRDT"),
        Agent {
            subject,
            client: agent.client.clone(),
            // The LWS surface decides by subject and client alone.
            issuer: None,
            origin: None,
        },
        &req.body,
    )
    .await
}

#[derive(Deserialize)]
pub(crate) struct Join {
    room: String,
    ticket: String,
}

pub(crate) async fn solid_socket<S: Store + 'static>(
    State(state): State<Arc<CrdtState<S>>>,
    Query(query): Query<Join>,
    headers: HeaderMap,
    drain: Option<Extension<Drain>>,
    ws: WebSocketUpgrade,
) -> Response {
    let drain = drain.map(|Extension(d)| (d, None));
    upgrade(state, query, headers, ws, drain).await
}

async fn upgrade<S: Store + 'static>(
    state: Arc<CrdtState<S>>,
    query: Join,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
    drain: Option<(Drain, Option<LwsState<S>>)>,
) -> Response {
    if let Some(origin) = headers.get(header::ORIGIN) {
        let Ok(origin) = origin.to_str() else {
            return refused(Fault::Forbidden);
        };
        if !state.cors.allows(Some(origin)) {
            return refused(Fault::Forbidden);
        }
        let secret = URL_SAFE_NO_PAD
            .decode(&query.ticket)
            .ok()
            .and_then(|s| s.try_into().ok());
        let Some(secret) = secret else {
            return refused(Fault::Ticket);
        };
        if let Err(error) = state
            .relay
            .check_origin(secret, &query.room, Some(origin))
            .await
        {
            return refused(error);
        }
    }
    let max = state.relay.limits().message_bytes.saturating_mul(2);
    ws.max_message_size(max)
        .max_frame_size(max)
        .on_upgrade(move |socket| serve(state, query, socket, drain))
}

pub(crate) async fn lws_socket<S: Store + 'static>(state: &LwsState<S>, req: Request) -> Response {
    let (mut parts, _) = req.into_parts();
    let query = match Query::<Join>::from_request_parts(&mut parts, &()).await {
        Ok(Query(q)) => q,
        Err(_) => return refused(Fault::Malformed),
    };
    let ws = match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    upgrade(
        state.crdt.get().expect("mounted CRDT").clone(),
        query,
        parts.headers,
        ws,
        // The relay holds the LWS state weakly; the settle step must keep it alive.
        parts
            .extensions
            .remove()
            .map(|drain| (drain, Some(state.detached()))),
    )
    .await
}

pub(crate) fn is_socket(path: &str) -> bool {
    path == LWS_SOCKET
}
pub(crate) fn is_ticket(path: &str) -> bool {
    path == LWS_TICKETS
}

async fn send(socket: &mut WebSocket, frame: Message) -> Result<(), Fault> {
    tokio::time::timeout(Duration::from_secs(2), socket.send(frame))
        .await
        .map_err(|_| Fault::Capacity)?
        .map_err(|_| Fault::Capacity)
}

async fn close(socket: &mut WebSocket, fault: Fault) {
    let _ = send(
        socket,
        Message::Close(Some(CloseFrame {
            code: fault.code(),
            reason: fault.to_string().into(),
        })),
    )
    .await;
}

fn receive_fault(error: axum::Error) -> Option<Fault> {
    use tokio_tungstenite::tungstenite::{error::CapacityError, Error};
    match error.into_inner().downcast::<Error>() {
        Ok(error)
            if matches!(
                *error,
                Error::Capacity(CapacityError::MessageTooLong { .. })
            ) =>
        {
            Some(Fault::TooLarge)
        }
        _ => None,
    }
}

/// How long the drain waits for rooms to store accepted edits: the relay's longest retry delay.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(30);

async fn serve<S: Store + 'static>(
    state: Arc<CrdtState<S>>,
    query: Join,
    mut socket: WebSocket,
    drain: Option<(Drain, Option<LwsState<S>>)>,
) {
    // An upgraded connection can still submit mutations after its HTTP handler returns.
    // Finish the current frame, then leave the room before the checkpoint.
    let _hold = match &drain {
        Some((drain, _)) => match drain.admit() {
            Some(guard) => Some(guard),
            None => return,
        },
        None => None,
    };
    let stopping = crate::drain::begun(drain.map(|(drain, owner)| {
        // Edits the relay accepted are stored before the checkpoint, unless the store keeps
        // failing. Listeners may drop the router before then, so the step owns the state.
        state.settle.get_or_init(|| {
            let relay = state.relay.clone();
            drain.before_checkpoint(Box::pin(async move {
                let _owner = owner;
                let unstored = relay.settle(SETTLE_TIMEOUT).await;
                if !unstored.is_empty() {
                    eprintln!(
                        "  DRAIN: collaboration edits not stored before the checkpoint, in rooms: {}",
                        unstored.join(", ")
                    );
                }
            }));
        });
        drain
    }));
    tokio::pin!(stopping);
    let Ok(_permit) = state.connections.clone().try_acquire_owned() else {
        close(&mut socket, Fault::Capacity).await;
        return;
    };
    let secret = URL_SAFE_NO_PAD
        .decode(query.ticket)
        .ok()
        .and_then(|s| s.try_into().ok());
    let Some(secret) = secret else {
        close(&mut socket, Fault::Ticket).await;
        return;
    };
    let mut session = match tokio::time::timeout(
        Duration::from_secs(10),
        state.relay.join(secret, &query.room),
    )
    .await
    {
        Ok(Ok(session)) => session,
        Ok(Err(error)) => {
            close(&mut socket, error).await;
            return;
        }
        Err(_) => {
            close(&mut socket, Fault::Store).await;
            return;
        }
    };
    let mut recheck = tokio::time::interval(Duration::from_secs(10));
    let mut ping = tokio::time::interval(Duration::from_secs(30));
    let fault = loop {
        tokio::select! {
            biased;
            () = &mut stopping => {
                state.relay.leave(&session).await;
                let _ = send(&mut socket, Message::Close(Some(CloseFrame {
                    code: 1012,
                    reason: "Service restart".into(),
                }))).await;
                return;
            }
            _ = session.ended.changed() => break Some(session.ended.borrow().unwrap_or(Fault::Store)),
            _ = recheck.tick() => {
                match tokio::time::timeout(Duration::from_secs(2), state.relay.recheck(&session)).await {
                    Ok(Ok(())) => {}, Ok(Err(error)) => break Some(error), Err(_) => break Some(Fault::Store),
                }
            }
            _ = ping.tick() => { if let Err(error) = send(&mut socket, Message::Ping(Bytes::new())).await { break Some(error); } }
            Some(frame) = session.incoming.recv() => {
                match frame {
                    Ok(frame) => if let Err(error) = send(&mut socket, Message::Binary(Bytes::copy_from_slice(&frame))).await { break Some(error); },
                    Err(error) => break Some(error),
                }
            }
            frame = socket.recv() => {
                match frame {
                    Some(Ok(Message::Binary(bytes))) => if let Err(error) = state.relay.handle(&session, &bytes).await { break Some(error); },
                    Some(Ok(Message::Ping(bytes))) => { if let Err(error) = send(&mut socket, Message::Pong(bytes)).await { break Some(error); } },
                    Some(Ok(Message::Pong(_))) => {},
                    Some(Ok(Message::Close(_))) | None => break None,
                    Some(Err(error)) => break receive_fault(error),
                    _ => break Some(Fault::Malformed),
                }
            }
        }
    };
    // Remove presence before attempting the terminal network write.
    state.relay.leave(&session).await;
    if let Some(fault) = fault {
        close(&mut socket, fault).await;
    } else {
        // Drive the queued close reply to completion before releasing the transport.
        let _ = tokio::time::timeout(Duration::from_secs(2), socket.recv()).await;
    }
}

#[cfg(test)]
#[tokio::test]
async fn room_read_reports_confirmed_absence() {
    use crate::store::{CompositeStore, InMemoryBlobStore, InMemorySparqClient};

    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let state = Arc::new(LdpState::new(store, "https://pod.example"));
    let backend = Backend::Solid(state.clone());
    let member = "https://pod.example/room/update";
    assert_eq!(backend.read(member).await, Err(Fault::NotFound));

    let body = b"JYU1";
    state
        .store
        .write(member, Bytes::from_static(body), "application/octet-stream")
        .await
        .unwrap();
    assert_eq!(backend.read(member).await.as_deref(), Ok(body.as_slice()));
    state.store.delete(member, None).await.unwrap();
    assert_eq!(backend.read(member).await, Err(Fault::NotFound));
}

#[cfg(all(test, feature = "acp"))]
mod acp_tests {
    use super::*;
    use crate::authz::AccessControl;
    use crate::store::{CompositeStore, InMemoryBlobStore, InMemorySparqClient};

    const ROOM: &str = "https://pod.example/room/";
    const AGENT: &str = "https://bob.example/#me";

    /// The room's three authorities as (read, write, delete), under ACRs that give the agent
    /// `on_room` on the room and `on_members` on what is in it.
    async fn access(on_room: &str, on_members: &str) -> (bool, bool, bool) {
        let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
        store
            .write(ROOM, Bytes::new(), "text/turtle")
            .await
            .unwrap();
        let acr = format!(
            "@prefix acp: <http://www.w3.org/ns/solid/acp#>.\n\
             @prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
             <> acp:accessControl <#c>; acp:memberAccessControl <#mc>.\n\
             <#c> acp:apply <#p>. <#mc> acp:apply <#mp>.\n\
             <#p> acp:allow {on_room}; acp:anyOf <#m>.\n\
             <#mp> acp:allow {on_members}; acp:anyOf <#m>.\n\
             <#m> acp:agent <{AGENT}>; acp:client <https://app.example/id>;\n\
                  acp:issuer <https://idp.example/>.\n"
        );
        let iri = format!("{ROOM}.acr");
        store.write(&iri, acr.into(), "text/turtle").await.unwrap();
        let mut state = LdpState::new(store, "https://pod.example");
        state.set_access_control(AccessControl::from_setting("acp", 8, 300).unwrap());
        let agent = Agent {
            subject: AGENT.into(),
            client: Some("https://app.example/id".into()),
            issuer: Some("https://idp.example/".into()),
            origin: None,
        };
        let access = Backend::Solid(Arc::new(state)).access(ROOM, &agent).await;
        let access = access.unwrap();
        (access.read, access.write, access.delete)
    }

    /// The same three questions the ordinary handlers ask, put to the ACRs.
    #[tokio::test]
    async fn room_authority_follows_the_acrs() {
        assert_eq!(
            access("acl:Append", "acl:Write").await,
            (false, false, false)
        );
        assert_eq!(access("acl:Read", "acl:Write").await, (true, false, false));
        assert_eq!(
            access("acl:Read, acl:Append", "acl:Write").await,
            (true, true, false)
        );
        assert_eq!(
            access("acl:Read, acl:Write", "acl:Read").await,
            (true, true, false)
        );
        assert_eq!(
            access("acl:Read, acl:Write", "acl:Write").await,
            (true, true, true)
        );
    }
}
