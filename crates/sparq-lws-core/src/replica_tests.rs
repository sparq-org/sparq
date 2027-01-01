//! End-to-end replicas. All writer and replica requests, including checks and
//! feed transfers, use real TCP listeners in this process.
use super::*;
use tokio::time::{sleep, timeout};

const OTHER: &str = "https://friend.example/profile#me";

impl Site {
    fn follower(&self, data: &Directory, origin: &str, wait_ms: u64) -> StorageConfig {
        self.config(
            data,
            &[
                (ENV_REPLICA_OF, origin),
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_REPLICA_WAIT, &wait_ms.to_string()),
            ],
        )
    }

    async fn image(&self, writer: &Server) -> PathBuf {
        self.data
            .0
            .join("snapshots")
            .join(self.snapshot(writer).await)
    }

    async fn follow(&self, image: &Path, origin: &str, wait_ms: u64) -> (Directory, Server) {
        let data = Directory::new();
        let cfg = self.follower(&data, origin, wait_ms);
        cfg.bootstrap_replica(image).await.unwrap();
        let replica = self.boot(&cfg, false).await;
        (data, replica)
    }

    async fn live(&self, server: &Server, path: &str) -> Response {
        self.http
            .get(format!("{}{path}", server.listener.url))
            .send()
            .await
            .unwrap()
    }

    async fn read(&self, server: &Server, path: &str) -> Response {
        self.signed(server, Method::GET, path).send().await.unwrap()
    }

    async fn upload(&self, writer: &Server, path: &str, mime: &str, body: &str) {
        let r = self
            .signed(writer, Method::PUT, path)
            .header("content-type", mime)
            .body(body.to_owned())
            .send()
            .await
            .unwrap();
        let status = r.status();
        assert!(
            status.is_success(),
            "PUT {path} {status} {}",
            r.text().await.unwrap()
        );
    }

    async fn for_agent(&self, server: &Server, path: &str, agent: &str) -> Response {
        let proof = self.proof(&Method::GET, path, agent);
        self.request(server, Method::GET, path, &proof)
            .send()
            .await
            .unwrap()
    }
}

async fn body(r: Response) -> String {
    let status = r.status();
    let text = r.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    text
}

async fn at(server: &Server, position: Position) {
    timeout(Duration::from_secs(5), async {
        loop {
            let history = server.index.replica_history().await.unwrap();
            if history.position() == position {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("replica did not apply the writer's position");
}

#[cfg(unix)]
#[test]
fn bootstrap_and_compaction_keep_replica_directories_private() {
    use std::os::unix::fs::PermissionsExt;

    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let image = site.image(&writer).await;
        for existing in [false, true] {
            let data = Directory::new();
            if existing {
                fs::set_permissions(&data.0, PermissionsExt::from_mode(0o751)).unwrap();
            } else {
                fs::remove_dir(&data.0).unwrap();
            }
            let cfg = site.follower(&data, &writer.listener.url, 2000);
            cfg.bootstrap_replica(&image).await.unwrap();
            let modes = || {
                [&data.0, &data.0.join("index")]
                    .map(|p| fs::metadata(p).unwrap().permissions().mode() & 0o777)
            };
            let expected = [if existing { 0o751 } else { 0o700 }, 0o700];
            assert_eq!(modes(), expected);
            let replica = site.boot(&cfg, false).await;
            site.put(&writer, "/item", if existing { "second" } else { "first" })
                .await;
            at(&replica, site.position(&writer).await).await;
            replica.index.compact().await.unwrap();
            assert_eq!(modes(), expected);
            replica.stop().await;
        }
        writer.stop().await;
    });
}

#[test]
fn bootstrap_validates_image_and_role_and_resumes_after_restart() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "before").await;
        let image = site.image(&writer).await;
        let origin = &writer.listener.url;
        let data = Directory::new();
        let cfg = site.follower(&data, origin, 2000);
        assert!(cfg.open_embedded().await.is_err());
        for file in ["position", "blob-keys.txt", "format.json"] {
            let original = fs::read(image.join(file)).unwrap();
            fs::write(image.join(file), b"damaged").unwrap();
            assert!(cfg.bootstrap_replica(&image).await.is_err(), "{file}");
            assert!(!data.0.join("index").exists());
            fs::write(image.join(file), original).unwrap();
        }
        cfg.bootstrap_replica(&image).await.unwrap();
        assert!(cfg.bootstrap_replica(&image).await.is_err());
        assert!(cfg.restore_snapshot("1").await.is_err());
        assert!(site.config(&data, &[]).open_embedded().await.is_err());
        assert!(site
            .config(&data, &[(ENV_SHIP_TOKEN, SECRET)])
            .open_embedded()
            .await
            .is_err());
        // The writer's snapshot is not in the replica's directory. Its key list stays all the same.
        let lists = site.objects.0.join("pins");
        let list = lists.join(image.file_name().unwrap());
        let id = image.file_name().unwrap().to_str().unwrap();
        for cfg in [&cfg, &site.config(&data, &[(ENV_SHIP_TOKEN, SECRET)])] {
            assert!(cfg.forget_snapshot(id).await.is_err());
            assert!(list.is_file());
        }
        assert_eq!(role(&data.0.join("index")), "root-replica");

        // A replica deletes no blobs, so it starts without the key lists.
        fs::write(lists.join("1"), b"damaged").unwrap();
        let replica = site.boot(&cfg, false).await;
        assert_eq!(
            site.live(&replica, "/readyz").await.status(),
            StatusCode::OK
        );
        assert_eq!(body(site.read(&replica, "/item").await).await, "before");
        site.put(&writer, "/item", "after").await;
        assert_eq!(body(site.read(&replica, "/item").await).await, "after");
        at(&replica, site.position(&writer).await).await;
        replica.stop().await;
        site.put(&writer, "/item", "offline").await;
        let replica = site.boot(&site.follower(&data, origin, 2000), false).await;
        assert_eq!(body(site.read(&replica, "/item").await).await, "offline");
        replica.stop().await;
        writer.stop().await;
    });
}

