//! Authenticated operator routes. Only the published reader has access to the
//! log. In particular, a segment's filesystem length is never a commit boundary.

use super::image;
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::Request,
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{from_fn, Next},
    response::{IntoResponse, Response},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use sparq_core::shipping::{Inclusion, Position, ReadError, ShipReader};
use sparq_lws_core::{drain::Drain, operator::OperatorToken, store::EmbeddedSparqClient};
use std::{collections::BTreeMap, io, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, watch, Semaphore},
    time::{sleep, timeout, Instant},
};

pub(crate) const HEAD: &str = "/admin/ship/head";
pub(crate) const FEED: &str = "/admin/ship";
pub(crate) const IMAGE: &str = "/admin/ship/image";
pub(crate) const FINGERPRINT: &str = "x-sparq-store";
/// The configured name of the replica that asks. A header, because the body refuses fields
/// that an older writer does not know.
pub(crate) const REPLICA: &str = "x-sparq-replica";
const BATCH_BYTES: usize = 4 << 20;
const LONG_POLL: Duration = Duration::from_millis(500);
/// Downloads that run at once. Their reads compete with commits for the disk.
const MAX_DOWNLOADS: usize = 2;
/// How long a download waits for a client that takes nothing.
const STALLED: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cursor {
    pub timeline: String,
    pub after: u64,
}

impl From<Position> for Cursor {
    fn from(p: Position) -> Self {
        Self {
            timeline: format!("{:032x}", p.timeline),
            after: p.seq,
        }
    }
}

