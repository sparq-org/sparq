//! Run the production storage, authentication, operator and drain layers over TCP.
//! The object backend uses a shared file:// namespace, separate from every index.

#[path = "replay_test_db.rs"]
mod replay_test_db;
#[cfg(feature = "sparql-endpoint")]
#[path = "replica_io.rs"]
mod replica_io;
#[path = "replica_tests.rs"]
mod replicas;

use super::*;
use auth_fixture::{KeyKit, BASE_URL, ISSUER, WEBID};
use axum::{http::StatusCode, Router};
use bytes::Bytes;
use reqwest::{Client, Method, RequestBuilder, Response};
use shipping::wire::{Cursor, Head, FEED, HEAD, IMAGE};
use solid_oidc_verifier::{config::VerifierConfig, verifier::Verifier};
use sparq_core::{shipping::Position, Graph, TxnOp};
use sparq_lws_core::{
    app::OverloadConfig,
    auth::AuthContext,
    auth_cache::SharedReplay,
    drain::Drain,
    store::{CompositeStore, EmbeddedSparqClient, SparqClient, Store},
};
use std::{future::Future, io::Write, net::SocketAddr, path::Path, sync::Arc};

const SECRET: &str = "private-feed-credential-01234567";
const SNAP: &str = "snapshot-only";
const DRAINER: &str = "ends-the-server-0123456789abcdef";
const ITEM: &str = "https://pod.example/item";

fn run(test: impl Future<Output = ()>) {
    // The native router reads the protocol and seed flags at boot. Other
    // binary tests temporarily change those variables under this same lock.
    let _guard = crate::tests::REAL_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(8 << 20)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(90), test)
            .await
            .expect("server test deadline");
    });
}

struct Site {
    data: Directory,
    objects: Directory,
    issuer: KeyKit,
    agent: KeyKit,
    replay: replay_test_db::Database,
    #[cfg(feature = "sparql-endpoint")]
    faults: replica_io::Faults,
    http: Client,
}

struct Listener {
    url: String,
    drain: Drain,
    task: tokio::task::JoinHandle<io::Result<()>>,
}

impl Listener {
    async fn start(app: Router, drain: Drain) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stop = drain.clone().stopped();
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(stop)
            .await
        });
        Self { url, drain, task }
    }

    async fn stop(self) {
        self.drain.begin(false);
        self.task.await.unwrap().unwrap();
    }
}

struct Server {
    listener: Listener,
    index: EmbeddedSparqClient,
}

impl Server {
    async fn stop(self) {
        self.listener.stop().await;
        Self::wait_for_index(self.index).await;
    }

    async fn wait_for_index(index: EmbeddedSparqClient) {
        // axum wakes the shutdown waiter before the connection tasks
        // necessarily finish dropping their last clone of the router.
        let closed = Arc::downgrade(&index.lifecycle());
        drop(index);
        tokio::time::timeout(Duration::from_secs(3), async {
            while closed.strong_count() > 0 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("server retained its index after drain");
    }
}

fn verifier_config() -> VerifierConfig {
    VerifierConfig::new(vec![ISSUER.into()], BASE_URL)
}

impl Site {
    fn new() -> Self {
        let data = Directory::new();
        let mut key = fs::OpenOptions::new();
        key.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            key.mode(0o600);
        }
        key.open(data.0.join("kek"))
            .unwrap()
            .write_all(&[0x45; 32])
            .unwrap();
        Self {
            data,
            objects: Directory::new(),
            issuer: KeyKit::generate(),
            agent: KeyKit::generate(),
            replay: replay_test_db::Database::new(),
            #[cfg(feature = "sparql-endpoint")]
            faults: replica_io::Faults::default(),
            http: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(8))
                .build()
                .unwrap(),
        }
    }

    fn config(&self, data: &Directory, options: &[(&str, &str)]) -> StorageConfig {
        let url = url::Url::from_directory_path(&self.objects.0).unwrap();
        let kek = self.data.0.join("kek");
        let mut vars = options.to_vec();
        vars.extend([
            (ENV_DATA_DIR, data.0.to_str().unwrap()),
            (ENV_BLOB_URL, url.as_str()),
            (ENV_CRYPT_KEK, kek.to_str().unwrap()),
        ]);
        config(&vars).unwrap()
    }

