//! Authenticated operator routes. Only the published reader has access to the
//! log. In particular, a segment's filesystem length is never a commit boundary.

use axum::{
    body::to_bytes,
    extract::Request,
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{from_fn, Next},
    response::{IntoResponse, Response},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use sparq_core::shipping::{Inclusion, Position, ReadError, ShipReader};
use sparq_lws_core::{operator::OperatorToken, store::EmbeddedSparqClient};
use std::{sync::Arc, time::Duration};
use tokio::time::{sleep, timeout, Instant};

pub(crate) const HEAD: &str = "/admin/ship/head";
pub(crate) const FEED: &str = "/admin/ship";
pub(crate) const FINGERPRINT: &str = "x-sparq-store";
const BATCH_BYTES: usize = 4 << 20;
const LONG_POLL: Duration = Duration::from_millis(500);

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

pub(crate) struct Writer {
    pub token: OperatorToken,
    pub reader: ShipReader,
    pub images: EmbeddedSparqClient,
    pub fingerprint: String,
    pub replay_id: Option<String>,
    pub delay: Duration,
    pub max_bytes: u64,
}

impl Writer {
    pub(crate) fn routes(self, app: Router) -> Router {
        let writer = Arc::new(self);
        app.layer(from_fn(move |request: Request, next: Next| {
            let writer = writer.clone();
            async move {
                let path = request.uri().path();
                if request.method() != Method::POST || !matches!(path, HEAD | FEED) {
                    return next.run(request).await;
                }
                if let Err(response) = writer.token.authorize(request.headers()) {
                    return response;
                }
                let mut response = if path == HEAD {
                    writer.head()
                } else {
                    writer.feed(request).await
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
                resumable: position.seq >= head.oldest.seq
                    && head.history.classify(position) == Inclusion::Included,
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
        let bytes = match timeout(Duration::from_secs(2), to_bytes(request.into_body(), 1024)).await
        {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(_)) => return StatusCode::BAD_REQUEST.into_response(),
            Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
        };
        let Ok(cursor) = serde_json::from_slice::<Cursor>(&bytes) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let Ok(after) = format!("{}.{}", cursor.timeline, cursor.after).parse::<Position>() else {
            return StatusCode::BAD_REQUEST.into_response();
        };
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
}