/// Which snapshot to send, and from which byte of its stream.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Download {
    pub timestamp: String,
    pub offset: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Head {
    pub position: String,
    pub fingerprint: String,
    pub replay_id: Option<String>,
    pub reclaim_delay_secs: u64,
    pub oldest: String,
    pub log_max_bytes: u64,
    pub latest_image: Option<Image>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Image {
    pub timestamp: String,
    pub position: String,
    pub resumable: bool,
}

/// Where each named replica stands. It asks for the entries after a position only once all
/// before are durable in its index, so its last question says what it has applied.
pub(crate) struct Followers(watch::Sender<BTreeMap<String, Position>>);

/// Only holders of the feed token are recorded. This bounds what a misconfigured one can add.
const MAX_FOLLOWERS: usize = 1024;

impl Default for Followers {
    fn default() -> Self {
        Self(watch::channel(BTreeMap::new()).0)
    }
}

impl Followers {
    pub(crate) fn asked(&self, name: &str, after: Position) {
        self.0.send_if_modified(|known| {
            if let Some(last) = known.get_mut(name) {
                return std::mem::replace(last, after) != after;
            }
            let room = known.len() < MAX_FOLLOWERS;
            if room {
                known.insert(name.to_owned(), after);
            }
            room
        });
    }

    /// Wait until each of `names` has every commit, and return the last one's position. A commit
    /// can come in between, and a replica that takes it together with the one before never asks
    /// from there, so this compares with the newest position each time.
    pub(crate) async fn caught_up(
        &self,
        names: &[String],
        reader: &ShipReader,
    ) -> Result<Position, ReadError> {
        let mut asked = self.0.subscribe();
        loop {
            // Marked as seen first, so that a question asked from here on wakes this up.
            asked.borrow_and_update();
            let position = reader.head()?.history.position();
            if self.missing(names, position).is_empty() {
                return Ok(position);
            }
            if asked.changed().await.is_err() {
                return Err(ReadError::Closed);
            }
        }
    }

    pub(crate) fn missing(&self, names: &[String], position: Position) -> Vec<String> {
        let known = self.0.borrow();
        names
            .iter()
            .filter(|name| known.get(*name) != Some(&position))
            .cloned()
            .collect()
    }
}

pub(crate) struct Writer {
    pub token: OperatorToken,
    pub reader: ShipReader,
    pub followers: Arc<Followers>,
    pub images: EmbeddedSparqClient,
    pub fingerprint: String,
    pub replay_id: Option<String>,
    pub delay: Duration,
    pub max_bytes: u64,
    pub drain: Drain,
}

impl Writer {
    pub(crate) fn routes(self, app: Router) -> Router {
        let writer = Arc::new(self);
        let downloads = Arc::new(Semaphore::new(MAX_DOWNLOADS));
        app.layer(from_fn(move |request: Request, next: Next| {
            let writer = writer.clone();
            let downloads = downloads.clone();
            async move {
                let path = request.uri().path();
                if request.method() != Method::POST || !matches!(path, HEAD | FEED | IMAGE) {
                    return next.run(request).await;
                }
                if let Err(response) = writer.token.authorize(request.headers()) {
                    return response;
                }
                let mut response = match path {
                    HEAD => writer.head(),
                    FEED => writer.feed(request).await,
                    _ => writer.image(request, downloads).await,
                };
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            }
        }))
    }

    fn head(&self) -> Response {
        let Ok(head) = self.reader.head() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let latest_image = self
            .images
            .latest_shipping_image()
            .map(|(timestamp, position)| Image {
                timestamp,
                position: position.to_string(),
                resumable: resumable(&head, position),
            });
        Json(Head {
            position: head.history.position().to_string(),
            fingerprint: self.fingerprint.clone(),
            replay_id: self.replay_id.clone(),
            reclaim_delay_secs: self.delay.as_secs(),
            oldest: head.oldest.to_string(),
            log_max_bytes: self.max_bytes,
            latest_image,
        })
        .into_response()
    }

    async fn feed(&self, request: Request) -> Response {
        let name = match request.headers().get(REPLICA).map(HeaderValue::to_str) {
            None => None,
            Some(Ok(name)) if super::config::is_name(name) => Some(name.to_owned()),
            Some(_) => return StatusCode::BAD_REQUEST.into_response(),
        };
        let cursor = match parameters::<Cursor>(request).await {
            Ok(cursor) => cursor,
            Err(status) => return status.into_response(),
        };
        let Ok(after) = format!("{}.{}", cursor.timeline, cursor.after).parse::<Position>() else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if let Some(name) = &name {
            self.followers.asked(name, after);
        }
        let until = Instant::now() + LONG_POLL;
        // Poll only the in-memory publication while caught up. Never occupy
        // a blocking worker or hold an index lock across the wait.
        while self
            .reader
            .head()
            .is_ok_and(|head| head.history.position() == after)
        {
            if Instant::now() >= until {
                return StatusCode::NO_CONTENT.into_response();
            }
            sleep(Duration::from_millis(20)).await;
        }
        let reader = self.reader.clone();
        match tokio::task::spawn_blocking(move || reader.read_after(after, BATCH_BYTES)).await {
            Ok(Ok(batch)) if batch.is_empty() => StatusCode::NO_CONTENT.into_response(),
            Ok(Ok(batch)) => ([(FINGERPRINT, self.fingerprint.as_str())], batch).into_response(),
            Ok(Err(ReadError::NotYet | ReadError::NotOnHistory)) => {
                StatusCode::CONFLICT.into_response()
            }
            Ok(Err(ReadError::Gone)) => StatusCode::GONE.into_response(),
            Ok(Err(ReadError::Closed | ReadError::Io(_))) | Err(_) => {
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            }
        }
    }

    /// Send a snapshot that the log still continues. The feed token already grants the whole
    /// index, so this grants nothing new. It never takes a snapshot: that is the operator's.
    async fn image(&self, request: Request, downloads: Arc<Semaphore>) -> Response {
        let ask = match parameters::<Download>(request).await {
            Ok(ask) => ask,
            Err(status) => return status.into_response(),
        };
        let Ok(place) = downloads.try_acquire_owned() else {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        };
        let Ok(head) = self.reader.head() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let images = self.images.clone();
        let found = tokio::task::spawn_blocking(move || {
            let Some((dir, position)) = images.shipping_image(&ask.timestamp)? else {
                return Ok(None);
            };
            let length = image::length(&dir)?;
            io::Result::Ok(Some((dir, position, length)))
        });
        let (dir, length) = match found.await {
            Ok(Ok(Some((dir, position, length)))) if resumable(&head, position) => (dir, length),
            Ok(Ok(_)) => return StatusCode::GONE.into_response(),
            // An operator can remove a snapshot at any time.
            Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => {
                return StatusCode::GONE.into_response()
            }
            Ok(Err(_)) | Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
        let Some(left) = length.checked_sub(ask.offset) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let (pieces, mut sent) = mpsc::channel::<io::Result<Bytes>>(2);
        let drain = self.drain.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let _place = place;
            let result = image::send(&dir, ask.offset, |piece| {
                runtime.block_on(async {
                    tokio::select! {
                        () = drain.draining() => Err(io::ErrorKind::Interrupted.into()),
                        taken = timeout(STALLED, pieces.send(Ok(piece.into()))) => match taken {
                            Ok(Ok(())) => Ok(()),
                            Ok(Err(_)) => Err(io::ErrorKind::BrokenPipe.into()),
                            Err(_) => Err(io::ErrorKind::TimedOut.into()),
                        },
                    }
                })
            });
            if let Err(error) = result {
                // Ends the response early, so that the replica sees that something is missing.
                let _ = pieces.try_send(Err(error));
            }
        });
        let body = Body::from_stream(futures_util::stream::poll_fn(move |cx| sent.poll_recv(cx)));
        (
            [
                (FINGERPRINT, self.fingerprint.clone()),
                (header::CONTENT_LENGTH.as_str(), left.to_string()),
                (
                    header::CONTENT_TYPE.as_str(),
                    "application/octet-stream".into(),
                ),
            ],
            body,
        )
            .into_response()
    }
}

/// Whether the log still has every entry after `position`.
fn resumable(head: &sparq_core::shipping::ShipHead, position: Position) -> bool {
    position.seq >= head.oldest.seq && head.history.classify(position) == Inclusion::Included
}

async fn parameters<T: serde::de::DeserializeOwned>(request: Request) -> Result<T, StatusCode> {
    match timeout(Duration::from_secs(2), to_bytes(request.into_body(), 1024)).await {
        Ok(Ok(bytes)) => serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST),
        Ok(Err(_)) => Err(StatusCode::BAD_REQUEST),
        Err(_) => Err(StatusCode::REQUEST_TIMEOUT),
    }
}
