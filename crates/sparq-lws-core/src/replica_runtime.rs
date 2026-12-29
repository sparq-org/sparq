//! Strict reads and the replica pull loop. Only a verified, durably applied
//! position is visible here. There is no cached read permission or head.

use super::{
    client::{Failure, Writer},
    download::Refresh,
    invalid, StorageConfig, ENV_REPLICA_WAIT,
};
use axum::{
    extract::{MatchedPath, Request},
    http::{header, Method, StatusCode},
    middleware::{from_fn, Next},
    response::{IntoResponse, Response},
    Router,
};
use sparq_core::shipping::{History, Inclusion, Position};
use sparq_lws_core::{
    app::{LIVEZ_PATH, READYZ_PATH},
    drain::Drain,
    ldp::cors::{decorate_common, CorsPolicy},
    store::{embedded::ReplicaAccess, EmbeddedSparqClient},
};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch, Semaphore},
    time::{sleep, timeout},
};

type Answer = oneshot::Sender<Option<Position>>;
struct Progress {
    history: History,
    feed_timed_out: bool,
}

type Status = Result<Progress, &'static str>;
const MAX_POSITION_WAITERS: usize = 1024;
// Probes do not compete with clients for a place.
const MAX_PROBE_WAITERS: usize = 16;
const RETRY: Duration = Duration::from_millis(100);
const TOO_OLD: &str = "too far behind for the writer's log (410)";
/// Before another download when the last one was too old before the log could continue it.
const REFRESH_AGAIN: Duration = Duration::from_secs(5);
const REFRESH_LONGEST: Duration = Duration::from_secs(300);

#[derive(Clone)]
struct Gate {
    cors: CorsPolicy,
    calls: mpsc::Sender<Answer>,
    waiters: Arc<Semaphore>,
    probes: Arc<Semaphore>,
    applied: watch::Receiver<Status>,
    wait: Duration,
}

impl StorageConfig {
    pub(in crate::storage_runtime) async fn serve_replica(
        &self,
        native: crate::NativeApp,
        index: EmbeddedSparqClient,
        access: ReplicaAccess,
        base: &str,
        drain: Drain,
    ) -> io::Result<Router> {
        let settings = self
            .shipping
            .as_ref()
            .ok_or_else(|| invalid("missing replica settings"))?;
        let wait = settings.replica.as_ref().expect("checked writer").wait;
        // Applying waits for a query that holds back changes, and every read
        // waits for the apply.
        if access.barrier_budget() >= wait {
            return Err(invalid(format!(
                "SOLID_SERVER_LWS_SPARQL_BARRIER_MS (default 500) must be less than {ENV_REPLICA_WAIT}"
            )));
        }
        let writer = Writer::new(settings, self.fingerprint(base)?, access.query_deadline())?;
        let history = index.replica_history().await.map_err(io::Error::other)?;
        let (progress, applied) = watch::channel(Ok(Progress {
            history: history.clone(),
            feed_timed_out: false,
        }));
        let refresh = Refresh {
            data: self
                .data_dir
                .clone()
                .ok_or_else(|| invalid("missing replica data directory"))?,
            encrypted: self.encryption_enabled(),
            blob_url: self.blob_url.clone(),
        };
        let (calls, requests) = mpsc::channel(MAX_POSITION_WAITERS);
        let gate = Gate {
            cors: native.cors.clone(),
            calls,
            waiters: Arc::new(Semaphore::new(MAX_POSITION_WAITERS)),
            probes: Arc::new(Semaphore::new(MAX_PROBE_WAITERS)),
            applied,
            wait,
        };
        let app = native.behind(&drain);
        tokio::spawn(async move {
            // Either a failed check or a stopped worker ends both loops. An
            // already admitted apply retains its own drain guard until done.
            let reason = tokio::select! {
                () = drain.draining() => "replica draining",
                () = progress.closed() => return,
                reason = heads(&writer, requests) => reason,
                reason = pull(&writer, &index, &access, &refresh, history, &progress) => reason,
            };
            eprintln!("replica: {reason}");
            let _ = progress.send_replace(Err(reason));
        });
        Ok(app.layer(from_fn(move |request, next| {
            gate.clone().handle(request, next)
        })))
    }
}