#[test]
fn revocation_is_immediate_on_every_replica_including_warm_acl_caches() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "visible").await;
        let grant = root_acl(&format!(
            "<#friend> a acl:Authorization; acl:agent <{OTHER}>; acl:default <{BASE_URL}/>; acl:mode acl:Read."
        ));
        site.upload(&writer, "/.acl", "text/turtle", &grant).await;
        let image = site.image(&writer).await;
        let (_a, first) = site.follow(&image, &writer.listener.url, 2000).await;
        let (_b, second) = site.follow(&image, &writer.listener.url, 2000).await;
        for server in [&first, &second] {
            assert_eq!(
                body(site.for_agent(server, "/item", OTHER).await).await,
                "visible"
            );
        }
        site.upload(&writer, "/.acl", "text/turtle", &root_acl(""))
            .await;
        let (a, b) = tokio::join!(
            site.for_agent(&first, "/item", OTHER),
            site.for_agent(&second, "/item", OTHER)
        );
        for denied in [a, b] {
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        }
        for server in [first, second] {
            assert_eq!(body(site.read(&server, "/item").await).await, "visible");
            server.stop().await;
        }
        writer.stop().await;
    });
}

/// Under Access Control Policy, a replica that has a document's rules evaluated drops them with the
/// writer's next change of any document they came from.
#[cfg(feature = "acp")]
#[test]
fn a_replica_follows_every_change_of_an_acr_with_its_views_warm() {
    let acr = |rules: &str| {
        format!(
            "@prefix acp: <http://www.w3.org/ns/solid/acp#>. @prefix acl: <http://www.w3.org/ns/auth/acl#>. \
             <> acp:accessControl <#c>; acp:memberAccessControl <#c>. \
             <#owner> acp:allow acl:Read, acl:Write, acl:Control; acp:anyOf [ acp:agent <{WEBID}> ]. \
             {rules}"
        )
    };
    let owner = acr("<#c> acp:apply <#owner>.");
    let shared = acr(&format!(
        "<#c> acp:apply <#owner>, <#friend>. \
         <#friend> acp:allow acl:Read; acp:anyOf [ acp:agent <{OTHER}> ]."
    ));
    let barred = acr(&format!(
        "<#c> acp:apply <#owner>, <#friend>. \
         <#friend> acp:deny acl:Read; acp:anyOf [ acp:agent <{OTHER}> ]."
    ));
    run(async {
        let _system = crate::tests::RealEnvVar::set(crate::ENV_ACCESS_CONTROL, Some("acp"));
        let site = Site::new();
        let cfg = site.writer(false);
        let writer = site.boot(&cfg, true).await;
        CompositeStore::new(writer.index.clone(), cfg.native_blobs(None).unwrap())
            .write(
                &format!("{BASE_URL}/.acr"),
                Bytes::from(owner.clone()),
                "text/turtle",
            )
            .await
            .unwrap();
        site.put(&writer, "/item", "visible").await;
        let (_dir, replica) = site
            .follow(&site.image(&writer).await, &writer.listener.url, 2000)
            .await;
        for (document, rules, status) in [
            ("/.acr", &owner, StatusCode::FORBIDDEN),
            ("/.acr", &shared, StatusCode::OK),
            ("/item.acr", &barred, StatusCode::FORBIDDEN),
            ("/item.acr", &owner, StatusCode::OK),
            ("/.acr", &owner, StatusCode::FORBIDDEN),
        ] {
            site.upload(&writer, document, "text/turtle", rules).await;
            for server in [&replica, &replica, &writer] {
                let reply = site.for_agent(server, "/item", OTHER).await;
                assert_eq!(reply.status(), status, "{document} {rules}");
            }
            assert_eq!(body(site.read(&replica, "/item").await).await, "visible");
        }
        replica.stop().await;
        writer.stop().await;
    });
}

