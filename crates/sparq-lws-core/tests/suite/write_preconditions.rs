//! A Solid write's precondition check and its commit are one step, in every feature profile.
#![cfg(not(target_arch = "wasm32"))]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::routing::get;
use axum::{Extension, Router};
use bytes::Bytes;
use sparq_lws_core::auth::VerifiedToken;
use sparq_lws_core::ldp::handler;
use sparq_lws_core::store::{
    BlobEntry, BlobError, BlobStore, CompositeStore, InMemoryBlobStore, InMemorySparqClient, Store,
};
use tower::ServiceExt;

const BASE: &str = "https://pod.example";
const TURTLE: &str = "text/turtle";
/// How long a write that nothing overtakes is held between its checks and its commit.
const HOLD: Duration = Duration::from_millis(200);

/// Holds each body write, which a handler reaches after its precondition check and before its
/// commit, until a second one arrives or [`HOLD`] ends.
#[derive(Default)]
struct Meeting {
    armed: AtomicBool,
    arrivals: AtomicUsize,
    arrived: tokio::sync::Notify,
}

impl Meeting {
    async fn attend(&self) {
        if !self.armed.load(Ordering::SeqCst) {
            return;
        }
        self.arrivals.fetch_add(1, Ordering::SeqCst);
        self.arrived.notify_waiters();
        self.reached(2).await;
    }

    async fn reached(&self, arrivals: usize) {
        let _ = tokio::time::timeout(HOLD, async {
            loop {
                let next = self.arrived.notified();
                if self.arrivals.load(Ordering::SeqCst) >= arrivals {
                    return;
                }
                next.await;
            }
        })
        .await;
    }
}

struct MeetingBlob {
    inner: InMemoryBlobStore,
    meeting: Arc<Meeting>,
}

#[async_trait::async_trait]
impl BlobStore for MeetingBlob {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        self.inner.get(key).await
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.meeting.attend().await;
        self.inner.put(key, body).await
    }
    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        self.inner.exists(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.inner.delete(key).await
    }
    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        self.inner.list().await
    }
    async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
        self.inner.delete_if_unchanged(key, generation).await
    }
}

struct Pod {
    app: Router,
    meeting: Arc<Meeting>,
}

impl Pod {
    async fn new() -> Self {
        let meeting = Arc::<Meeting>::default();
        let store = CompositeStore::new(
            InMemorySparqClient::new(),
            MeetingBlob {
                inner: InMemoryBlobStore::new(),
                meeting: Arc::clone(&meeting),
            },
        );
        let acl = format!(
            "@prefix acl: <http://www.w3.org/ns/auth/acl#>. \
             <#public> a acl:Authorization; acl:agentClass <http://xmlns.com/foaf/0.1/Agent>; \
             acl:accessTo <{BASE}/>; acl:default <{BASE}/>; acl:mode acl:Read, acl:Write, acl:Control."
        );
        for (iri, body) in [("/", String::new()), ("/.acl", acl)] {
            store
                .write(&format!("{BASE}{iri}"), Bytes::from(body), TURTLE)
                .await
                .unwrap();
        }
        let app = Router::new()
            .route(
                "/{*path}",
                get(handler::get_handler)
                    .put(handler::put_handler)
                    .post(handler::post_handler)
                    .patch(handler::patch_handler)
                    .delete(handler::delete_handler),
            )
            .layer(Extension(VerifiedToken::public()))
            .with_state(Arc::new(handler::LdpState::new(store, BASE)));
        Self { app, meeting }
    }

    async fn send(&self, request: Request<Body>) -> (StatusCode, HeaderMap, Bytes) {
        let (parts, body) = self
            .app
            .clone()
            .oneshot(request)
            .await
            .unwrap()
            .into_parts();
        (
            parts.status,
            parts.headers,
            to_bytes(body, 1 << 20).await.unwrap(),
        )
    }

    /// Create `path` and return its entity tag.
    async fn create(&self, path: &str, body: &str) -> String {
        let (status, headers, _) = self.send(request(Method::PUT, path, TURTLE, body)).await;
        assert_eq!(status, StatusCode::CREATED);
        headers[header::ETAG].to_str().unwrap().to_owned()
    }

    /// Run both writes so that the second starts once the first is past its checks.
    async fn overlap(&self, first: Request<Body>, second: Request<Body>) -> [StatusCode; 2] {
        self.meeting.armed.store(true, Ordering::SeqCst);
        let ((first, ..), (second, ..)) = tokio::join!(self.send(first), async {
            self.meeting.reached(1).await;
            self.send(second).await
        });
        self.meeting.armed.store(false, Ordering::SeqCst);
        [first, second]
    }
}

