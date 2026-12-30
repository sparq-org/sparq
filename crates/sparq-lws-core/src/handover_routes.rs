//! `POST /admin/handover`: end this writer so that a replica can go on in its place.
//!
//! Every step before the marker is undone by admitting changes again. The marker is written
//! only while the index is at the position that the named replicas have applied, so a commit
//! that no gate has stopped can delay the handover, and is never lost.

use super::wire::Followers;
use axum::{
    body::to_bytes,
    extract::Request,
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{from_fn, Next},
    response::{IntoResponse, Response},
    Json, Router,
};
use serde::Deserialize;
use sparq_core::shipping::{ReadError, ShipReader};
use sparq_lws_core::{
    drain::{Drain, Paused},
    store::{embedded::HandoverToken, EmbeddedSparqClient},
};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout, timeout_at, Instant};

pub(crate) const HANDOVER: &str = "/admin/handover";

/// How long changes may be refused when the operator does not say.
const DEFAULT_SECS: u64 = 60;
const MAX_SECS: u64 = 3600;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    /// The replicas that go on after the handover, by their configured names.
    wait_for: Vec<String>,
    #[serde(default = "default_secs")]
    time_limit_secs: u64,
    /// At the time limit, go on when at least one of them is there.
    #[serde(default)]
    without_missing: bool,
}

fn default_secs() -> u64 {
    DEFAULT_SECS
}

impl Ask {
    fn valid(&self) -> bool {
        !self.wait_for.is_empty()
            && self
                .wait_for
                .iter()
                .all(|name| super::config::is_name(name))
            && (1..=MAX_SECS).contains(&self.time_limit_secs)
    }
}

pub(super) struct Handover {
    pub drain: Drain,
    pub index: EmbeddedSparqClient,
    pub reader: ShipReader,
    pub followers: Arc<Followers>,
}

/// Why the writer goes on.
struct Kept {
    status: StatusCode,
    reason: String,
    missing: Vec<String>,
}

fn kept(status: StatusCode, reason: impl Into<String>) -> Kept {
    Kept {
        status,
        reason: reason.into(),
        missing: Vec::new(),
    }
}

struct Done {
    token: HandoverToken,
    missing: Vec<String>,
}

impl Handover {
    /// Answer the operator ahead of `app`. This has to be outside the drain gate, which would
    /// count the request itself among the changes to wait for.
    pub(super) fn route(self, app: Router) -> Router {
        let handover = Arc::new(self);
        app.layer(from_fn(move |request: Request, next: Next| {
            let handover = handover.clone();
            async move {
                if request.method() != Method::POST || request.uri().path() != HANDOVER {
                    return next.run(request).await;
                }
                let mut response = handover.answer(request).await;
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            }
        }))
    }