#[path = "replica_wire.rs"]
mod wire;
use wire::{Mode, Relay};

async fn refused(reply: Response) -> String {
    let status = reply.status();
    let retry = reply.headers().get("retry-after").cloned();
    let text = reply.text().await.unwrap();
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "unexpected answer {text}"
    );
    assert_eq!(retry.unwrap(), "1");
    text
}

async fn stopped(site: &Site, server: &Server, reason: &str) {
    timeout(Duration::from_secs(5), async {
        loop {
            let result = site.live(server, "/readyz").await;
            if result.status() == StatusCode::SERVICE_UNAVAILABLE
                && refused(result).await.contains(reason)
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("readiness never reported {reason}"));
    assert_eq!(body(site.live(server, "/livez").await).await, "live\n");
    refused(site.read(server, "/item").await).await;
}

#[test]
fn late_reads_need_a_new_head_and_wait_for_every_replica() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "old").await;
        let image = site.image(&writer).await;
        let relay = Relay::start(&site, &writer).await;

        let data = Directory::new();
        let cfg = site.follower(&data, relay.url(), 5000);
        cfg.bootstrap_replica(&image).await.unwrap();
        let queued = Arc::new(tokio::sync::Notify::new());
        let observed = queued.clone();
        let first = site
            .boot_with(&cfg, false, |app| {
                use axum::{
                    extract::Request,
                    middleware::{from_fn, Next},
                };
                app.layer(from_fn(move |req: Request, next: Next| {
                    let observed = observed.clone();
                    async move {
                        let late = req.headers().contains_key("x-test-late");
                        let call = next.run(req);
                        tokio::pin!(call);
                        if late {
                            // The production gate has sent its request and is
                            // pending on the reply before we release the old one.
                            assert!(futures_util::poll!(call.as_mut()).is_pending());
                            observed.notify_one();
                        }
                        call.await
                    }
                }))
            })
            .await;
        relay.polling().await;
        relay.feed(Mode::Pause);
        let held = relay.hold_next_answer();
        let early = tokio::spawn(site.signed(&first, Method::GET, "/item").send());
        held.sampled.await.unwrap();
        site.put(&writer, "/item", "new").await;
        let count = relay.head_count();
        let mut late = tokio::spawn(
            site.signed(&first, Method::GET, "/item")
                .header("x-test-late", "1")
                .send(),
        );
        queued.notified().await;
        let also_late = tokio::spawn(
            site.signed(&first, Method::GET, "/item")
                .header("x-test-late", "2")
                .send(),
        );
        queued.notified().await;
        held.release.send(()).unwrap();
        assert_eq!(body(early.await.unwrap().unwrap()).await, "old");
        tokio::select! {
            () = relay.after(count) => {}
            done = &mut late => panic!("a post-write read reused an earlier head: {:?}", done.unwrap().unwrap().status()),
        }
        relay.feed(Mode::Pass);
        assert_eq!(body(late.await.unwrap().unwrap()).await, "new");
        assert_eq!(body(also_late.await.unwrap().unwrap()).await, "new");
        assert_eq!(
            relay.head_count(),
            count + 1,
            "late reads share the next call"
        );

        let (_dir, second) = site.follow(&image, relay.url(), 5000).await;
        for text in ["next", "later", "last"] {
            relay.feed(Mode::Pause);
            site.put(&writer, "/item", text).await;
            let reads = [&first, &second, &second, &first]
                .map(|replica| tokio::spawn(site.signed(replica, Method::GET, "/item").send()));
            sleep(Duration::from_millis(75)).await;
            assert!(
                reads.iter().all(|read| !read.is_finished()),
                "served before apply"
            );
            relay.feed(Mode::Pass);
            for read in reads {
                assert_eq!(body(read.await.unwrap().unwrap()).await, text);
            }
            for replica in [&second, &first] {
                assert_eq!(body(site.read(replica, "/item").await).await, text);
                at(replica, site.position(&writer).await).await;
            }
        }
        first.stop().await;
        second.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn a_head_from_the_replaced_ancestor_is_asked_again() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "ancestor").await;
        let relay = Relay::start(&site, &writer).await;
        let (_dir, replica) = site
            .follow(&site.image(&writer).await, relay.url(), 6500)
            .await;
        relay.polling().await;
        let held = relay.hold_next_answer();
        let mut read = tokio::spawn(site.signed(&replica, Method::GET, "/item").send());
        held.sampled.await.unwrap();
        let count = relay.head_count();
        let original = site.position(&writer).await;
        writer.stop().await;
        let writer = site.boot(&site.writer(false), false).await;
        relay.target(&writer);
        let restart = site.position(&writer).await;
        assert_ne!(restart.timeline, original.timeline);
        at(&replica, restart).await;
        relay.feed(Mode::Pause);
        site.put(&writer, "/item", "descendant").await;
        held.release.send(()).unwrap();
        tokio::select! {
            () = relay.after(count) => {}
            done = &mut read => panic!("ancestor admitted a read: {:?}", done.unwrap().unwrap().status()),
        }
        relay.feed(Mode::Pass);
        assert_eq!(body(read.await.unwrap().unwrap()).await, "descendant");
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn a_restored_lower_sequence_never_admits_the_abandoned_history() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "original").await;
        let id = site.snapshot(&writer).await;
        site.put(&writer, "/item", "abandoned").await;
        let relay = Relay::start(&site, &writer).await;
        let (dir, replica) = site
            .follow(&site.image(&writer).await, relay.url(), 600)
            .await;
        let original = site.position(&writer).await;
        relay.polling().await;
        relay.feed(Mode::Pause);
        writer.stop().await;
        site.writer(false).restore_snapshot(&id).await.unwrap();
        let writer = site.boot(&site.writer(false), false).await;
        relay.target(&writer);
        let restored = site.position(&writer).await;
        assert_ne!(restored.timeline, original.timeline);
        assert!(restored.seq < original.seq);
        assert_eq!(body(site.read(&writer, "/item").await).await, "original");
        refused(site.read(&replica, "/item").await).await;
        relay.feed(Mode::Pass);
        stopped(&site, &replica, "409").await;
        replica.stop().await;
        assert_eq!(role(&dir.0.join("index")), "root-replica");
        let index = Graph::open_replica(&dir.0.join("index")).unwrap();
        assert_eq!(index.shipping_history().unwrap().position(), original);
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn stalls_refuse_before_auth_and_the_writer_and_replica_share_proof_marks() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "v1").await;
        let relay = Relay::start(&site, &writer).await;
        let (_dir, replica) = site
            .follow(&site.image(&writer).await, relay.url(), 600)
            .await;
        relay.polling().await;
        let proof = site.proof(&Method::GET, "/item", WEBID);
        let (a, b) = tokio::join!(
            site.request(&writer, Method::GET, "/item", &proof).send(),
            site.request(&replica, Method::GET, "/item", &proof).send(),
        );
        let mut statuses = [a.unwrap().status(), b.unwrap().status()];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::UNAUTHORIZED]);

        relay.feed(Mode::Pause);
        site.put(&writer, "/item", "v2").await;
        let proof = site.proof(&Method::GET, "/item", WEBID);
        refused(
            site.request(&replica, Method::GET, "/item", &proof)
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(
            body(
                site.request(&writer, Method::GET, "/item", &proof)
                    .send()
                    .await
                    .unwrap()
            )
            .await,
            "v2"
        );
        refused(site.live(&replica, "/readyz").await).await;
        relay.feed(Mode::Pass);
        assert_eq!(body(site.read(&replica, "/item").await).await, "v2");

        relay.head(Mode::Pause);
        site.put(&writer, "/item", "v3").await;
        at(&replica, site.position(&writer).await).await;
        let proof = site.proof(&Method::GET, "/item", WEBID);
        refused(
            site.request(&replica, Method::GET, "/item", &proof)
                .send()
                .await
                .unwrap(),
        )
        .await;
        relay.head(Mode::Pass);
        assert_eq!(
            body(
                site.request(&replica, Method::GET, "/item", &proof)
                    .send()
                    .await
                    .unwrap()
            )
            .await,
            "v3"
        );

        relay.head(Mode::Error(StatusCode::SERVICE_UNAVAILABLE));
        refused(site.read(&replica, "/item").await).await;
        relay.head(Mode::Pass);
        site.replay.offline(true);
        assert!(!site.read(&replica, "/item").await.status().is_success());
        site.replay.offline(false);
        assert_eq!(body(site.read(&replica, "/item").await).await, "v3");
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn lost_retention_and_invalid_batches_stop_without_discarding_the_directory() {
    run(async {
        let site = Site::new();
        let cfg = site.config(
            &site.data,
            &[
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_SHIP_MAX_BYTES, "1"),
                (ENV_SNAPSHOT_TOKEN, SNAP),
            ],
        );
        let writer = site.boot(&cfg, true).await;
        site.put(&writer, "/item", "first").await;
        let image = site.image(&writer).await;
        let original = site.position(&writer).await;
        site.put(&writer, "/item", "second").await;
        site.put(&writer, "/item", "third").await;
        assert_eq!(
            site.feed(&writer.listener, original).await.status(),
            StatusCode::GONE
        );
        let (dir, replica) = site.follow(&image, &writer.listener.url, 800).await;
        stopped(&site, &replica, "410").await;
        replica.stop().await;
        assert_eq!(role(&dir.0.join("index")), "root-replica");
        let graph = Graph::open_replica(&dir.0.join("index")).unwrap();
        assert_eq!(graph.shipping_history().unwrap().position(), original);

        writer.stop().await;
        let writer = site.boot(&site.writer(false), false).await;
        let image = site.image(&writer).await;
        let original = site.position(&writer).await;
        let relay = Relay::start(&site, &writer).await;
        relay.feed(Mode::Corrupt);
        let (dir, replica) = site.follow(&image, relay.url(), 800).await;
        site.put(&writer, "/item", "fourth").await;
        stopped(&site, &replica, "invalid feed").await;
        relay.feed(Mode::Pass);
        stopped(&site, &replica, "invalid feed").await;
        replica.stop().await;
        let graph = Graph::open_replica(&dir.0.join("index")).unwrap();
        assert_eq!(graph.shipping_history().unwrap().position(), original);
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn session_keys_are_writer_only() {
    use sparq_lws_core::pop::sk::ENV_DPOP_SK;
    for flag in ["1", " true ", "0", "false"] {
        let mut vars = vec![
            (ENV_DATA_DIR, "data"),
            (ENV_SHIP_TOKEN, SECRET),
            (ENV_BLOB_URL, "file:///objects/"),
            (ENV_DPOP_SK, flag),
        ];
        config(&vars).unwrap();
        vars.push((ENV_REPLICA_OF, "https://writer.example"));
        if matches!(flag, "1" | " true ") {
            let error = config(&vars).unwrap_err().to_string();
            assert!(
                error.contains(ENV_DPOP_SK) && error.contains("ordinary DPoP"),
                "{error}"
            );
        } else {
            config(&vars).unwrap();
        }
    }
}

#[test]
fn replica_settings_refuse_insecure_origins_local_blobs_and_local_replay() {
    use solid_oidc_verifier::replay::InMemoryReplayStore;
    use sparq_lws_core::redis_replay::BackendReplay;
    let base = [
        (ENV_DATA_DIR, "data"),
        (ENV_SHIP_TOKEN, SECRET),
        (ENV_BLOB_URL, "file:///objects/"),
    ];
    for origin in [
        "",
        "unparsed",
        "http://localhost",
        "http://writer.example",
        "https://a@writer.example",
        "https://writer.example:77/other",
        "https://writer.example?token",
        "https://writer.example#host",
    ] {
        let mut vars = base.to_vec();
        vars.push((ENV_REPLICA_OF, origin));
        assert!(config(&vars).is_err(), "{origin}");
    }
    for origin in [
        "https://writer.example",
        "http://127.0.0.1:5000",
        "http://[::1]:5000",
    ] {
        let mut vars = base.to_vec();
        vars.push((ENV_REPLICA_OF, origin));
        let cfg = config(&vars).unwrap();
        let local =
            BackendReplay::InMemory(InMemoryReplayStore::with_window(Duration::from_secs(120)));
        assert!(cfg.bind_replay(&local).is_err());
        for setting in [
            (crate::ENV_PROTOCOL, "lws"),
            (ENV_SNAPSHOT_TOKEN, SNAP),
            (crate::ENV_DRAIN_TOKEN, "other"),
            (ENV_RECLAIM_DELAY, "99"),
            (ENV_SHIP_MAX_BYTES, "99"),
            (ENV_REPLICA_WAIT, "0"),
        ] {
            vars.push(setting);
            assert!(config(&vars).is_err(), "{setting:?}");
            vars.pop();
        }
        let mut short = vars.clone();
        short.insert(0, (ENV_SHIP_TOKEN, "abc"));
        assert!(config(&short)
            .unwrap_err()
            .to_string()
            .contains("at least 32"));
        for missing in [ENV_SHIP_TOKEN, ENV_BLOB_URL, ENV_DATA_DIR] {
            let subset = vars
                .iter()
                .copied()
                .filter(|(k, _)| *k != missing)
                .collect::<Vec<_>>();
            assert!(config(&subset).is_err(), "{missing}");
        }
    }
    let mut vars = base.to_vec();
    vars.push((ENV_REPLICA_WAIT, "42"));
    assert!(config(&vars).is_err());
}

#[test]
fn configuration_mismatch_and_a_delay_equal_to_the_budget_are_terminal() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "protected").await;
        let image = site.image(&writer).await;
        assert!(site.writer(false).bootstrap_replica(&image).await.is_err());
        // The exact sum must still fail. With the endpoint off only the
        // strict wait contributes to the replica's byte retention budget.
        let wait = if cfg!(feature = "sparql-endpoint") {
            30_000
        } else {
            60_000
        };
        let (_dir, replica) = site.follow(&image, &writer.listener.url, wait).await;
        stopped(&site, &replica, "reclaim delay").await;
        replica.stop().await;

        let other = Site::new();
        let data = Directory::new();
        let cfg = site.follower(&data, &writer.listener.url, 1000);
        cfg.bootstrap_replica(&image).await.unwrap();
        // A different replay database with identical storage settings.
        let replica = other.boot(&cfg, false).await;
        stopped(&site, &replica, "replay store").await;
        replica.stop().await;

        let relay = Relay::start(&site, &writer).await;
        for (mode, expected) in [
            (Mode::Corrupt, "invalid writer head"),
            (Mode::Error(StatusCode::UNAUTHORIZED), "shipping token"),
            (Mode::Error(StatusCode::FOUND), "unexpected response"),
        ] {
            relay.head(mode);
            let (_dir, replica) = site.follow(&image, relay.url(), 1000).await;
            stopped(&site, &replica, expected).await;
            replica.stop().await;
        }

        // A peer change between the head check and the feed response is
        // detected before applying the first entry, even with no reads.
        relay.head(Mode::Error(StatusCode::SERVICE_UNAVAILABLE));
        let count = relay.head_count();
        let (_dir, replica) = site.follow(&image, relay.url(), 1000).await;
        relay.after(count).await;
        let before = replica.index.replica_history().await.unwrap().position();
        site.put(&writer, "/item", "new").await;
        relay.feed(Mode::NoFingerprint);
        relay.head(Mode::Pass);
        stopped(&site, &replica, "feed store fingerprint").await;
        assert_eq!(
            replica.index.replica_history().await.unwrap().position(),
            before
        );
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

impl Site {
    async fn patch(&self, server: &Server, path: &str, word: &str, agent: &str) {
        let proof = self.proof(&Method::PATCH, path, agent);
        let r = self.request(server, Method::PATCH, path, &proof)
            .header("content-type", "text/n3")
            .body(format!("@prefix solid: <http://www.w3.org/ns/solid/terms#>.\n_:p a solid:InsertDeletePatch; solid:inserts {{ <urn:s> <urn:p> \"{word}\" . }}."))
            .send().await.unwrap();
        let status = r.status();
        assert!(
            status.is_success(),
            "PATCH {path} {status} {}",
            r.text().await.unwrap()
        );
    }
}

#[cfg(feature = "sparql-endpoint")]
#[path = "replica_reads.rs"]
mod reads;

#[path = "replica_history.rs"]
mod history;

#[path = "replica_read_only.rs"]
mod read_only;

#[path = "replica_encryption.rs"]
mod encryption;

#[path = "replica_operations.rs"]
mod operations;