fn request(method: Method, path: &str, content_type: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(format!("{BASE}{path}"))
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body.to_owned()))
        .unwrap()
}

fn when(name: header::HeaderName, tag: &str, mut request: Request<Body>) -> Request<Body> {
    request.headers_mut().insert(name, tag.parse().unwrap());
    request
}

/// The first write lands and the second, holding the tag the first replaced, is refused.
fn assert_second_refused(outcome: [StatusCode; 2]) {
    assert!(outcome[0].is_success(), "{outcome:?}");
    assert_eq!(outcome[1], StatusCode::PRECONDITION_FAILED, "{outcome:?}");
}

#[tokio::test]
async fn overlapping_conditional_replacements_accept_one() {
    let pod = Pod::new().await;
    let tag = pod.create("/r", "<urn:s> <urn:p> 0 .").await;
    let put = |body| {
        when(
            header::IF_MATCH,
            &tag,
            request(Method::PUT, "/r", TURTLE, body),
        )
    };
    assert_second_refused(
        pod.overlap(put("<urn:s> <urn:p> 1 ."), put("<urn:s> <urn:p> 2 ."))
            .await,
    );
    let (_, _, body) = pod.send(request(Method::GET, "/r", TURTLE, "")).await;
    assert_eq!(body.as_ref(), b"<urn:s> <urn:p> 1 .");
}

#[tokio::test]
async fn overlapping_conditional_creates_accept_one() {
    let pod = Pod::new().await;
    let put = |body| {
        when(
            header::IF_NONE_MATCH,
            "*",
            request(Method::PUT, "/n", TURTLE, body),
        )
    };
    assert_second_refused(
        pod.overlap(put("<urn:s> <urn:p> 1 ."), put("<urn:s> <urn:p> 2 ."))
            .await,
    );
}

fn insert(object: u8) -> String {
    format!("INSERT DATA {{ <urn:s> <urn:p> \"{object}\" . }}")
}

#[tokio::test]
async fn overlapping_conditional_patches_accept_one() {
    let pod = Pod::new().await;
    let tag = pod.create("/r", "<urn:s> <urn:p> 0 .").await;
    let patch = |object| {
        let update = request(
            Method::PATCH,
            "/r",
            "application/sparql-update",
            &insert(object),
        );
        when(header::IF_MATCH, &tag, update)
    };
    assert_second_refused(pod.overlap(patch(1), patch(2)).await);
}

#[tokio::test]
async fn overlapping_unconditional_patches_both_take_effect() {
    let pod = Pod::new().await;
    pod.create("/r", "<urn:s> <urn:p> 0 .").await;
    let patch = |object| {
        request(
            Method::PATCH,
            "/r",
            "application/sparql-update",
            &insert(object),
        )
    };
    let outcome = pod.overlap(patch(1), patch(2)).await;
    assert!(outcome.iter().all(StatusCode::is_success), "{outcome:?}");
    let (_, _, body) = pod.send(request(Method::GET, "/r", TURTLE, "")).await;
    let triples = oxttl::TurtleParser::new().for_slice(&body).count();
    assert_eq!(triples, 3, "{}", String::from_utf8_lossy(&body));
}

#[tokio::test]
async fn a_conditional_delete_does_not_remove_a_newer_state() {
    let pod = Pod::new().await;
    let tag = pod.create("/r", "<urn:s> <urn:p> 0 .").await;
    let put = request(Method::PUT, "/r", TURTLE, "<urn:s> <urn:p> 1 .");
    let delete = request(Method::DELETE, "/r", TURTLE, "");
    assert_second_refused(
        pod.overlap(
            when(header::IF_MATCH, &tag, put),
            when(header::IF_MATCH, &tag, delete),
        )
        .await,
    );
    let (status, ..) = pod.send(request(Method::GET, "/r", TURTLE, "")).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_container_is_not_deleted_under_a_child_being_created() {
    let pod = Pod::new().await;
    pod.create("/c/", "").await;
    let post = request(Method::POST, "/c/", TURTLE, "<urn:s> <urn:p> 0 .");
    let outcome = pod
        .overlap(post, request(Method::DELETE, "/c/", TURTLE, ""))
        .await;
    assert_eq!(outcome, [StatusCode::CREATED, StatusCode::CONFLICT]);
}