    fn writer(&self, encrypted: bool) -> StorageConfig {
        self.config(
            &self.data,
            &[
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_SNAPSHOT_TOKEN, SNAP),
                (ENV_CRYPT_PROVIDER, if encrypted { "local" } else { "none" }),
            ],
        )
    }

    async fn boot(&self, cfg: &StorageConfig, seed: bool) -> Server {
        self.boot_with(cfg, seed, |app| app).await
    }

    async fn boot_with(
        &self,
        cfg: &StorageConfig,
        seed: bool,
        wrap: impl FnOnce(Router) -> Router,
    ) -> Server {
        self.try_boot(cfg, seed, wrap, None).await.unwrap()
    }

    async fn try_boot(
        &self,
        cfg: &StorageConfig,
        seed: bool,
        wrap: impl FnOnce(Router) -> Router,
        reconcile: Option<Duration>,
    ) -> Result<Server, Box<dyn std::error::Error>> {
        let backend = self.replay.connect();
        cfg.bind_replay(&backend)?;
        cfg.seed_replica(BASE_URL).await?;
        let (index, blobs) = cfg.open_embedded().await?;
        if seed {
            let raw = cfg.native_blobs(None).unwrap();
            if cfg.crypt_enabled() {
                let encrypted = cfg.encrypt(Arc::new(index.clone()), raw).await.unwrap();
                seed_root(CompositeStore::new(index.clone(), encrypted)).await;
            } else {
                seed_root(CompositeStore::new(index.clone(), raw)).await;
            }
        }
        #[cfg(feature = "sparql-endpoint")]
        let blobs = self.faults.wrap(blobs);
        let verifier = Verifier::new(
            verifier_config(),
            auth_fixture::jwks_provider(&self.issuer),
            SharedReplay::new(Arc::new(backend)),
        )
        .unwrap();
        let drain = Drain::new(Some(DRAINER)).unwrap();
        let (native, start) = crate::build_app_for_backend(
            index.clone(),
            blobs,
            reconcile,
            &drain,
            cfg,
            BASE_URL,
            ISSUER,
            Duration::from_secs(300),
            AuthContext::new(verifier, BASE_URL),
            OverloadConfig::new(64, None),
            None,
        )
        .await?;
        let app = cfg
            .finish_embedded(native, index.clone(), BASE_URL, &drain)
            .await?;
        drain.ready(start);
        let listener = Listener::start(wrap(app), drain).await;
        Ok(Server { listener, index })
    }

    fn signed(&self, server: &Server, method: Method, path: &str) -> RequestBuilder {
        let proof = self.proof(&method, path, WEBID);
        self.request(server, method, path, &proof)
    }

    fn proof(&self, method: &Method, path: &str, agent: &str) -> (String, String) {
        let token =
            auth_fixture::mint_access_token_for(&self.issuer, &self.agent.thumbprint, agent);
        let proof = auth_fixture::mint_dpop_proof(
            &self.agent,
            method.as_str(),
            &format!("{BASE_URL}{path}"),
            &token,
        );
        (token, proof)
    }

    fn request(
        &self,
        server: &Server,
        method: Method,
        path: &str,
        proof: &(String, String),
    ) -> RequestBuilder {
        self.http
            .request(method, format!("{}{path}", server.listener.url))
            .header("Authorization", format!("DPoP {}", proof.0))
            .header("DPoP", &proof.1)
    }

    async fn put(&self, server: &Server, path: &str, body: &str) {
        let response = self
            .signed(server, Method::PUT, path)
            .header("content-type", "text/plain")
            .body(body.to_owned())
            .send()
            .await
            .unwrap();
        let status = response.status();
        assert!(
            status.is_success(),
            "PUT {path}: {status} {}",
            response.text().await.unwrap()
        );
    }

    async fn snapshot(&self, writer: &Server) -> String {
        let response = self
            .http
            .post(format!("{}/admin/snapshot", writer.listener.url))
            .bearer_auth(SNAP)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        response.json::<serde_json::Value>().await.unwrap()["timestamp"]
            .as_str()
            .unwrap()
            .into()
    }

    async fn head(&self, server: &Listener) -> Head {
        let response = self
            .http
            .post(format!("{}{HEAD}", server.url))
            .bearer_auth(SECRET)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        response.json().await.unwrap()
    }

    async fn feed(&self, server: &Listener, after: Position) -> Response {
        self.http
            .post(format!("{}{FEED}", server.url))
            .bearer_auth(SECRET)
            .json(&Cursor::from(after))
            .send()
            .await
            .unwrap()
    }

    async fn position(&self, server: &Server) -> Position {
        self.head(&server.listener).await.position.parse().unwrap()
    }
}

