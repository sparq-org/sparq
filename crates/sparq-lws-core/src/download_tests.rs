//! Snapshots that a replica loads by itself: at its first start, and when the writer's log no
//! longer reaches back to it.
use super::*;

impl Site {
    /// A writer that keeps little log. Enough for a replica that follows it.
    fn forgetful(&self, encrypted: bool) -> StorageConfig {
        self.config(
            &self.data,
            &[
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_SHIP_MAX_BYTES, "16384"),
                (ENV_SNAPSHOT_TOKEN, SNAP),
                (ENV_CRYPT_PROVIDER, if encrypted { "local" } else { "none" }),
            ],
        )
    }

    fn joining(&self, data: &Directory, origin: &str, encrypted: bool) -> StorageConfig {
        self.config(
            data,
            &[
                (ENV_REPLICA_OF, origin),
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_REPLICA_WAIT, "2000"),
                (ENV_CRYPT_PROVIDER, if encrypted { "local" } else { "none" }),
            ],
        )
    }

    fn ask_image(&self, url: &str, timestamp: &str, offset: u64) -> RequestBuilder {
        self.http
            .post(format!("{url}{IMAGE}"))
            .bearer_auth(SECRET)
            .json(&serde_json::json!({"timestamp": timestamp, "offset": offset}))
    }

    /// Write until the log no longer has the entry after `position`.
    async fn forget(&self, writer: &Server, position: Position) {
        for i in 0..400 {
            if self.feed(&writer.listener, position).await.status() == StatusCode::GONE {
                return;
            }
            self.put(writer, "/item", &format!("filler {i}")).await;
        }
        panic!("the writer keeps every entry");
    }
}

fn names(dir: &Directory) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.ends_with(".lock"))
        .collect();
    names.sort();
    names
}

