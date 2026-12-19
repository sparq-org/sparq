//! Native drain and single-writer handover, with no network listeners.
#![cfg(not(target_arch = "wasm32"))]

use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use sparq_lws_core::app::{with_overload_layers, OverloadConfig};
use sparq_lws_core::drain::Drain;
use sparq_lws_core::ldp::cors::CorsPolicy;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tower::ServiceExt;

const TOKEN: &str = "operator-token-0123456789abcdef0123";
const AUTH: &str = "Bearer operator-token-0123456789abcdef0123";
const ADMIN: &str = "/admin/drain";

async fn send(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

async fn get(app: &Router, path: &str) -> Response {
    send(app, Request::get(path).body(Body::empty()).unwrap()).await
}

async fn drain_post(app: &Router, values: &[&str]) -> StatusCode {
    let mut req = Request::post(ADMIN);
    for value in values {
        req = req.header(header::AUTHORIZATION, *value);
    }
    send(app, req.body(Body::empty()).unwrap()).await.status()
}

async fn assert_retry(response: Response) {
    assert_eq!(response.status(), 503);
    assert_eq!(response.headers()[header::RETRY_AFTER], "2");
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(problem["status"], 503);
    assert!(problem["title"].as_str().is_some_and(|s| !s.is_empty()));
}

fn router(drain: &Drain) -> Router {
    let app = Router::new().fallback(|| async { StatusCode::OK });
    drain.wrap(
        with_overload_layers(app, OverloadConfig::new(8, None)),
        CorsPolicy::from_origins("https://app.example").unwrap(),
        Some("/pod/.lws/sparql".into()),
    )
}

#[tokio::test]
async fn only_the_configured_operator_can_drain_and_reads_continue() {
    for invalid in ["", " ", "one two", "bad\n", "operator"] {
        assert!(Drain::new(Some(invalid)).is_err());
    }
    let off = Drain::new(None).unwrap();
    off.ready(|| None);
    assert_eq!(drain_post(&router(&off), &[AUTH]).await, 404);

    let drain = Drain::new(Some(TOKEN)).unwrap();
    let app = router(&drain);
    assert_eq!(get(&app, "/readyz").await.status(), 503);
    assert_eq!(get(&app, "/livez").await.status(), 200);
    drain.ready(|| None);
    for bad in [
        &[][..],
        &["Bearer wrong"],
        &["DPoP operator-token-0123456789abcdef0123"],
        &[AUTH, AUTH],
    ] {
        assert_eq!(drain_post(&app, bad).await, 401);
        assert_eq!(get(&app, "/readyz").await.status(), 200);
    }
    assert_eq!(drain_post(&app, &[AUTH]).await, 202);
    assert_eq!(drain_post(&app, &[AUTH]).await, 202);
    assert_eq!(get(&app, "/readyz").await.status(), 503);
    assert_eq!(get(&app, "/livez").await.status(), 200);
    for method in ["GET", "HEAD", "OPTIONS", "QUERY"] {
        let req = Request::builder()
            .method(method)
            .uri("/pod/item")
            .body(Body::empty())
            .unwrap();
        assert_eq!(send(&app, req).await.status(), 200);
    }
    let upgrade = Request::get("/pod/.lws/crdt/socket")
        .header(header::UPGRADE, "websocket")
        .body(Body::empty())
        .unwrap();
    assert_retry(send(&app, upgrade).await).await;
    let query = Request::post("/pod/.lws/sparql?x=y")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, query).await.status(), 200);
    for method in ["POST", "DELETE", "PUT", "PATCH"] {
        let req = Request::builder()
            .method(method)
            .uri("/other/.lws/sparql")
            .header(header::ORIGIN, "https://app.example")
            .body(Body::empty())
            .unwrap();
        let response = send(&app, req).await;
        assert_eq!(response.status(), 503, "{method} escaped drain");
        assert_eq!(
            response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://app.example"
        );
        assert_retry(response).await;
    }
}

#[tokio::test]
async fn ordinary_shutdown_finishes_serving_before_checkpoint() {
    let drain = Drain::new(None).unwrap();
    drain.ready(|| None);
    let (done, mut served) = oneshot::channel();
    let serve = async {
        drain.clone().stopped().await;
        done.send(()).unwrap();
        Err("listener")
    };
    let checkpoint = async {
        assert_eq!(served.try_recv(), Ok(()));
        Ok(())
    };
    let run = drain.run(serve, async { false }, checkpoint);
    assert_eq!(
        timeout(Duration::from_secs(5), run).await.unwrap(),
        Err("listener")
    );
}