async fn seed_root(store: impl Store) {
    store
        .write(&format!("{BASE_URL}/"), Bytes::new(), "text/turtle")
        .await
        .unwrap();
    store
        .write(
            &format!("{BASE_URL}/.acl"),
            Bytes::from(root_acl("")),
            "text/turtle",
        )
        .await
        .unwrap();
}

fn root_acl(extra: &str) -> String {
    format!(
        r#"@prefix acl: <http://www.w3.org/ns/auth/acl#>.
        <#owner> a acl:Authorization; acl:agent <{WEBID}>; acl:accessTo <{BASE_URL}/>;
        acl:default <{BASE_URL}/>; acl:mode acl:Read, acl:Write, acl:Control.
        {extra}"#
    )
}

fn role(index: &Path) -> String {
    fs::read_to_string(index.join("sparq-store"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned()
}

#[test]
fn shipping_requires_a_strong_feed_token() {
    let check = |token| {
        config(&[
            (ENV_DATA_DIR, "data"),
            (ENV_BLOB_URL, "s3://bucket"),
            (ENV_SHIP_TOKEN, token),
        ])
    };
    assert_eq!(SECRET.len(), 32);
    assert!(check(SECRET).is_ok());
    for rejected in [
        "a",
        &"a".repeat(31),
        &format!("{SECRET} "),
        &format!("{SECRET}é"),
    ] {
        let message = check(rejected).unwrap_err().to_string();
        assert!(
            message.contains("at least 32") && message.contains("whole index"),
            "{message}"
        );
    }
}

#[test]
fn shipping_rejects_equal_operator_tokens_and_non_object_writers() {
    let vars = [
        (ENV_DATA_DIR, "data"),
        (ENV_BLOB_URL, "s3://bucket"),
        (ENV_SHIP_TOKEN, SECRET),
    ];
    for other in [ENV_SNAPSHOT_TOKEN, crate::ENV_DRAIN_TOKEN] {
        let mut same = vars.to_vec();
        same.push((other, SECRET));
        assert!(
            config(&same)
                .unwrap_err()
                .to_string()
                .contains("must differ"),
            "{other}"
        );
    }
    assert!(config(&[(ENV_DATA_DIR, "data"), (ENV_SHIP_TOKEN, SECRET)]).is_err());
    for (key, val) in [
        (ENV_RECLAIM_DELAY, "0"),
        (ENV_RECLAIM_DELAY, "18446744073709551615"),
        (ENV_SHIP_MAX_BYTES, "0"),
        (ENV_SHIP_TOKEN, "bad token"),
        (crate::ENV_PROTOCOL, "other"),
    ] {
        let mut invalid = vec![(key, val)];
        invalid.extend(vars);
        assert!(config(&invalid).is_err(), "{key}");
    }
    for key in [ENV_SHIP_MAX_BYTES, ENV_RECLAIM_DELAY] {
        assert!(config(&[(key, "42")]).is_err());
    }
    assert!(!format!("{:?}", config(&vars).unwrap()).contains(SECRET));
}

#[test]
fn writer_http_requires_its_own_token_and_exposes_retention_from_memory() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let server = &writer.listener;
        for path in [HEAD, IMAGE, FEED] {
            let url = format!("{}{path}", server.url);
            for token in [None, Some(SNAP), Some("wrong")] {
                let request = site.http.post(&url);
                let request = if let Some(token) = token {
                    request.bearer_auth(token)
                } else {
                    request
                };
                assert_eq!(
                    request.send().await.unwrap().status(),
                    StatusCode::UNAUTHORIZED
                );
            }
            site.put(&writer, path, "actual Solid resource").await;
            let read = site
                .signed(&writer, Method::GET, path)
                .send()
                .await
                .unwrap();
            assert_eq!(read.status(), StatusCode::OK);
            assert_eq!(read.text().await.unwrap(), "actual Solid resource");
            if path != FEED {
                for name in [path, "/admin/ship/"] {
                    assert!(site
                        .signed(&writer, Method::DELETE, name)
                        .send()
                        .await
                        .unwrap()
                        .status()
                        .is_success());
                }
            }
        }
        let calls = writer.index.engine_round_trips();
        let head = site.head(server).await;
        assert_eq!(head.reclaim_delay_secs, 60);
        assert_eq!(head.log_max_bytes, 1 << 30);
        assert!(head.latest_image.is_none());
        let replay = head.replay_id.unwrap();
        assert_eq!(replay.len(), 32);
        site.replay.offline(true);
        assert_eq!(site.head(server).await.replay_id, Some(replay.clone()));
        assert!(site
            .writer(false)
            .bind_replay(&site.replay.connect())
            .is_err());
        site.replay.offline(false);
        assert_eq!(head.fingerprint.len(), 64);
        assert_eq!(writer.index.engine_round_trips(), calls);
        let before = head.position.parse().unwrap();
        assert_eq!(
            site.feed(server, before).await.status(),
            StatusCode::NO_CONTENT
        );
        let mut ahead = before;
        ahead.seq += 1;
        assert_eq!(
            site.feed(server, ahead).await.status(),
            StatusCode::CONFLICT
        );
        for body in ["{}", r#"{"timeline":"0","after":1}"#, &"x".repeat(1025)] {
            let response = site
                .http
                .post(format!("{}{FEED}", server.url))
                .bearer_auth(SECRET)
                .body(body.to_owned())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        let id = site.snapshot(&writer).await;
        let image = site.head(server).await.latest_image.unwrap();
        assert_eq!(image.timestamp, id);
        assert_eq!(image.position, head.position);
        assert!(image.resumable);
        assert_eq!(
            role(&site.data.0.join("snapshots").join(id).join("index")),
            "root-image"
        );
        writer.stop().await;
        let options = [
            (ENV_SHIP_TOKEN, SECRET),
            (ENV_SHIP_MAX_BYTES, "1"),
            (ENV_RECLAIM_DELAY, "91"),
        ];
        let writer = site.boot(&site.config(&site.data, &options), false).await;
        site.put(&writer, "/next", "value").await;
        let head = site.head(&writer.listener).await;
        assert_eq!(head.log_max_bytes, 1);
        assert_eq!(head.replay_id, Some(replay));
        assert_eq!(head.reclaim_delay_secs, 91);
        assert!(!head.latest_image.unwrap().resumable);
        assert!(head.oldest.parse::<Position>().unwrap().seq > before.seq);
        assert_eq!(
            site.feed(&writer.listener, before).await.status(),
            StatusCode::GONE
        );
        writer.listener.drain.begin(false);
        writer.stop().await;
    });
}