fn start_and_fall_behind(encrypted: bool) {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.forgetful(encrypted), true).await;
        site.put(&writer, "/item", "one").await;
        site.put(&writer, "/gone", "soon").await;
        let relay = Relay::start(&site, &writer).await;

        // The first start waits for a snapshot.
        let data = Directory::new();
        fs::remove_dir(&data.0).unwrap();
        let cfg = site.joining(&data, relay.url(), encrypted);
        cfg.bind_replay(&site.replay.connect()).unwrap();
        {
            let seeding = cfg.seed_replica(BASE_URL);
            tokio::pin!(seeding);
            assert!(timeout(Duration::from_millis(300), seeding.as_mut())
                .await
                .is_err());
            assert!(!data.0.join("index").exists());
            site.snapshot(&writer).await;
            seeding.await.unwrap();
        }
        assert_eq!(names(&data), ["format.json", "index"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [&data.0, &data.0.join("index")] {
                let mode = fs::metadata(dir).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o700);
            }
        }
        assert_eq!(role(&data.0.join("index")), "root-replica");
        let count = relay.downloads().len();
        let cfg = site.joining(&data, relay.url(), encrypted);
        let replica = site.boot(&cfg, false).await;
        assert_eq!(relay.downloads().len(), count, "an existing index is kept");
        assert_eq!(body(site.read(&replica, "/item").await).await, "one");
        // A read of the private routes' paths means an ordinary resource, here too.
        for path in [HEAD, FEED, IMAGE] {
            let status = site.read(&replica, path).await.status();
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        site.put(&writer, "/item", "two").await;
        assert_eq!(body(site.read(&replica, "/item").await).await, "two");

        // It falls behind while it runs, and there is no snapshot that would help.
        let behind = replica.index.replica_history().await.unwrap().position();
        relay.feed(Mode::Pause);
        site.forget(&writer, behind).await;
        let gone = site.signed(&writer, Method::DELETE, "/gone");
        assert!(gone.send().await.unwrap().status().is_success());
        site.put(&writer, "/later", "new").await;
        relay.feed(Mode::Pass);
        stopped(&site, &replica, "waiting for a snapshot").await;
        assert_eq!(
            replica.index.replica_history().await.unwrap().position(),
            behind
        );
        site.snapshot(&writer).await;
        ready(&site, &replica).await;
        // The same process serves the new state, and follows the log again.
        assert_eq!(body(site.read(&replica, "/later").await).await, "new");
        assert_eq!(
            site.read(&replica, "/gone").await.status(),
            StatusCode::NOT_FOUND
        );
        for text in ["three", "four"] {
            site.put(&writer, "/item", text).await;
            assert_eq!(body(site.read(&replica, "/item").await).await, text);
        }
        let end = replica.index.replica_history().await.unwrap();
        assert_eq!(
            end.classify(behind),
            sparq_core::shipping::Inclusion::Included
        );
        replica.stop().await;
        assert_eq!(names(&data), ["format.json", "index"]);
        let replica = site
            .boot(&site.joining(&data, relay.url(), encrypted), false)
            .await;
        assert_eq!(body(site.read(&replica, "/item").await).await, "four");
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn a_replica_starts_from_its_writer_and_goes_on_after_falling_behind() {
    start_and_fall_behind(false);
}

#[test]
fn a_replica_starts_and_goes_on_with_encryption() {
    start_and_fall_behind(true);
}

#[test]
fn a_revoked_reader_stays_out_after_a_newer_snapshot() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.forgetful(false), true).await;
        site.put(&writer, "/item", "visible").await;
        let grant = root_acl(&format!(
            "<#friend> a acl:Authorization; acl:agent <{OTHER}>; acl:default <{BASE_URL}/>; acl:mode acl:Read."
        ));
        site.upload(&writer, "/.acl", "text/turtle", &grant).await;
        site.snapshot(&writer).await;
        let relay = Relay::start(&site, &writer).await;
        let data = Directory::new();
        let cfg = site.joining(&data, relay.url(), false);
        let replica = site.boot(&cfg, false).await;
        // Fill what the replica remembers about access.
        assert_eq!(
            body(site.for_agent(&replica, "/item", OTHER).await).await,
            "visible"
        );
        let behind = replica.index.replica_history().await.unwrap().position();
        relay.feed(Mode::Pause);
        site.upload(&writer, "/.acl", "text/turtle", &root_acl(""))
            .await;
        site.forget(&writer, behind).await;
        site.snapshot(&writer).await;
        relay.feed(Mode::Pass);
        at(&replica, site.position(&writer).await).await;
        ready(&site, &replica).await;
        assert_eq!(
            site.for_agent(&replica, "/item", OTHER).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(site.read(&replica, "/item").await.status(), StatusCode::OK);
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn an_interrupted_download_goes_on_where_it_stopped() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        for i in 0..20 {
            site.put(&writer, &format!("/item-{i}"), &format!("text {i}"))
                .await;
        }
        let first = site.snapshot(&writer).await;
        let relay = Relay::start(&site, &writer).await;
        relay.cut_downloads(&[0, 5000, 1, 10_000]);
        let data = Directory::new();
        // Left by a process that was stopped in a download, and in putting a format in place.
        fs::create_dir_all(data.0.join("incoming/image/index/named")).unwrap();
        fs::write(data.0.join("incoming/image/position"), "old").unwrap();
        fs::write(data.0.join("format.json"), "{}").unwrap();
        let cfg = site.joining(&data, relay.url(), false);
        let replica = site.boot(&cfg, false).await;
        for i in [0, 7, 19] {
            let read = site.read(&replica, &format!("/item-{i}")).await;
            assert_eq!(body(read).await, format!("text {i}"));
        }
        let asked: Vec<_> = relay
            .downloads()
            .iter()
            .map(|ask| {
                assert_eq!(ask["timestamp"], first);
                ask["offset"].as_u64().unwrap()
            })
            .collect();
        assert_eq!(asked, [0, 0, 5000, 5001, 15_001]);
        assert_eq!(names(&data), ["format.json", "index"]);
        replica.stop().await;

        // The snapshot is removed on the writer in the middle, and a newer one is there.
        relay.cut_downloads(&[5000]);
        let other = Directory::new();
        let cfg = site.joining(&other, relay.url(), false);
        cfg.bind_replay(&site.replay.connect()).unwrap();
        let count = relay.downloads().len();
        let seeding = async {
            cfg.seed_replica(BASE_URL).await.unwrap();
        };
        let replaced = async {
            timeout(Duration::from_secs(5), async {
                while relay.downloads().len() == count {
                    sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .unwrap();
            relay.image(Mode::Pause);
            let second = site.snapshot(&writer).await;
            fs::remove_dir_all(site.data.0.join("snapshots").join(&first)).unwrap();
            relay.image(Mode::Pass);
            second
        };
        let ((), second) = tokio::join!(seeding, replaced);
        let last = relay.downloads().pop().unwrap();
        assert_eq!(last["timestamp"], second);
        assert_eq!(names(&other), ["format.json", "index"]);
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn a_bad_download_stops_the_replica_and_keeps_its_index() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.forgetful(false), true).await;
        site.put(&writer, "/item", "one").await;
        site.snapshot(&writer).await;
        let relay = Relay::start(&site, &writer).await;

        relay.image(Mode::Corrupt);
        let data = Directory::new();
        let cfg = site.joining(&data, relay.url(), false);
        cfg.bind_replay(&site.replay.connect()).unwrap();
        let error = cfg.seed_replica(BASE_URL).await.unwrap_err();
        assert!(error.to_string().contains("snapshot"), "{error}");
        assert_eq!(names(&data), [""; 0]);
        relay.image(Mode::Pass);
        let replica = site
            .boot(&site.joining(&data, relay.url(), false), false)
            .await;
        relay.polling().await;

        // The last two arrive as the writer has them, but the writer's own copy is damaged.
        for (mode, damaged, reason) in [
            (Mode::Corrupt, "", "invalid snapshot"),
            (Mode::NoFingerprint, "", "fingerprint"),
            (Mode::Error(StatusCode::UNAUTHORIZED), "", "shipping token"),
            (Mode::Pass, "format.json", "invalid snapshot"),
            (Mode::Pass, "blob-keys.txt", "invalid snapshot"),
        ] {
            let data = Directory::new();
            fs::remove_dir(&data.0).unwrap();
            relay.image(Mode::Pass);
            let cfg = || site.joining(&data, relay.url(), false);
            let replica = site.boot(&cfg(), false).await;
            let behind = replica.index.replica_history().await.unwrap().position();
            relay.feed(Mode::Pause);
            relay.image(mode);
            site.forget(&writer, behind).await;
            let image = site.data.0.join("snapshots");
            let image = image.join(site.snapshot(&writer).await);
            let original = (!damaged.is_empty()).then(|| {
                let original = fs::read(image.join(damaged)).unwrap();
                fs::write(image.join(damaged), "{}").unwrap();
                original
            });
            relay.feed(Mode::Pass);
            stopped(&site, &replica, reason).await;
            replica.stop().await;
            assert_eq!(names(&data), ["format.json", "index"]);
            let graph = Graph::open_replica(&data.0.join("index")).unwrap();
            assert_eq!(graph.shipping_history().unwrap().position(), behind);
            drop(graph);
            // The next start tries again.
            relay.image(Mode::Pass);
            if let Some(original) = original {
                fs::write(image.join(damaged), original).unwrap();
            }
            let replica = site.boot(&cfg(), false).await;
            at(&replica, site.position(&writer).await).await;
            replica.stop().await;
        }
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn only_a_new_directory_is_filled() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.snapshot(&writer).await;
        for left in ["ship", "snapshots", "blobs", "owner"] {
            let data = Directory::new();
            fs::create_dir(data.0.join(left)).unwrap();
            let cfg = site.joining(&data, &writer.listener.url, false);
            cfg.bind_replay(&site.replay.connect()).unwrap();
            let error = cfg.seed_replica(BASE_URL).await.unwrap_err();
            assert!(error.to_string().contains(left), "{error}");
            assert_eq!(names(&data), [left]);
        }
        // Another process is filling it.
        let data = Directory::new();
        let lock = sparq_core::dir_lock::LockLocation::sibling_of(&data.0.join("incoming"));
        let held = sparq_core::dir_lock::DirLock::acquire(lock.unwrap()).unwrap();
        let cfg = site.joining(&data, &writer.listener.url, false);
        cfg.bind_replay(&site.replay.connect()).unwrap();
        assert!(cfg.seed_replica(BASE_URL).await.is_err());
        assert_eq!(names(&data), [""; 0]);
        drop(held);
        cfg.seed_replica(BASE_URL).await.unwrap();
        // An ordinary server, and a writer, are never filled.
        let other = Directory::new();
        for options in [&[][..], &[(ENV_SHIP_TOKEN, SECRET)]] {
            let cfg = site.config(&other, options);
            cfg.seed_replica(BASE_URL).await.unwrap();
            assert_eq!(names(&other), [""; 0]);
        }
        writer.stop().await;
    });
}