    async fn answer(self: Arc<Self>, request: Request) -> Response {
        if let Err(refused) = self.drain.operator(request.headers()) {
            return refused;
        }
        let body = timeout(
            Duration::from_secs(2),
            to_bytes(request.into_body(), 16 << 10),
        )
        .await;
        let ask = match body {
            Ok(Ok(body)) => serde_json::from_slice::<Ask>(&body).ok(),
            _ => None,
        };
        let Some(ask) = ask.filter(Ask::valid) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        // A task of its own: when the operator's connection breaks, the outcome is the same,
        // and it is in the log.
        let run = tokio::spawn(async move { self.run(&ask).await }).await;
        match run {
            Ok(Ok(done)) => {
                eprintln!("  HANDOVER: this writer has ended. Token: {}", done.token);
                Json(serde_json::json!({
                    "token": done.token.to_string(),
                    "missing": done.missing,
                }))
                .into_response()
            }
            Ok(Err(kept)) => {
                eprintln!("  HANDOVER: not done: {}", kept.reason);
                let body = serde_json::json!({"error": kept.reason, "missing": kept.missing});
                (kept.status, Json(body)).into_response()
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    async fn run(&self, ask: &Ask) -> Result<Done, Kept> {
        let until = Instant::now() + Duration::from_secs(ask.time_limit_secs);
        // Dropping the pause, on every error below, admits changes again.
        let Some(pause) = self.drain.pause().await else {
            return Err(kept(
                StatusCode::CONFLICT,
                "the server is not ready, or another handover or shutdown has begun",
            ));
        };
        eprintln!(
            "  HANDOVER: changes are refused for up to {} seconds",
            ask.time_limit_secs
        );
        let done = self.end_writer(ask, until, &pause).await?;
        pause.stop();
        Ok(done)
    }

    async fn end_writer(&self, ask: &Ask, until: Instant, pause: &Paused) -> Result<Done, Kept> {
        if pause.buffers() {
            return Err(kept(
                StatusCode::CONFLICT,
                "collaboration edits may still be buffered: restart this server, and hand over before a client opens a collaboration session",
            ));
        }
        self.before(until, "waiting for changes that had begun", pause.settled())
            .await?;
        self.before(until, "waiting for a snapshot that had begun", async {
            while self.index.snapshot_running().await? {
                sleep(Duration::from_millis(50)).await;
            }
            Ok(())
        })
        .await?
        .map_err(|e: sparq_lws_core::store::SparqError| failed(&e))?;
        let lists = self
            .before(
                until,
                "reading the snapshot key lists",
                self.index.snapshot_lists(),
            )
            .await?
            .map_err(|e| failed(&e))?;
        let owner = self.index.store_claim().ok_or_else(|| {
            kept(
                StatusCode::INTERNAL_SERVER_ERROR,
                "this writer has no claim on the object store",
            )
        })?;
        loop {
            let caught_up = self.followers.caught_up(&ask.wait_for, &self.reader);
            let (position, missing) = match self.before(until, "", caught_up).await {
                Ok(position) => (position.map_err(closed)?, Vec::new()),
                Err(stopped) if stopped.status != StatusCode::GATEWAY_TIMEOUT => {
                    return Err(stopped)
                }
                Err(_) => {
                    let position = self.reader.head().map_err(closed)?.history.position();
                    let missing = self.followers.missing(&ask.wait_for, position);
                    if !ask.without_missing || missing.len() == ask.wait_for.len() {
                        return Err(Kept {
                            status: StatusCode::GATEWAY_TIMEOUT,
                            reason: format!(
                                "not every replica has asked for the entries after {position}"
                            ),
                            missing,
                        });
                    }
                    (position, missing)
                }
            };
            let token = HandoverToken {
                position,
                owner,
                lists: lists.clone(),
            };
            // Never cancelled: it is this step that decides.
            match self.index.hand_over(token.clone()).await {
                Ok(true) => return Ok(Done { token, missing }),
                // A background commit came first. The replicas need it too.
                Ok(false) if Instant::now() < until => {}
                Ok(false) => {
                    return Err(kept(
                        StatusCode::GATEWAY_TIMEOUT,
                        "the index was still changing at the time limit",
                    ))
                }
                Err(e) => return Err(failed(&e)),
            }
        }
    }

    /// Wait for one reversible step, unless the time is over or the server is shutting down.
    async fn before<T>(
        &self,
        until: Instant,
        step: &str,
        work: impl Future<Output = T>,
    ) -> Result<T, Kept> {
        tokio::select! {
            biased;
            () = self.drain.draining() => {
                Err(kept(StatusCode::CONFLICT, "the server is shutting down"))
            }
            done = timeout_at(until, work) => done.map_err(|_| {
                kept(StatusCode::GATEWAY_TIMEOUT, format!("the time limit passed while {step}"))
            }),
        }
    }
}

fn closed(_: ReadError) -> Kept {
    kept(StatusCode::SERVICE_UNAVAILABLE, "the ship log is closed")
}

fn failed(e: &dyn std::fmt::Display) -> Kept {
    kept(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}