#[test]
fn http_restart_resumes_but_a_commit_with_shipping_off_breaks_history() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "initial").await;
        let before = site.position(&writer).await;
        writer.stop().await;
        let writer = site.boot(&site.writer(false), false).await;
        let after = site.position(&writer).await;
        assert_ne!(after.timeline, before.timeline);
        assert_eq!(after.seq, before.seq + 1);
        let feed = site.feed(&writer.listener, before).await;
        assert_eq!(feed.status(), StatusCode::OK);
        assert!(!feed.bytes().await.unwrap().is_empty());
        writer.stop().await;

        let plain = site.boot(&site.config(&site.data, &[]), false).await;
        assert_eq!(role(&site.data.0.join("index")), "root");
        site.put(&plain, "/item", "unshipped").await;
        assert!(plain.index.ship_reader().is_none());
        let hidden = site
            .http
            .post(format!("{}{HEAD}", plain.listener.url))
            .bearer_auth(SECRET)
            .send()
            .await
            .unwrap();
        assert!(!hidden.status().is_success());
        plain.stop().await;

        let writer = site.boot(&site.writer(false), false).await;
        for cursor in [before, after] {
            assert_eq!(
                site.feed(&writer.listener, cursor).await.status(),
                StatusCode::CONFLICT
            );
        }
        let resource = site
            .signed(&writer, Method::GET, "/item")
            .send()
            .await
            .unwrap();
        assert_eq!(resource.text().await.unwrap(), "unshipped");
        writer.stop().await;
    });
}

