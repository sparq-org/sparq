//! Maintenance, browser failures and private writer transport.
use super::*;
use crate::tests::RealEnvVar;

#[test]
fn graceful_replica_shutdown_folds_the_journal_and_resumes_at_the_same_position() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "initial").await;
        let image = site.image(&writer).await;
        let data = Directory::new();
        let configure = || site.follower(&data, &writer.listener.url, 2000);
        let cfg = configure();
        cfg.bootstrap_replica(&image).await.unwrap();
        let replica = site.boot(&cfg, false).await;
        site.put(&writer, "/item", "applied").await;
        assert_eq!(body(site.read(&replica, "/item").await).await, "applied");
        let head = site.position(&writer).await;
        let journal = data.0.join("index/txn.log");
        assert!(!fs::read(&journal).unwrap().is_empty());
        assert_eq!(
            replica.index.replica_history().await.unwrap().position(),
            head
        );

        // Use the binary's actual shutdown handle and drain barrier.
        let mut shutdown = StorageShutdown::default();
        shutdown.retain(&cfg, &replica.index);
        let drain = &replica.listener.drain;
        let task = replica.listener.task;
        drain
            .run(
                async move {
                    task.await.unwrap()?;
                    Ok(())
                },
                async { false },
                shutdown.compact(),
            )
            .await
            .unwrap();
        assert!(!drain.unfinished());
        assert!(
            fs::read(&journal).unwrap().is_empty(),
            "replica journal not folded"
        );
        assert_eq!(
            replica.index.replica_history().await.unwrap().position(),
            head
        );
        Server::wait_for_index(replica.index).await;

        let replica = site.boot(&configure(), false).await;
        assert_eq!(
            replica.index.replica_history().await.unwrap().position(),
            head
        );
        assert_eq!(body(site.read(&replica, "/item").await).await, "applied");
        site.put(&writer, "/item", "after restart").await;
        assert_eq!(
            body(site.read(&replica, "/item").await).await,
            "after restart"
        );
        assert_eq!(
            replica.index.replica_history().await.unwrap().position(),
            site.position(&writer).await
        );
        replica.stop().await;
        writer.stop().await;
    });
}

/// The automatic compaction, which runs while either server is serving.
#[test]
fn compaction_while_serving_keeps_the_feed_and_the_applied_position() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "initial").await;
        let image = site.image(&writer).await;
        let (dir, replica) = site.follow(&image, &writer.listener.url, 2000).await;
        for (server, data) in [(&writer, &site.data), (&replica, &dir)] {
            for i in 0..12 {
                site.put(&writer, "/item", &format!("before {i}")).await;
            }
            assert_eq!(body(site.read(&replica, "/item").await).await, "before 11");
            let index = data.0.join("index");
            let worth_folding = || {
                let logs = super::super::embedded::logs(&index).into_iter();
                logs.filter(|log| log.ends_with("wal.log"))
                    .filter(|log| fs::metadata(log).unwrap().len() >= 4096)
                    .count()
            };
            assert!(worth_folding() > 0);
            wal_compaction::check(&server.index, &index, 1, |_| None)
                .await
                .unwrap();
            assert_eq!(worth_folding(), 0);
            site.put(&writer, "/item", "after").await;
            assert_eq!(body(site.read(&replica, "/item").await).await, "after");
            assert_eq!(
                replica.index.replica_history().await.unwrap().position(),
                site.position(&writer).await
            );
        }
        replica.stop().await;
        writer.stop().await;
    });
}

