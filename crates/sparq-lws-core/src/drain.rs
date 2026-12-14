//! Native single-writer handover. One lifecycle is shared by all listeners of a process.

use std::future::Future;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::app::READYZ_PATH;
use crate::ldp::cors::CorsPolicy;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Ready,
    Draining,
    Stopping,
}

struct Lifecycle {
    phase: Phase,
    reconciler: Option<JoinHandle<()>>,
}

/// A request admitted before drain. Detached writes retain a share via their admission slot.
#[derive(Clone)]
pub(crate) struct InFlight {
    _hold: watch::Receiver<()>,
}

/// Shared native readiness, request admission and shutdown notification.
#[derive(Clone)]
pub struct Drain {
    state: watch::Sender<Lifecycle>,
    requests: watch::Sender<()>,
    token_hash: Option<[u8; 32]>,
}

impl Drain {
    /// Start unready. A configured operator bearer token enables the origin-level drain route.
    pub fn new(token: Option<&str>) -> Result<Self, &'static str> {
        if token.is_some_and(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_graphic())) {
            return Err("SOLID_SERVER_DRAIN_TOKEN must be nonempty printable ASCII without spaces");
        }
        Ok(Self {
            state: watch::channel(Lifecycle {
                phase: Phase::Starting,
                reconciler: None,
            })
            .0,
            requests: watch::channel(()).0,
            token_hash: token.map(|s| Sha256::digest(s.as_bytes()).into()),
        })
    }

    /// Wrap the assembled native router. Supply only the exact query-only SPARQL POST path,
    /// including its mount prefix when present. All other POSTs are potential mutations.
    pub fn wrap(&self, app: Router, cors: CorsPolicy, query_path: Option<String>) -> Router {
        let state = (self.clone(), cors, query_path.map(Arc::<str>::from));
        app.layer(from_fn_with_state(state, gate))
    }

    /// Publish listener readiness, then start the optional periodic reconciler exactly once.
    pub fn ready(&self, start: impl FnOnce() -> Option<JoinHandle<()>>) {
        self.state.send_if_modified(|state| {
            if state.phase != Phase::Starting {
                return false;
            }
            state.phase = Phase::Ready;
            state.reconciler = start();
            true
        });
    }

    /// Request handover, or ordinary graceful shutdown. First request wins, including a
    /// preStop POST followed immediately by SIGTERM.
    pub fn begin(&self, handover: bool) {
        self.state.send_if_modified(|state| {
            if matches!(state.phase, Phase::Draining | Phase::Stopping) {
                return false;
            }
            state.phase = if handover {
                Phase::Draining
            } else {
                Phase::Stopping
            };
            if let Some(task) = &state.reconciler {
                task.abort();
            }
            true
        });
    }

    // Subscribe under the same read lock that observes Ready. Once begin() takes the
    // write lock, no request can register after the supervisor observes an empty set.
    pub(crate) fn admit(&self) -> Option<InFlight> {
        let state = self.state.borrow();
        (state.phase == Phase::Ready).then(|| InFlight {
            _hold: self.requests.subscribe(),
        })
    }

    async fn wait_for(&self, predicate: impl Fn(Phase) -> bool) {
        let _ = self
            .state
            .subscribe()
            .wait_for(|s| predicate(s.phase))
            .await;
    }

    /// Wait for the signal shared by the plain, TLS and optional HTTP/3 listeners.
    pub async fn stopped(self) {
        self.wait_for(|phase| phase == Phase::Stopping).await;
    }

    pub(crate) async fn draining(&self) {
        self.wait_for(|phase| matches!(phase, Phase::Draining | Phase::Stopping))
            .await;
    }

    /// Drive the listeners while draining. An ordinary shutdown stops accepting immediately
    /// and compacts after graceful listener shutdown. Handover keeps serving reads during the
    /// barrier and compaction. Either path joins GC and runs the checkpoint exactly once.
    pub async fn run<E>(
        &self,
        serving: impl Future<Output = Result<(), E>>,
        signal: impl Future<Output = bool>,
        compact: impl Future<Output = Result<(), E>>,
    ) -> Result<(), E> {
        tokio::pin!(compact);
        let server = async {
            let result = serving.await;
            // Bind or serve errors must also tear down any background work.
            self.begin(false);
            result
        };
        let shutdown = async {
            tokio::select! {
                () = self.draining() => {}
                handover = signal => self.begin(handover),
            }
            let mut task = None;
            self.state
                .send_modify(|state| task = state.reconciler.take());
            if let Some(task) = task {
                let _ = task.await;
            }
            if self.state.borrow().phase == Phase::Draining {
                self.requests.closed().await;
                let result = compact.as_mut().await;
                self.state.send_modify(|s| s.phase = Phase::Stopping);
                Some(result)
            } else {
                None
            }
        };
        let (served, checkpoint) = tokio::join!(server, shutdown);
        match checkpoint {
            Some(result) => result?,
            None => compact.await?,
        }
        served
    }

    fn authorize(&self, headers: &HeaderMap) -> Response {
        let Some(expected) = &self.token_hash else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut auth = headers.get_all(header::AUTHORIZATION).iter();
        let bearer = auth
            .next()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"));
        if auth.next().is_some()
            || !bearer.is_some_and(|(_, value)| {
                bool::from(expected.ct_eq(&Sha256::digest(value.as_bytes())))
            })
        {
            return (
                StatusCode::UNAUTHORIZED,
                [(header::WWW_AUTHENTICATE, "Bearer")],
            )
                .into_response();
        }
        self.begin(true);
        StatusCode::ACCEPTED.into_response()
    }
}

async fn gate(
    State((drain, cors, query_path)): State<(Drain, CorsPolicy, Option<Arc<str>>)>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if req.method() == Method::POST && path == "/admin/drain" {
        return drain.authorize(req.headers());
    }

    let hold = drain.admit();
    if let Some(guard) = &hold {
        req.extensions_mut().insert(guard.clone());
    } else {
        if path == READYZ_PATH && matches!(*req.method(), Method::GET | Method::HEAD) {
            return (StatusCode::SERVICE_UNAVAILABLE, "not ready\n").into_response();
        }
        let read = matches!(req.method().as_str(), "GET" | "HEAD" | "OPTIONS" | "QUERY")
            || (req.method() == Method::POST && query_path.as_deref() == Some(path));
        let websocket = req
            .headers()
            .get(header::UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
        if !read || websocket {
            return retry(req.headers(), &cors);
        }
    }
    if matches!(*req.method(), Method::GET | Method::CONNECT) {
        req.extensions_mut().insert(drain);
    }
    next.run(req).await
}

fn retry(headers: &HeaderMap, cors: &CorsPolicy) -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "application/problem+json"),
            (header::RETRY_AFTER, "2"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        r#"{"type":"about:blank","title":"Service Unavailable","status":503,"detail":"Server is draining. Retry the request."}"#,
    ).into_response();
    crate::ldp::cors::decorate_common(response.headers_mut(), headers.get(header::ORIGIN), cors);
    response
}