#[test]
fn http_restore_including_encrypted_images_breaks_history_and_retires_keys() {
    run(async {
        for encrypted in [false, true] {
            let site = Site::new();
            let config = site.writer(encrypted);
            let writer = site.boot(&config, true).await;
            site.put(&writer, "/item", "before").await;
            #[cfg(unix)]
            for name in ["index", "ship"] {
                use std::os::unix::fs::PermissionsExt;
                // The journal repeats the index, so nobody else may read it either.
                let mode = fs::metadata(site.data.0.join(name)).unwrap().permissions();
                assert_eq!(mode.mode() & 0o777, 0o700, "{name}");
            }
            let at_image = site.position(&writer).await;
            let id = site.snapshot(&writer).await;
            let old_key = writer.index.get_meta(ITEM).await.unwrap().blob_key;
            assert_eq!(old_key.starts_with("e1-"), encrypted);
            site.put(&writer, "/item", "after").await;
            let at_end = site.position(&writer).await;
            assert!(at_end.seq > at_image.seq);
            writer.stop().await;
            config.restore_snapshot(&id).await.unwrap();
            assert_eq!(role(&site.data.0.join("index")), "root");
            let writer = site.boot(&site.writer(encrypted), false).await;
            for cursor in [at_image, at_end] {
                assert_eq!(
                    site.feed(&writer.listener, cursor).await.status(),
                    StatusCode::CONFLICT
                );
            }
            assert!(
                !site
                    .head(&writer.listener)
                    .await
                    .latest_image
                    .unwrap()
                    .resumable
            );
            let resource = site
                .signed(&writer, Method::GET, "/item")
                .send()
                .await
                .unwrap();
            assert_eq!(resource.status(), StatusCode::OK);
            assert_eq!(resource.text().await.unwrap(), "before");
            assert_eq!(writer.index.get_meta(ITEM).await.unwrap().blob_key, old_key);
            if encrypted {
                let names = writer
                    .index
                    .list_children("urn:x-sparq-lws:data-keys/")
                    .await
                    .unwrap();
                assert!(!names.is_empty());
                for name in &names {
                    let meta = writer.index.get_meta(name).await.unwrap();
                    let key: serde_json::Value = serde_json::from_str(&meta.etag).unwrap();
                    assert_eq!(key["current"], false);
                }
                site.put(&writer, "/item", "new key").await;
                let fresh = writer
                    .index
                    .list_children("urn:x-sparq-lws:data-keys/")
                    .await
                    .unwrap();
                assert!(fresh.iter().any(|name| !names.contains(name)));
            }
            writer.stop().await;
        }
    });
}