#[test]
fn replica_refusals_share_the_servers_cors_policy() {
    const ALLOWED: &str = "https://editor.example";
    run(async {
        let _origin = RealEnvVar::set("SOLID_SERVER_CORS_ORIGINS", Some(ALLOWED));
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let relay = Relay::start(&site, &writer).await;
        let (_dir, replica) = site
            .follow(&site.image(&writer).await, relay.url(), 1200)
            .await;
        relay.polling().await;
        relay.head(Mode::Error(StatusCode::SERVICE_UNAVAILABLE));
        for origin in [ALLOWED, "https://other.example"] {
            for (method, code) in [(Method::PUT, 421), (Method::GET, 503)] {
                let response = site
                    .http
                    .request(method, format!("{}/item", replica.listener.url))
                    .header("origin", origin)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status().as_u16(), code);
                let headers = response.headers();
                assert!(
                    headers.get_all("vary").iter().any(|v| v
                        .to_str()
                        .unwrap()
                        .split(',')
                        .any(|p| p.trim().eq_ignore_ascii_case("origin"))),
                    "{headers:?}"
                );
                if origin == ALLOWED {
                    assert_eq!(headers["access-control-allow-origin"], ALLOWED);
                    assert_eq!(headers["access-control-allow-credentials"], "true");
                    if code == 503 {
                        assert_eq!(headers["retry-after"], "1");
                        assert!(headers["access-control-expose-headers"]
                            .to_str()
                            .unwrap()
                            .split(',')
                            .any(|p| p.trim().eq_ignore_ascii_case("retry-after")));
                    }
                } else {
                    assert!(!headers.contains_key("access-control-allow-origin"));
                    assert!(!headers.contains_key("access-control-allow-credentials"));
                }
            }
        }
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

const CA_FILE: &str = "SOLID_SERVER_REPLICA_CA_FILE";
const CA_PEM: &[u8] = include_bytes!("../tests/fixtures/test-ca.pem");

#[test]
fn replica_ca_file_must_be_a_nonempty_valid_bundle_on_a_replica() {
    let data = Directory::new();
    let file = data.0.join("bundle.pem");
    let mut options = vec![
        (ENV_DATA_DIR, data.0.to_str().unwrap()),
        (ENV_BLOB_URL, "file:///objects/"),
        (ENV_SHIP_TOKEN, SECRET),
        (CA_FILE, file.to_str().unwrap()),
        (ENV_REPLICA_OF, "https://writer.example"),
    ];
    let invalid = || assert!(config(&options).unwrap_err().to_string().contains(CA_FILE));
    invalid();
    for contents in [
        b"".as_slice(),
        b"plain text",
        b"-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n",
    ] {
        fs::write(&file, contents).unwrap();
        invalid();
    }
    let bad = b"\n-----BEGIN CERTIFICATE-----\n%%\n-----END CERTIFICATE-----\n";
    fs::write(&file, [CA_PEM, bad].concat()).unwrap();
    invalid();
    fs::write(&file, [CA_PEM, b"\n", CA_PEM].concat()).unwrap();
    config(&options).unwrap();
    options.pop();
    assert!(
        config(&options).is_err(),
        "writer accepted replica CA settings"
    );
    assert!(config(&[(CA_FILE, file.to_str().unwrap())]).is_err());
}

#[test]
fn only_the_replica_configured_with_the_private_ca_trusts_the_https_writer() {
    run(async {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let site = Site::new();
        let mut copy = None;
        let writer = site
            .boot_with(&site.writer(false), true, |app| {
                copy = Some(app.clone());
                app
            })
            .await;
        site.put(&writer, "/item", "image").await;
        let image = site.image(&writer).await;
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem(
            include_bytes!("../tests/fixtures/test-cert.pem").to_vec(),
            include_bytes!("../tests/fixtures/test-key.pem").to_vec(),
        )
        .await
        .unwrap();
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        tcp.set_nonblocking(true).unwrap();
        let origin = format!("https://{}", tcp.local_addr().unwrap());
        let handle = axum_server::Handle::new();
        let server = axum_server::from_tcp_rustls(tcp, tls)
            .unwrap()
            .handle(handle.clone());
        let app = copy
            .unwrap()
            .into_make_service_with_connect_info::<SocketAddr>();
        let listener = tokio::spawn(server.serve(app));

        let data = Directory::new();
        let ca = site.data.0.join("private-ca.pem");
        fs::write(&ca, CA_PEM).unwrap();
        let cfg = site.config(
            &data,
            &[
                (ENV_REPLICA_OF, origin.as_str()),
                (ENV_SHIP_TOKEN, SECRET),
                (CA_FILE, ca.to_str().unwrap()),
                (ENV_REPLICA_WAIT, "2500"),
            ],
        );
        cfg.bootstrap_replica(&image).await.unwrap();
        let trusted = site.boot(&cfg, false).await;
        site.put(&writer, "/item", "shipped").await;
        assert_eq!(body(site.read(&trusted, "/item").await).await, "shipped");
        // Using a private root for one replica must not change the defaults
        // of another client in this same process.
        let (_other, untrusted) = site.follow(&image, &origin, 1000).await;
        refused(site.read(&untrusted, "/item").await).await;
        refused(site.live(&untrusted, "/readyz").await).await;
        assert_eq!(body(site.read(&trusted, "/item").await).await, "shipped");

        untrusted.stop().await;
        trusted.stop().await;
        handle.graceful_shutdown(Some(Duration::from_secs(2)));
        listener.await.unwrap().unwrap();
        writer.stop().await;
    });
}

#[test]
fn delayed_cursor_gets_408_and_the_replica_retries() {
    use axum::{
        body::Body,
        extract::Request,
        middleware::{from_fn, Next},
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    run(async {
        let site = Site::new();
        let first = Arc::new(AtomicBool::new(true));
        let (status, mut observed) = tokio::sync::mpsc::channel(1);
        let writer = site
            .boot_with(&site.writer(false), true, |app| {
                app.layer(from_fn(move |mut req: Request, next: Next| {
                    let delay = req.uri().path() == FEED && first.swap(false, Ordering::Relaxed);
                    let status = status.clone();
                    async move {
                        if delay {
                            let body = std::mem::take(req.body_mut());
                            *req.body_mut() =
                                Body::from_stream(futures_util::stream::once(async {
                                    sleep(Duration::from_secs(3)).await;
                                    axum::body::to_bytes(body, 1024).await
                                }));
                        }
                        let reply = next.run(req).await;
                        if delay {
                            status.send(reply.status()).await.unwrap();
                        }
                        reply
                    }
                }))
            })
            .await;
        let image = site.image(&writer).await;
        site.put(&writer, "/item", "after retry").await;
        let (_data, replica) = site.follow(&image, &writer.listener.url, 1000).await;
        assert_eq!(observed.recv().await, Some(StatusCode::REQUEST_TIMEOUT));
        at(&replica, site.position(&writer).await).await;
        assert_eq!(
            body(site.read(&replica, "/item").await).await,
            "after retry"
        );
        replica.stop().await;
        writer.stop().await;
    });
}

#[test]
fn position_waiters_are_bounded_without_blocking_liveness_or_routing() {
    use axum::{body::Body, extract::Request};
    use tower::ServiceExt;

    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let relay = Relay::start(&site, &writer).await;
        let data = Directory::new();
        let cfg = site.follower(&data, relay.url(), 5000);
        cfg.bootstrap_replica(&site.image(&writer).await)
            .await
            .unwrap();
        let mut router = None;
        let replica = site
            .boot_with(&cfg, false, |app| {
                router = Some(app.clone());
                app
            })
            .await;
        relay.polling().await;
        relay.feed(Mode::Pause);
        site.put(&writer, "/item", "new").await;
        let router = router.unwrap();
        let mut waiting = Vec::new();
        for _ in 0..1024 {
            let req = Request::builder().uri("/item").body(Body::empty()).unwrap();
            let mut read = Box::pin(router.clone().oneshot(req));
            assert!(futures_util::poll!(read.as_mut()).is_pending());
            waiting.push(read);
        }
        drop(router);
        let full = timeout(Duration::from_secs(1), site.live(&replica, "/item"))
            .await
            .expect("queued behind the position waiters");
        refused(full).await;
        // The probe has places of its own: it waits, and is not refused.
        let mut probe = Box::pin(site.live(&replica, "/readyz"));
        assert!(timeout(Duration::from_millis(500), &mut probe)
            .await
            .is_err());
        assert_eq!(body(site.live(&replica, "/livez").await).await, "live\n");
        assert_eq!(
            site.live(&replica, "/admin/other").await.status(),
            StatusCode::MISDIRECTED_REQUEST
        );
        relay.feed(Mode::Pass);
        assert_eq!(probe.await.status(), StatusCode::OK);
        drop(waiting);
        assert_eq!(body(site.read(&replica, "/item").await).await, "new");
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn feed_timeout_reports_a_safe_reason_and_progress_resets_the_idle_limit() {
    use axum::{
        body::Body,
        extract::Request,
        middleware::{from_fn, Next},
    };
    use futures_util::StreamExt;
    use tokio::time::{advance, pause, resume};

    let _guard = crate::tests::REAL_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let site = Site::new();
            let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let (chunks, mut sent) = tokio::sync::mpsc::unbounded_channel();
            let writer = site
                .boot_with(&site.writer(false), true, |app| {
                    app.layer(from_fn(move |req: Request, next: Next| {
                        let feed = req.uri().path() == FEED;
                        let stall = feed && first.swap(false, std::sync::atomic::Ordering::Relaxed);
                        let chunks = chunks.clone();
                        async move {
                            let mut reply = next.run(req).await;
                            if feed && reply.status() == StatusCode::OK {
                                let bytes =
                                    axum::body::to_bytes(std::mem::take(reply.body_mut()), 1 << 20)
                                        .await
                                        .unwrap();
                                reply.headers_mut().remove("content-length");
                                let parts = [bytes.slice(..1), bytes.slice(1..2), bytes.slice(2..)];
                                *reply.body_mut() = Body::from_stream(
                                    futures_util::stream::iter(parts).enumerate().then(
                                        move |(i, chunk)| {
                                            let chunks = chunks.clone();
                                            async move {
                                                if i > 0 {
                                                    sleep(Duration::from_secs(if stall {
                                                        60
                                                    } else {
                                                        15
                                                    }))
                                                    .await;
                                                }
                                                chunks.send(i).unwrap();
                                                Ok::<_, io::Error>(chunk)
                                            }
                                        },
                                    ),
                                );
                            }
                            reply
                        }
                    }))
                })
                .await;
            let image = site.image(&writer).await;
            site.put(&writer, "/item", "slow").await;
            let (_data, replica) = site.follow(&image, &writer.listener.url, 600).await;
            let mut chunk = async |expected| {
                assert_eq!(
                    timeout(Duration::from_secs(3), sent.recv()).await.unwrap(),
                    Some(expected)
                );
                // Let the loopback client consume the chunk before advancing its clock.
                sleep(Duration::from_millis(50)).await;
            };
            let jump = async |secs| {
                pause();
                advance(Duration::from_secs(secs)).await;
                resume();
            };
            chunk(0).await;
            // A single idle interval expires the body and starts a new pull.
            jump(31).await;
            chunk(0).await;
            assert_eq!(
                refused(site.live(&replica, "/readyz").await).await,
                "writer feed timed out"
            );
            // This transfer exceeds the old whole-body deadline but never goes idle.
            jump(16).await;
            chunk(1).await;
            jump(16).await;
            chunk(2).await;
            at(&replica, site.position(&writer).await).await;
            assert_eq!(
                site.live(&replica, "/readyz").await.status(),
                StatusCode::OK
            );
            replica.stop().await;
            writer.stop().await;
        });
}