// Drain only requests already waiting *before* starting this call. A request
// arriving during the network round trip needs the next call, even when the
// current answer would be immediately satisfiable by the replica.
async fn heads(writer: &Writer, mut requests: mpsc::Receiver<Answer>) -> &'static str {
    while let Some(first) = requests.recv().await {
        let mut group = vec![first];
        while group.len() < MAX_POSITION_WAITERS {
            let Ok(request) = requests.try_recv() else {
                break;
            };
            group.push(request);
        }
        if group.iter().all(Answer::is_closed) {
            continue;
        }
        let answer = match writer.head().await {
            Ok(position) => Some(position),
            Err(Failure::Retry | Failure::Timeout | Failure::Gone) => None,
            Err(Failure::Stop(reason)) => return reason,
        };
        for send in group {
            let _ = send.send(answer);
        }
    }
    "replica stopped"
}

async fn pull(
    writer: &Writer,
    index: &EmbeddedSparqClient,
    access: &ReplicaAccess,
    refresh: &Refresh,
    mut history: History,
    progress: &watch::Sender<Status>,
) -> &'static str {
    // Validate the peer at startup even without traffic. This call never
    // admits a read, which always requires its own post-arrival check.
    loop {
        match writer.head().await {
            Ok(_) => break,
            Err(Failure::Retry | Failure::Timeout | Failure::Gone) => sleep(RETRY).await,
            Err(Failure::Stop(reason)) => return reason,
        }
    }
    let mut again = Duration::ZERO;
    loop {
        match writer.pull(history.position()).await {
            Ok(None) => {
                again = Duration::ZERO;
                set_feed_timeout(progress, false);
            }
            Ok(Some(batch)) => {
                again = Duration::ZERO;
                history = match access.apply(index, batch).await {
                    Ok(applied) => applied,
                    Err(error) => {
                        eprintln!("replica: {error}");
                        return "invalid feed or replica apply failed";
                    }
                };
                let _ = progress.send_replace(Ok(Progress {
                    history: history.clone(),
                    feed_timed_out: false,
                }));
            }
            Err(Failure::Timeout) => {
                set_feed_timeout(progress, true);
                sleep(RETRY).await;
            }
            Err(Failure::Retry) => sleep(RETRY).await,
            // Too far behind for the log. The writer's history still includes this position,
            // or it would have answered 409, so nothing is lost with the old content.
            Err(Failure::Gone) => {
                let _ = progress.send_replace(Err(TOO_OLD));
                sleep(again).await;
                again = (again * 2).clamp(REFRESH_AGAIN, REFRESH_LONGEST);
                history = match refresh
                    .run(writer, index, access, |state| {
                        let _ = progress.send_replace(Err(state));
                    })
                    .await
                {
                    Ok(history) => history,
                    Err(reason) => return reason,
                };
                let _ = progress.send_replace(Ok(Progress {
                    history: history.clone(),
                    feed_timed_out: false,
                }));
            }
            Err(Failure::Stop(reason)) => return reason,
        }
    }
}

// Keep the last applied history usable during retries. Wake waiters only
// when the diagnosis changes, not on every empty poll or repeated timeout.
fn set_feed_timeout(progress: &watch::Sender<Status>, timed_out: bool) {
    progress.send_if_modified(|status| match status {
        Ok(state) if state.feed_timed_out != timed_out => {
            state.feed_timed_out = timed_out;
            true
        }
        _ => false,
    });
}