// The core's fault hooks are private to its own unit tests. Construct the
// durable states on either side of each activation barrier and use the real
// writer open and HTTP feed to test what a follower of the old writer sees.
#[test]
fn http_activation_crash_cuts_never_reconnect_an_unshipped_commit() {
    run(async {
        for cut in [
            "before-reset",
            "reset",
            "opening-journal",
            "opening-committed",
            "writer-marked",
        ] {
            let site = Site::new();
            let writer = site.boot(&site.writer(false), true).await;
            let old = site.position(&writer).await;
            writer.stop().await;
            let plain = site.boot(&site.config(&site.data, &[]), false).await;
            site.put(&plain, "/item", "offline").await;
            plain.stop().await;
            let index = site.data.0.join("index");
            let ship = site.data.0.join("ship");
            if cut != "before-reset" {
                fs::remove_dir_all(&ship).unwrap();
                fs::create_dir(&ship).unwrap();
            }
            if cut == "opening-journal" {
                use sparq_core::shipping::POSITION_GRAPH;
                let mut graph = Graph::open(&index).unwrap();
                let name: oxrdf::Term = oxrdf::NamedNode::new_unchecked(POSITION_GRAPH).into();
                let insert = |suffix: &str, value: String| TxnOp::Insert {
                    slot: Some(name.clone()),
                    triple: [
                        name.clone(),
                        oxrdf::NamedNode::new_unchecked(format!("{POSITION_GRAPH}#{suffix}"))
                            .into(),
                        oxrdf::Literal::new_simple_literal(value).into(),
                    ],
                };
                let timeline = "1234567890abcdef1234567890abcdef";
                graph
                    .commit_txn_ops(&[
                        TxnOp::Drop(name.clone()),
                        insert("at", format!("{timeline}.1")),
                        insert("branch", timeline.into()),
                    ])
                    .unwrap();
                assert!(index.join("txn.log").metadata().unwrap().len() > 0);
                // No materialization or marker change.
            } else if matches!(cut, "opening-committed" | "writer-marked") {
                drop(Graph::open_writer(&index, Default::default()).unwrap());
                if cut == "opening-committed" {
                    drop(Graph::open_without_shipping(&index).unwrap());
                }
            }
            assert_eq!(
                role(&index),
                if cut == "writer-marked" {
                    "root-writer"
                } else {
                    "root"
                }
            );
            let writer = site.boot(&site.writer(false), false).await;
            assert_eq!(
                site.feed(&writer.listener, old).await.status(),
                StatusCode::CONFLICT,
                "{cut}"
            );
            let read = site
                .signed(&writer, Method::GET, "/item")
                .send()
                .await
                .unwrap();
            assert_eq!(read.text().await.unwrap(), "offline", "{cut}");
            writer.stop().await;
        }
    });
}

fn stage(graph: &mut Graph, value: &str) {
    let triple = [
        oxrdf::NamedNode::new_unchecked("urn:subject").into(),
        oxrdf::NamedNode::new_unchecked("urn:predicate").into(),
        oxrdf::Literal::new_simple_literal(value).into(),
    ];
    graph
        .commit_txn_ops(&[TxnOp::Insert {
            slot: None,
            triple: triple.clone(),
        }])
        .unwrap();
    graph.apply_delta(&[triple], &[]).unwrap();
}