#[test]
fn the_route_sends_only_snapshots_that_the_log_continues() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.forgetful(false), true).await;
        let url = writer.listener.url.clone();
        let old = site.snapshot(&writer).await;
        let behind = site.position(&writer).await;
        site.forget(&writer, behind).await;
        let id = site.snapshot(&writer).await;
        let snapshots = site.data.0.join("snapshots");
        fs::create_dir(snapshots.join("7")).unwrap();
        for (timestamp, what) in [
            (&*old, "too old"),
            ("7", "without a position"),
            ("8", "unknown"),
            ("", "empty"),
            (&*format!("../snapshots/{id}"), "a path"),
            (&*format!("{id}/index"), "a part"),
        ] {
            let reply = site.ask_image(&url, timestamp, 0).send().await.unwrap();
            assert_eq!(reply.status(), StatusCode::GONE, "{what}");
            assert_eq!(reply.headers()["cache-control"], "no-store");
        }
        let reply = site.ask_image(&url, &id, 0).send().await.unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let length = reply.content_length().unwrap();
        let fingerprint = site.head(&writer.listener).await.fingerprint;
        assert_eq!(reply.headers()["x-sparq-store"], fingerprint);
        assert_eq!(reply.headers()["cache-control"], "no-store");
        let all = reply.bytes().await.unwrap();
        assert_eq!(all.len() as u64, length);
        let rest = site.ask_image(&url, &id, 1000).send().await.unwrap();
        assert_eq!(rest.bytes().await.unwrap(), all[1000..]);
        let nothing = site.ask_image(&url, &id, length).send().await.unwrap();
        assert_eq!(nothing.status(), StatusCode::OK);
        assert!(nothing.bytes().await.unwrap().is_empty());
        let beyond = site.ask_image(&url, &id, length + 1).send().await.unwrap();
        assert_eq!(beyond.status(), StatusCode::BAD_REQUEST);
        for body in [
            "",
            "{}",
            r#"{"timestamp":"1"}"#,
            r#"{"timestamp":"1","offset":0,"x":1}"#,
        ] {
            let request = site.http.post(format!("{url}{IMAGE}")).bearer_auth(SECRET);
            let reply = request.body(body).send().await.unwrap();
            assert_eq!(reply.status(), StatusCode::BAD_REQUEST, "{body}");
        }
        // Sending changes nothing on the writer.
        assert_eq!(
            site.head(&writer.listener)
                .await
                .latest_image
                .unwrap()
                .timestamp,
            id
        );
        writer.stop().await;
    });
}

#[test]
fn downloads_are_few_and_a_shutdown_ends_them() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let url = writer.listener.url.clone();
        let id = site.snapshot(&writer).await;
        // Large enough that a client which does not read keeps the download open.
        let index = site.data.0.join("snapshots").join(&id).join("index");
        fs::write(index.join("filler"), vec![0; 64 << 20]).unwrap();
        let first = site.ask_image(&url, &id, 0).send().await.unwrap();
        let second = site.ask_image(&url, &id, 5).send().await.unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        let third = site.ask_image(&url, &id, 0).send().await.unwrap();
        assert_eq!(third.status(), StatusCode::TOO_MANY_REQUESTS);
        // A client that goes away frees its place.
        drop(second);
        let mut again = None;
        for _ in 0..200 {
            let reply = site.ask_image(&url, &id, 0).send().await.unwrap();
            if reply.status() == StatusCode::OK {
                again = Some(reply);
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        assert!(again.is_some(), "the place was never given back");
        // The writer goes on meanwhile.
        site.put(&writer, "/item", "text").await;
        writer.listener.drain.begin(false);
        for reply in [first, again.unwrap()] {
            assert!(reply.bytes().await.is_err(), "the download went on");
        }
        writer.stop().await;
    });
}