#[tokio::test]
async fn shutdown_waits_for_detached_work_and_stops_even_on_checkpoint_error() {
    // Handover and ordinary shutdown share the barrier.
    for handover in [true, false] {
        detached_work_delays_checkpoint(handover).await;
    }
}

async fn detached_work_delays_checkpoint(handover: bool) {
    use axum::Extension;
    use sparq_lws_core::overload::AdmissionSlot;

    let drain = Drain::new(None).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let app = Router::new().fallback(move |Extension(slot): Extension<AdmissionSlot>| {
        let tx = tx.clone();
        async move {
            tx.send(slot).await.unwrap();
            StatusCode::ACCEPTED
        }
    });
    let app = drain.wrap(
        with_overload_layers(app, OverloadConfig::new(2, None)),
        CorsPolicy::default(),
        None,
    );
    drain.ready(|| None);
    assert_eq!(
        send(&app, Request::put("/item").body(Body::empty()).unwrap())
            .await
            .status(),
        202
    );
    let slot = rx.recv().await.unwrap();
    let (started, mut checkpoint) = oneshot::channel();
    let serve = async {
        drain.clone().stopped().await;
        Ok(())
    };
    let run = drain.run(serve, async move { handover }, async {
        started.send(()).unwrap();
        Err("checkpoint")
    });
    tokio::pin!(run);
    assert!(futures_util::poll!(&mut run).is_pending());
    assert_eq!(get(&app, "/readyz").await.status(), 503);
    assert_retry(send(&app, Request::put("/item").body(Body::empty()).unwrap()).await).await;
    assert_eq!(
        checkpoint.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    );
    drop(slot);
    assert_eq!(
        timeout(Duration::from_secs(5), run).await.unwrap(),
        Err("checkpoint")
    );
    checkpoint.await.unwrap();
}

#[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
#[path = "../src/lock_wait.rs"]
mod lock_wait;

#[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
mod durable {
    use super::*;
    use axum::http::HeaderValue;
    use bytes::Bytes;
    use sparq_lws_core::lws::{self, LwsConfig};
    use sparq_lws_core::store::{blob_fs::FsBlobStore, CompositeStore, EmbeddedSparqClient};
    use std::{fs, future::pending, io, path::Path};

    const BASE: &str = "https://pod.example";
    const FORMAT: &str = r#"{"schema":1,"index":{"major":1},"blobs":{"major":1}}"#;

    async fn boot(dir: &Path, client: &EmbeddedSparqClient) -> (Router, Drain) {
        let store = CompositeStore::new(
            client.clone(),
            FsBlobStore::open(dir.join("blobs")).unwrap(),
        );
        let mut cfg = LwsConfig::new(BASE);
        cfg.open = true;
        let app = lws::router(store, cfg).await.unwrap();
        let drain = Drain::new(Some(TOKEN)).unwrap();
        let app = drain.wrap(
            with_overload_layers(app, OverloadConfig::new(8, None)),
            CorsPolicy::default(),
            None,
        );
        assert_eq!(get(&app, "/readyz").await.status(), 503);
        (app, drain)
    }