// Admit only the known read routes. Match the router's actual destination,
// so a new static endpoint cannot inherit the wildcard resource permission.
fn permitted(request: &Request) -> bool {
    let Some(route) = request.extensions().get::<MatchedPath>() else {
        return false;
    };
    if request
        .headers()
        .get_all(header::UPGRADE)
        .iter()
        .any(|value| {
            value
                .as_bytes()
                .split(|&b| b == b',')
                .any(|token| token.trim_ascii().eq_ignore_ascii_case(b"websocket"))
        })
    {
        return false;
    }
    let method = request.method();
    let read = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    match route.as_str() {
        LIVEZ_PATH | READYZ_PATH => matches!(*method, Method::GET | Method::HEAD),
        "/" | "/{*path}" => {
            let path = request.uri().path();
            // Operator middleware can also run on a wildcard. The three
            // shipping URLs still name ordinary Solid resources on GET.
            read && (!path.starts_with("/admin/")
                || matches!(
                    path,
                    super::wire::HEAD | super::wire::FEED | super::wire::IMAGE
                ))
        }
        "/.versions/"
        | "/.versions/{*member}"
        | "/.trash/"
        | "/.trash/{*member}"
        | "/.well-known/solid"
        | "/.well-known/oauth-protected-resource" => read,
        #[cfg(feature = "sparql-endpoint")]
        "/sparql" => {
            read || (method == Method::POST
                && request
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| {
                        let mime = v.split(';').next().unwrap_or("").trim();
                        mime.eq_ignore_ascii_case("application/sparql-query")
                            || mime.eq_ignore_ascii_case("application/x-www-form-urlencoded")
                    }))
        }
        _ => false,
    }
}

impl Gate {
    // Position checks precede the application's CORS middleware and auth.
    // Browser clients still need to see the refusal and Retry-After.
    fn refusal(&self, request: &Request, mut response: Response) -> Response {
        decorate_common(
            response.headers_mut(),
            request.headers().get(header::ORIGIN),
            &self.cors,
        );
        response
    }

    async fn handle(mut self, request: Request, next: Next) -> Response {
        let path = request.uri().path();
        if !permitted(&request) {
            return self.refusal(&request, StatusCode::MISDIRECTED_REQUEST.into_response());
        }
        if path != LIVEZ_PATH
            && !matches!(
                timeout(self.wait, self.strict(path == READYZ_PATH)).await,
                Ok(Ok(()))
            )
        {
            let reason = if path == READYZ_PATH {
                match &*self.applied.borrow() {
                    Err(reason) => *reason,
                    Ok(state) if state.feed_timed_out => "writer feed timed out",
                    Ok(_) => "waiting for writer head or feed",
                }
            } else {
                "replica unavailable"
            };
            let response = (
                StatusCode::SERVICE_UNAVAILABLE,
                [
                    (header::RETRY_AFTER, "1"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                reason,
            )
                .into_response();
            return self.refusal(&request, response);
        }
        // This is the first point at which the request can reach auth and
        // consume a proof in the shared replay store.
        next.run(request).await
    }

    async fn strict(&mut self, probe: bool) -> Result<(), ()> {
        // Cover both the head call and catch-up, including ancestor retries.
        // Release before handing the request to authentication.
        let places = if probe { &self.probes } else { &self.waiters };
        let _permit = places.try_acquire().map_err(|_| ())?;
        loop {
            let (request, answer) = oneshot::channel();
            self.calls.send(request).await.map_err(|_| ())?;
            let head = answer.await.map_err(|_| ())?.ok_or(())?;
            loop {
                {
                    let progress = self.applied.borrow_and_update();
                    let local = &progress.as_ref().map_err(|_| ())?.history;
                    if local.classify(head) == Inclusion::Included {
                        if local.position().timeline == head.timeline {
                            return Ok(());
                        }
                        // This writer was replaced while its reply was on
                        // the wire. Ask the current writer for a new head.
                        break;
                    }
                }
                // For both a future position and an unknown timeline, only
                // the feed can establish ancestry. Never compare bare seqs.
                self.applied.changed().await.map_err(|_| ())?;
            }
        }
    }
}
