//! Native single-writer handover. One lifecycle is shared by all listeners of a process.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use futures_util::future::BoxFuture;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::app::READYZ_PATH;
use crate::ldp::cors::CorsPolicy;
use crate::operator::OperatorToken;

/// How long clients may take to finish once a drain or shutdown begins, on every listener. Long
/// enough for a normal request, and short enough to leave time for the checkpoint inside a usual
/// orchestrator grace period. Without a limit, one client that stops sending its request or
/// reading its response would keep the process and its index lock forever.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

/// The shortest operator token accepted.
const MIN_TOKEN: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Starting,
    Ready,
    /// Changes are refused and may be admitted again. See [`Drain::pause`].
    Paused,
    Draining,
    Stopping,
}

type Reconciler = Box<dyn Fn() -> Option<JoinHandle<()>> + Send + Sync>;

struct Lifecycle {
    phase: Phase,
    reconciler: Option<JoinHandle<()>>,
    /// Starts the reconciler, also after a pause. It may own the store, so a drain drops it.
    start: Option<Reconciler>,
}

/// A request admitted before drain. Detached writes retain a share via their admission slot.
#[derive(Clone)]
pub(crate) struct InFlight {
    _hold: watch::Receiver<()>,
    /// Held by everything that may change the store.
    _change: Option<watch::Receiver<()>>,
}

/// Shared native readiness, request admission and shutdown notification.
#[derive(Clone)]
pub struct Drain {
    state: watch::Sender<Lifecycle>,
    requests: watch::Sender<()>,
    changes: watch::Sender<()>,
    /// True once request bodies still arriving are cut off.
    cut: watch::Sender<bool>,
    settles: Arc<std::sync::Mutex<Vec<BoxFuture<'static, ()>>>>,
    token: Option<OperatorToken>,
}

impl std::fmt::Debug for Drain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Drain")
            .field("phase", &self.state.borrow().phase)
            .finish_non_exhaustive()
    }
}

