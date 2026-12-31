//! What [`serve`](crate::serve) adds to the requests and responses of a connection, so that the
//! connection ends in an orderly way.

use std::pin::Pin;
use std::task::{ready, Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, Request, Version};
use axum::response::Response;
use futures_util::StreamExt;
use http_body::Body as _;
use hyper::body::Incoming;
use tokio::sync::watch;

/// How long the rest of a request that nobody read is still taken in, and how much of it.
const UNREAD_TIME: Duration = Duration::from_secs(5);
const UNREAD_BYTES: usize = 64 << 20;

/// Ends an event stream when the server stops. It has no end of its own, so the server would wait
/// for it until the client goes away. `stopping` is closed when the server stops.
pub(crate) fn end_with_server(response: Response, stopping: &watch::Sender<()>) -> Response {
    let kind = response.headers().get(header::CONTENT_TYPE);
    if !kind.is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream")) {
        return response;
    }
    let stopping = stopping.clone();
    let end = Box::pin(async move { stopping.closed().await });
    response.map(|body| Body::from_stream(body.into_data_stream().take_until(end)))
}

/// Takes in the body of an HTTP/1 request also when the server answers without reading it, for
/// example because it is busy. Otherwise the connection is closed while the client still sends,
/// and the client may see a broken connection in place of the answer.
pub(crate) fn read_to_the_end(request: Request<Incoming>) -> Request<Body> {
    // HTTP/2 can end one request without the connection. A client that waits for `100 Continue`
    // has not sent the body yet.
    let leave = request.version() > Version::HTTP_11
        || request.headers().contains_key(header::EXPECT)
        || request.body().is_end_stream();
    request.map(|body| {
        if leave {
            Body::new(body)
        } else {
            Body::new(Unread(Some(body)))
        }
    })
}

/// A request body whose rest is read and thrown away when it is dropped.
struct Unread(Option<Incoming>);

impl http_body::Body for Unread {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, hyper::Error>>> {
        let Some(body) = self.0.as_mut() else {
            return Poll::Ready(None);
        };
        let frame = ready!(Pin::new(body).poll_frame(cx));
        if !matches!(frame, Some(Ok(_))) {
            self.0 = None;
        }
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.0.as_ref().is_none_or(Incoming::is_end_stream)
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.0.as_ref().map(Incoming::size_hint).unwrap_or_default()
    }
}

impl Drop for Unread {
    fn drop(&mut self) {
        let Some(body) = self.0.take().filter(|body| !body.is_end_stream()) else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut left = UNREAD_BYTES;
        let rest = Body::new(body).into_data_stream().take_while(move |piece| {
            let len = piece.as_ref().map_or(usize::MAX, Bytes::len);
            let more = left.checked_sub(len);
            left = more.unwrap_or(0);
            std::future::ready(more.is_some())
        });
        runtime.spawn(tokio::time::timeout(
            UNREAD_TIME,
            rest.for_each(|_| std::future::ready(())),
        ));
    }
}