#[test]
fn http_feed_stops_at_the_published_offset_during_and_after_failed_checkpoint() {
    run(async {
        let site = Site::new();
        let index = site.data.0.join("index");
        let mut graph = Graph::open_writer(&index, Default::default()).unwrap();
        let drain = Drain::new(None).unwrap();
        drain.ready(|| None);
        let writer = shipping::wire::Writer {
            token: sparq_lws_core::operator::OperatorToken::new(SECRET),
            reader: graph.ship_reader().unwrap(),
            followers: Default::default(),
            // This test controls the graph's transaction boundary directly.
            // There are no retained snapshots.
            images: EmbeddedSparqClient::in_memory().unwrap(),
            fingerprint: "0".repeat(64),
            replay_id: None,
            delay: Duration::from_secs(60),
            max_bytes: 1 << 30,
            drain: drain.clone(),
        };
        let server = Listener::start(writer.routes(Router::new()), drain).await;
        let start = site
            .head(&server)
            .await
            .position
            .parse::<Position>()
            .unwrap();
        stage(&mut graph, "published");
        graph.clear_txn().unwrap();
        let published = site
            .head(&server)
            .await
            .position
            .parse::<Position>()
            .unwrap();
        assert_eq!(published.seq, start.seq + 1);
        let segment = site.data.0.join(format!("ship/{:020}.seg", published.seq));
        let first = fs::read(&segment).unwrap();
        // The oracle is the complete, committed entry without the segment header.
        let expected = &first[32..];
        assert!(!expected.is_empty());
        assert_eq!(
            site.feed(&server, start).await.bytes().await.unwrap(),
            expected
        );
        stage(&mut graph, "unpublished");
        let retained = site.data.0.join("saved-log");
        #[cfg(unix)]
        let graph = {
            // flush opens the WAL for writing after appending the complete
            // entry, before publication. A FIFO stalls that open until the
            // reader arrives, then the required seek fails.
            let wal = index.join("wal.log");
            fs::rename(&wal, &retained).unwrap();
            assert!(std::process::Command::new("mkfifo")
                .arg(&wal)
                .status()
                .unwrap()
                .success());
            let worker = std::thread::spawn(move || {
                let result = graph.clear_txn();
                (graph, result)
            });
            let appended = tokio::time::timeout(Duration::from_secs(3), async {
                while segment.metadata().unwrap().len() <= first.len() as u64
                    && !worker.is_finished()
                {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
            .await;
            let stalled = !worker.is_finished();
            let during = site.head(&server).await;
            let page = site.feed(&server, start).await;
            let status = page.status();
            let body = page.bytes().await.unwrap();
            let idle = site.feed(&server, published).await;
            let reader = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&wal)
                .unwrap();
            let (graph, result) = worker.join().unwrap();
            drop(reader);
            fs::remove_file(&wal).unwrap();
            fs::rename(&retained, &wal).unwrap();
            appended.unwrap();
            assert!(
                stalled && result.is_err(),
                "checkpoint must stall and then fail"
            );
            assert_eq!(during.position, published.to_string());
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                body, expected,
                "feed exposed unpublished bytes while checkpoint stalled"
            );
            assert_eq!(idle.status(), StatusCode::NO_CONTENT);
            graph
        };
        #[cfg(not(unix))]
        {
            let journal = index.join("txn.log");
            fs::rename(&journal, &retained).unwrap();
            assert!(graph.finish_txn().is_err());
            fs::rename(&retained, &journal).unwrap();
        }
        assert!(graph.is_frozen());
        let both = fs::read(&segment).unwrap();
        assert!(both.len() > first.len() && both.starts_with(&first));
        assert_eq!(site.head(&server).await.position, published.to_string());
        let page = site.feed(&server, start).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.bytes().await.unwrap(), expected);
        assert_eq!(
            site.feed(&server, published).await.status(),
            StatusCode::NO_CONTENT
        );
        drop(graph);
        assert_eq!(
            site.feed(&server, start).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            site.http
                .post(format!("{}{HEAD}", server.url))
                .bearer_auth(SECRET)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        server.stop().await;
        let repaired = Graph::open_writer(&index, Default::default()).unwrap();
        assert_eq!(repaired.len(), 2);
        assert!(
            repaired
                .ship_reader()
                .unwrap()
                .head()
                .unwrap()
                .history
                .position()
                .seq
                > published.seq
        );
    });
}

#[test]
fn the_fingerprint_binds_the_blob_format_origin_protocol_and_pod_scope() {
    run(async {
        let site = Site::new();
        let plain = site.writer(false);
        let writer = site.boot(&plain, true).await;
        let fingerprint = site.head(&writer.listener).await.fingerprint;
        assert_eq!(fingerprint, plain.fingerprint(BASE_URL).unwrap());
        assert_ne!(
            fingerprint,
            plain.fingerprint("https://other.example").unwrap()
        );
        let lws = site.config(
            &site.data,
            &[(ENV_SHIP_TOKEN, SECRET), (crate::ENV_PROTOCOL, "lws")],
        );
        assert_ne!(fingerprint, lws.fingerprint(BASE_URL).unwrap());
        let wrong_format = site.writer(true);
        assert!(wrong_format.fingerprint(BASE_URL).is_err());
        writer.stop().await;

        let encrypted = site.writer(true);
        let writer = site.boot(&encrypted, false).await;
        let next = site.head(&writer.listener).await.fingerprint;
        assert_ne!(fingerprint, next);
        let fixed = site.config(
            &site.data,
            &[
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_CRYPT_PROVIDER, "local"),
                (ENV_CRYPT_SCOPE, "https://pod.example/"),
            ],
        );
        assert_ne!(next, fixed.fingerprint(BASE_URL).unwrap());
        writer.stop().await;
    });
}