    async fn check(app: &Router, bytes: &[u8], tag: &HeaderValue) {
        let response = get(app, "/item").await;
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()[header::ETAG], *tag);
        assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap(), bytes);
    }

    fn put(body: Body) -> Request<Body> {
        Request::put("/item")
            .header(header::IF_MATCH, "*")
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(body)
            .unwrap()
    }

    fn ready(drain: &Drain) -> oneshot::Receiver<()> {
        let (gc, stopped) = oneshot::channel();
        drain.ready(|| {
            Some(tokio::spawn(async move {
                let _gc = gc;
                pending::<()>().await
            }))
        });
        stopped
    }

    #[tokio::test]
    async fn flip_and_rollback_over_the_same_index() {
        timeout(Duration::from_secs(30), flip()).await.unwrap();
    }

    async fn flip() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let index = root.join("index");
        fs::write(root.join("format.json"), FORMAT).unwrap();
        let mut client = EmbeddedSparqClient::open_or_create(&index).unwrap();
        let (mut app, mut drain) = boot(root, &client).await;
        let mut previous = "seed";
        let mut stopped = ready(&drain);
        let create = Request::post("/")
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header("slug", "item")
            .body(Body::from(previous))
            .unwrap();
        let created = send(&app, create).await;
        assert_eq!(created.status(), 201);
        let mut tag = created.headers()[header::ETAG].clone();

        for (admitted, retry) in [("blue", "green"), ("green again", "rollback")] {
            let (contended, waiting) = oneshot::channel();
            let path = index.clone();
            let waiter = tokio::task::spawn_blocking(move || {
                let mut notify = Some(contended);
                lock_wait::open_with_retry(&path, Duration::from_secs(10), |dir| {
                    let result = EmbeddedSparqClient::open_or_create(dir);
                    if result
                        .as_ref()
                        .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
                    {
                        if let Some(tx) = notify.take() {
                            tx.send(()).unwrap();
                        }
                    }
                    result
                })
            });
            waiting.await.unwrap();
            assert_eq!(get(&app, "/readyz").await.status(), 200);
            let (start, started) = oneshot::channel();
            let (release, released) = oneshot::channel();
            let body = Body::from_stream(futures_util::stream::once(async move {
                start.send(()).unwrap();
                released.await.unwrap();
                Ok::<_, io::Error>(Bytes::from_static(admitted.as_bytes()))
            }));
            let inflight = tokio::spawn(app.clone().oneshot(put(body)));
            started.await.unwrap();
            assert!(fs::metadata(index.join("txn.log")).unwrap().len() > 0);
            let serving = async {
                assert_eq!(drain_post(&app, &[AUTH]).await, 202);
                // A preStop POST can immediately be followed by ordinary SIGTERM.
                drain.begin(false);
                drain.ready(|| panic!("reconciler restarted during drain"));
                let stop = drain.clone().stopped();
                tokio::pin!(stop);
                assert!(futures_util::poll!(&mut stop).is_pending());
                // Cancellation must happen at drain start, even with a stalled request.
                assert!(stopped.await.is_err());
                assert!(!waiter.is_finished());
                assert_eq!(get(&app, "/readyz").await.status(), 503);
                check(&app, previous.as_bytes(), &tag).await;
                assert_retry(send(&app, put(Body::from(retry))).await).await;
                release.send(()).unwrap();
                let response = inflight.await.unwrap().unwrap();
                assert!(response.status().is_success());
                tag = response.headers()[header::ETAG].clone();
                stop.await;
                assert_eq!(fs::metadata(index.join("txn.log")).unwrap().len(), 0);
                check(&app, admitted.as_bytes(), &tag).await;
                Ok(())
            };
            drain
                .run(serving, pending(), client.compact())
                .await
                .unwrap();
            drop((app, client));
            client = waiter.await.unwrap().unwrap();
            (app, drain) = boot(root, &client).await;
            stopped = ready(&drain);
            assert_eq!(get(&app, "/readyz").await.status(), 200);
            check(&app, admitted.as_bytes(), &tag).await;
            let response = send(&app, put(Body::from(retry))).await;
            assert!(response.status().is_success());
            tag = response.headers()[header::ETAG].clone();
            previous = retry;
            check(&app, previous.as_bytes(), &tag).await;
        }
        drain.begin(false);
        assert!(stopped.await.is_err());
    }

    #[tokio::test]
    async fn incompatible_green_refuses_while_blue_stays_writable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("format.json"), FORMAT).unwrap();
        let client = EmbeddedSparqClient::open_or_create(&root.join("index")).unwrap();
        let (app, drain) = boot(root, &client).await;
        drain.ready(|| None);
        for plane in ["index", "blobs"] {
            let mut marker: serde_json::Value = serde_json::from_str(FORMAT).unwrap();
            marker[plane]["major"] = 99.into();
            fs::write(root.join("format.json"), marker.to_string()).unwrap();
            let refused = std::process::Command::new(env!("CARGO_BIN_EXE_sparq-lws-core"))
                .env_clear()
                .env("SOLID_SERVER_DATA_DIR", root)
                .env("SOLID_SERVER_WAIT_FOR_LOCK_SECS", "1")
                .output()
                .unwrap();
            assert!(!refused.status.success());
            assert!(String::from_utf8_lossy(&refused.stderr).contains("unsupported format.json"));
            assert_eq!(get(&app, "/readyz").await.status(), 200);
            let req = Request::post("/")
                .header("slug", plane)
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from(plane))
                .unwrap();
            assert_eq!(send(&app, req).await.status(), 201);
            assert_eq!(get(&app, &format!("/{plane}")).await.status(), 200);
        }
    }
}