impl Drain {
    /// Start unready. A configured operator bearer token enables the origin-level drain route.
    pub fn new(token: Option<&str>) -> Result<Self, &'static str> {
        if token.is_some_and(|s| s.len() < MIN_TOKEN || !s.bytes().all(|b| b.is_ascii_graphic())) {
            return Err(
                "SOLID_SERVER_DRAIN_TOKEN must be at least 32 printable ASCII characters without spaces",
            );
        }
        Ok(Self {
            state: watch::channel(Lifecycle {
                phase: Phase::Starting,
                reconciler: None,
                start: None,
            })
            .0,
            requests: watch::channel(()).0,
            changes: watch::channel(()).0,
            cut: watch::channel(false).0,
            settles: Default::default(),
            token: token.map(OperatorToken::new),
        })
    }

    /// Wrap the assembled native router. Supply only the exact query-only SPARQL POST path,
    /// including its mount prefix when present. All other POSTs are potential mutations.
    pub fn wrap(&self, app: Router, cors: CorsPolicy, query_path: Option<String>) -> Router {
        let state = (self.clone(), cors, query_path.map(Arc::<str>::from));
        app.layer(from_fn_with_state(state, gate))
    }

    /// Publish listener readiness, then start the optional periodic reconciler. A
    /// [pause](Self::pause) ends it, and `start` runs again when changes are admitted again.
    pub fn ready(&self, start: impl Fn() -> Option<JoinHandle<()>> + Send + Sync + 'static) {
        self.state.send_if_modified(|state| {
            if state.phase != Phase::Starting {
                return false;
            }
            state.phase = Phase::Ready;
            state.reconciler = start();
            state.start = Some(Box::new(start));
            true
        });
    }

    /// Refuse new changes and end the reconciler, while reads go on. Changes are admitted again
    /// when the returned guard drops, unless it was told to [stop](Paused::stop). `None` when
    /// the server is not ready, is paused already, or a drain or shutdown has begun.
    pub async fn pause(&self) -> Option<Paused> {
        let mut paused = None;
        let mut reconciler = None;
        self.state.send_if_modified(|state| {
            if state.phase != Phase::Ready {
                return false;
            }
            state.phase = Phase::Paused;
            reconciler = state.reconciler.take();
            // Under the lock, as for a request: a drain that begins from here on waits.
            paused = Some(Paused {
                drain: self.clone(),
                _hold: self.requests.subscribe(),
            });
            true
        });
        if let Some(task) = reconciler {
            task.abort();
            let _ = task.await;
        }
        paused
    }

    /// Check the operator token of a request that ends the server. `Err` is the answer to
    /// give: 404 when no token is configured, else 401.
    #[allow(clippy::result_large_err)]
    pub fn operator(&self, headers: &HeaderMap) -> Result<(), Response> {
        match &self.token {
            Some(token) => token.authorize(headers),
            None => Err(StatusCode::NOT_FOUND.into_response()),
        }
    }

    /// Request handover, or ordinary graceful shutdown. First request wins, including a
    /// preStop POST followed immediately by SIGTERM.
    pub fn begin(&self, handover: bool) {
        let mut start = None;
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
            start = state.start.take();
            true
        });
        // Outside the lock, because this may close the store.
        drop(start);
    }

    // `background` subscribes under the same read lock that observes Ready. Once begin() takes the
    // write lock, no request can register after the supervisor observes an empty set.
    #[cfg_attr(
        not(all(feature = "crdt-sync", not(target_arch = "wasm32"))),
        allow(dead_code)
    )]
    pub(crate) fn admit(&self) -> Option<InFlight> {
        background(Some(self)).flatten()
    }

    /// Admit work, or explain by `None` that it has to be refused or left for the next start.
    /// Work before readiness holds nothing.
    fn hold(&self, change: bool) -> Option<Option<InFlight>> {
        // The barrier relies on this subscription happening under the read lock (see `admit`).
        let state = self.state.borrow();
        match state.phase {
            Phase::Starting => Some(None),
            Phase::Paused if change => None,
            Phase::Ready | Phase::Paused => Some(Some(InFlight {
                _hold: self.requests.subscribe(),
                _change: change.then(|| self.changes.subscribe()),
            })),
            Phase::Draining | Phase::Stopping => None,
        }
    }

    /// Run `settle` after the request barrier and before the checkpoint, to store what admitted
    /// work left buffered in memory. Register while holding an [`InFlight`], so the barrier
    /// orders the registration before the run.
    #[cfg_attr(
        not(all(feature = "crdt-sync", not(target_arch = "wasm32"))),
        allow(dead_code)
    )]
    pub(crate) fn before_checkpoint(&self, settle: BoxFuture<'static, ()>) {
        self.settles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(settle);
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

    /// Wait until a drain or shutdown begins, for work that must end before the checkpoint.
    pub async fn draining(&self) {
        self.wait_for(|phase| matches!(phase, Phase::Draining | Phase::Stopping))
            .await;
    }

    /// Drive the listeners while draining. An ordinary shutdown stops accepting immediately
    /// and compacts after graceful listener shutdown. Handover keeps serving reads during the
    /// barrier and compaction. Either path joins GC, waits for admitted and detached work within
    /// a limit, settles buffered state, and runs the checkpoint exactly once.
    ///
    /// Check [`Drain::unfinished`] afterwards.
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
            self.barrier().await;
            let settles =
                std::mem::take(&mut *self.settles.lock().unwrap_or_else(|e| e.into_inner()));
            futures_util::future::join_all(settles).await;
            if self.state.borrow().phase == Phase::Draining {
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

    /// Wait for admitted and detached work, but never on a client for longer than
    /// [`DRAIN_TIMEOUT`]. Request bodies still arriving then are cut off, so those requests are
    /// refused before they write. What remains needs no client and gets the same time again.
    async fn barrier(&self) {
        let finished = self.requests.closed();
        tokio::pin!(finished);
        if tokio::time::timeout(DRAIN_TIMEOUT, &mut finished)
            .await
            .is_ok()
        {
            return;
        }
        eprintln!(
            "  DRAIN: requests still open after {}s; refusing those still sending a body.",
            DRAIN_TIMEOUT.as_secs()
        );
        self.cut.send_replace(true);
        if tokio::time::timeout(DRAIN_TIMEOUT, finished).await.is_err() {
            eprintln!("  DRAIN: admitted work is still running; the checkpoint goes ahead of it.");
        }
    }

    /// Whether admitted work is still running once [`Drain::run`] has returned. The host must
    /// then end the process while it holds a store handle of its own. The handle keeps the index
    /// locked, and the operating system releases the lock only after every thread has stopped,
    /// so that work cannot write once another process may take over.
    pub fn unfinished(&self) -> bool {
        self.requests.receiver_count() > 0
    }

    fn authorize(&self, headers: &HeaderMap) -> Response {
        if let Err(refused) = self.operator(headers) {
            return refused;
        }
        self.begin(true);
        StatusCode::ACCEPTED.into_response()
    }
}

/// The time in which a server refuses changes and may admit them again.
#[derive(Debug)]
pub struct Paused {
    drain: Drain,
    _hold: watch::Receiver<()>,
}

impl Paused {
    /// Wait for the changes admitted before the pause. Clients that still send a body after
    /// [`DRAIN_TIMEOUT`] are cut off, as in a drain.
    pub async fn settled(&self) {
        let finished = self.drain.changes.closed();
        tokio::pin!(finished);
        if tokio::time::timeout(DRAIN_TIMEOUT, &mut finished)
            .await
            .is_err()
        {
            self.drain.cut.send_replace(true);
            finished.await;
        }
    }

    /// Whether work buffered in memory is stored only by the final checkpoint of a drain.
    pub fn buffers(&self) -> bool {
        !self
            .drain
            .settles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// Shut down without admitting changes again.
    pub fn stop(self) {
        self.drain.begin(false);
    }
}

impl Drop for Paused {
    fn drop(&mut self) {
        self.drain.state.send_if_modified(|state| {
            if state.phase != Phase::Paused {
                return false;
            }
            self.drain.cut.send_replace(false);
            state.phase = Phase::Ready;
            state.reconciler = state.start.as_ref().and_then(|start| start());
            true
        });
    }
}

/// Admit background store work. `None` while changes are paused, and once a drain or shutdown
/// has begun. Work admitted while ready holds the drain; work before readiness, or without a
/// lifecycle, holds nothing.
pub(crate) fn background(drain: Option<&Drain>) -> Option<Option<InFlight>> {
    match drain {
        Some(drain) => drain.hold(true),
        None => Some(None),
    }
}

/// As [`background`], for work that waits until a pause is over.
pub(crate) async fn background_after_pause(drain: &Drain) -> Option<Option<InFlight>> {
    loop {
        drain.wait_for(|phase| phase != Phase::Paused).await;
        let hold = background(Some(drain));
        // Another pause can begin in between.
        if hold.is_some() || drain.state.borrow().phase != Phase::Paused {
            return hold;
        }
    }
}

/// An admitted request's body, which fails once the drain cuts off clients that are still sending.
/// The handler sees the same error as for a lost connection and stops before it writes.
struct CutBody {
    inner: Body,
    cut: BoxFuture<'static, ()>,
    hit: Arc<AtomicBool>,
}

impl HttpBody for CutBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, axum::Error>>> {
        // Checked first, so a client that keeps sending slowly or without end is cut off too.
        // A cut body never reports a clean end.
        if self.hit.load(Ordering::Relaxed) || self.cut.as_mut().poll(cx).is_ready() {
            self.hit.store(true, Ordering::Relaxed);
            return Poll::Ready(Some(Err(axum::Error::new("server is draining"))));
        }
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// Resolve once a drain or shutdown has begun; never without a lifecycle.
pub(crate) async fn begun(drain: Option<Drain>) {
    match drain {
        Some(drain) => drain.draining().await,
        None => std::future::pending().await,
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

    let read = matches!(req.method().as_str(), "GET" | "HEAD" | "OPTIONS" | "QUERY")
        || (req.method() == Method::POST && query_path.as_deref() == Some(path));
    // An open socket can bring changes for as long as it lasts.
    let websocket = req
        .headers()
        .get(header::UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let read = read && !websocket;
    let hold = drain.hold(!read).flatten();
    let mut body_cut = None;
    if let Some(guard) = &hold {
        req.extensions_mut().insert(guard.clone());
        if !req.body().is_end_stream() {
            let hit = Arc::new(AtomicBool::new(false));
            let mut cut = drain.cut.subscribe();
            body_cut = Some((hit.clone(), req.headers().get(header::ORIGIN).cloned()));
            req = req.map(|inner| {
                Body::new(CutBody {
                    inner,
                    cut: Box::pin(async move {
                        if cut.wait_for(|cut| *cut).await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }),
                    hit,
                })
            });
        }
    } else {
        if path == READYZ_PATH && matches!(*req.method(), Method::GET | Method::HEAD) {
            return (StatusCode::SERVICE_UNAVAILABLE, "not ready\n").into_response();
        }
        if !read {
            return retry(req.headers().get(header::ORIGIN), &cors);
        }
    }
    if matches!(*req.method(), Method::GET | Method::CONNECT) {
        req.extensions_mut().insert(drain);
    }
    let response = next.run(req).await;
    match body_cut {
        Some((hit, origin)) if hit.load(Ordering::Relaxed) && !response.status().is_success() => {
            retry(origin.as_ref(), &cors)
        }
        _ => response,
    }
}

fn retry(origin: Option<&HeaderValue>, cors: &CorsPolicy) -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "application/problem+json"),
            (header::RETRY_AFTER, "2"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        r#"{"type":"about:blank","title":"Service Unavailable","status":503,"detail":"Server is draining. Retry the request."}"#,
    ).into_response();
    crate::ldp::cors::decorate_common(response.headers_mut(), origin, cors);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn background_work_stops_at_drain_and_holds_the_checkpoint() {
        assert!(matches!(background(None), Some(None)));
        let drain = Drain::new(None).unwrap();
        assert!(matches!(background(Some(&drain)), Some(None)));
        drain.ready(|| None);
        let hold = background(Some(&drain)).unwrap();
        assert!(hold.is_some());
        let (started, mut checkpoint) = tokio::sync::oneshot::channel();
        let serving = async {
            drain.clone().stopped().await;
            Ok::<_, ()>(())
        };
        let run = drain.run(serving, async { true }, async {
            started.send(()).unwrap();
            Ok(())
        });
        tokio::pin!(run);
        assert!(futures_util::poll!(&mut run).is_pending());
        assert!(background(Some(&drain)).is_none());
        assert!(checkpoint.try_recv().is_err());
        drop(hold);
        run.await.unwrap();
        checkpoint.await.unwrap();
    }

    fn drained(drain: &Drain) -> impl Future<Output = Result<(), ()>> + '_ {
        let serving = async {
            drain.clone().stopped().await;
            Ok(())
        };
        drain.run(serving, std::future::pending(), async { Ok(()) })
    }

    #[tokio::test]
    async fn a_pause_refuses_changes_and_ends_with_its_guard() {
        let drain = Drain::new(None).unwrap();
        assert!(drain.pause().await.is_none(), "not ready yet");
        let runs = Arc::new(std::sync::Mutex::new(Vec::new()));
        let started = runs.clone();
        drain.ready(move || {
            let alive = Arc::new(());
            started.lock().unwrap().push(Arc::downgrade(&alive));
            Some(tokio::spawn(async move {
                let _alive = alive;
                std::future::pending().await
            }))
        });
        let running = || -> Vec<bool> {
            let runs = runs.lock().unwrap();
            runs.iter().map(|run| run.strong_count() > 0).collect()
        };
        let change = drain.admit().unwrap();
        let read = drain.hold(false).flatten().unwrap();
        let paused = drain.pause().await.unwrap();
        assert_eq!(running(), [false], "the reconciler has ended");
        assert!(drain.pause().await.is_none(), "one pause at a time");
        assert!(drain.admit().is_none() && background(Some(&drain)).is_none());
        assert!(drain.hold(false).flatten().is_some(), "reads go on");
        assert!(futures_util::poll!(Box::pin(drain.draining())).is_pending());
        let waiting = background_after_pause(&drain);
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());

        // Only the change holds the pause up, also while a share of it is left.
        let share = change.clone();
        {
            let settled = paused.settled();
            tokio::pin!(settled);
            assert!(futures_util::poll!(&mut settled).is_pending());
            drop(change);
            assert!(futures_util::poll!(&mut settled).is_pending());
            drop(share);
            settled.await;
        }
        drop(paused);
        assert_eq!(running(), [false, true], "the reconciler runs again");
        assert!(waiting.await.flatten().is_some());
        assert!(drain.admit().is_some());

        // A pause that stops never admits changes again.
        let paused = drain.pause().await.unwrap();
        paused.stop();
        assert!(drain.admit().is_none() && drain.hold(false).is_none());
        assert!(background_after_pause(&drain).await.is_none());
        assert_eq!(running(), [false, false], "not started again");
        drop(read);
        drained(&drain).await.unwrap();
        assert!(drain.state.borrow().start.is_none(), "the store is let go");
    }

    #[tokio::test]
    async fn a_drain_overtakes_a_pause_and_waits_for_its_end() {
        let drain = Drain::new(None).unwrap();
        drain.ready(|| None);
        let paused = drain.pause().await.unwrap();
        assert!(!paused.buffers());
        drain.before_checkpoint(Box::pin(async {}));
        assert!(paused.buffers());
        drain.begin(false);
        let run = drained(&drain);
        tokio::pin!(run);
        assert!(futures_util::poll!(&mut run).is_pending());
        assert!(background_after_pause(&drain).await.is_none());
        drop(paused);
        assert!(drain.admit().is_none(), "the drain goes on");
        run.await.unwrap();
        assert!(!drain.unfinished());
    }

    #[tokio::test(start_paused = true)]
    async fn a_pause_cuts_off_a_client_that_is_still_sending() {
        let drain = Drain::new(None).unwrap();
        drain.ready(|| None);
        let app = drain.wrap(
            Router::new().fallback(|body: Bytes| async move { body }),
            CorsPolicy::default(),
            None,
        );
        let send = |method: &str, body: Body| {
            let request = Request::builder().method(method).uri("/item").body(body);
            tower::ServiceExt::oneshot(app.clone(), request.unwrap())
        };
        let stuck =
            || Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
        for _ in 0..2 {
            let change = tokio::spawn(send("PUT", stuck()));
            tokio::task::yield_now().await;
            let paused = drain.pause().await.unwrap();
            let refused = send("PUT", Body::from("new")).await.unwrap();
            assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(refused.headers()[header::RETRY_AFTER], "2");
            assert_eq!(send("GET", Body::empty()).await.unwrap().status(), 200);
            let since = tokio::time::Instant::now();
            paused.settled().await;
            assert_eq!(since.elapsed(), DRAIN_TIMEOUT);
            assert_eq!(change.await.unwrap().unwrap().status(), 503);
            drop(paused);
            // The next upload is not cut off.
            let accepted = send("PUT", Body::from("new")).await.unwrap();
            assert_eq!(accepted.status(), StatusCode::OK);
        }
    }

    /// A `before_checkpoint` step runs once, after admitted work ends and before the checkpoint.
    #[tokio::test]
    async fn before_checkpoint_runs_between_the_barrier_and_the_checkpoint() {
        for handover in [true, false] {
            let drain = Drain::new(None).unwrap();
            drain.ready(|| None);
            let hold = drain.admit().unwrap();
            let order = Arc::new(std::sync::Mutex::new(Vec::new()));
            let settled = order.clone();
            drain.before_checkpoint(Box::pin(async move {
                settled.lock().unwrap().push("settle");
            }));
            let serving = async {
                drain.clone().stopped().await;
                Ok::<_, ()>(())
            };
            let run = drain.run(serving, async move { handover }, async {
                order.lock().unwrap().push("checkpoint");
                Ok(())
            });
            tokio::pin!(run);
            assert!(futures_util::poll!(&mut run).is_pending());
            assert!(order.lock().unwrap().is_empty());
            drop(hold);
            run.await.unwrap();
            assert_eq!(*order.lock().unwrap(), ["settle", "checkpoint"]);
        }
    }
}
