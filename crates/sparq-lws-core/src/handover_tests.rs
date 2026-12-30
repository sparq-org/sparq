//! A planned handover between real servers: the operator's request, the two commands and the
//! next start of each directory.
use super::*;
use sparq_lws_core::store::{embedded::HandoverToken, reconcile_orphans, ReconcileOptions};

const ROUTE: &str = "/admin/handover";

impl Site {
    fn named(&self, data: &Directory, origin: &str, name: &str, encrypted: bool) -> StorageConfig {
        self.config(
            data,
            &[
                (ENV_REPLICA_OF, origin),
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_REPLICA_WAIT, "2000"),
                (ENV_REPLICA_NAME, name),
                (ENV_CRYPT_PROVIDER, if encrypted { "local" } else { "none" }),
            ],
        )
    }

    fn writing(&self, data: &Directory, encrypted: bool) -> StorageConfig {
        self.config(
            data,
            &[
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_SNAPSHOT_TOKEN, SNAP),
                (ENV_CRYPT_PROVIDER, if encrypted { "local" } else { "none" }),
            ],
        )
    }

    async fn join(
        &self,
        image: &Path,
        origin: &str,
        name: &str,
        encrypted: bool,
    ) -> (Directory, Server) {
        let data = Directory::new();
        let cfg = self.named(&data, origin, name, encrypted);
        cfg.bootstrap_replica(image).await.unwrap();
        let replica = self.boot(&cfg, false).await;
        (data, replica)
    }

    fn ask(&self, url: &str, body: serde_json::Value) -> RequestBuilder {
        self.http
            .post(format!("{url}{ROUTE}"))
            .bearer_auth(DRAINER)
            .json(&body)
    }

    async fn hand_over(&self, writer: &Server, names: &[&str]) -> HandoverToken {
        let ask = serde_json::json!({"wait_for": names, "time_limit_secs": 5});
        let reply = answer(self.ask(&writer.listener.url, ask), StatusCode::OK).await;
        assert_eq!(reply["missing"], serde_json::json!([]));
        reply["token"].as_str().unwrap().parse().unwrap()
    }

    /// The files of the stored key lists.
    fn lists(&self) -> PathBuf {
        self.objects.0.join("pins")
    }
}

async fn answer(request: RequestBuilder, status: StatusCode) -> serde_json::Value {
    let reply = request.send().await.unwrap();
    let got = reply.status();
    assert_eq!(reply.headers()["cache-control"], "no-store");
    let text = reply.text().await.unwrap();
    assert_eq!(got, status, "{text}");
    serde_json::from_str(&text).unwrap()
}

/// Wait until a server that was handed over has ended by itself.
async fn ended(server: Server) {
    timeout(Duration::from_secs(5), server.listener.task)
        .await
        .expect("the server goes on after its handover")
        .unwrap()
        .unwrap();
    assert!(server.index.handed_over());
    Server::wait_for_index(server.index).await;
}

async fn token(cfg: &StorageConfig) -> HandoverToken {
    let (token, changed) = cfg.handover_token().await.unwrap();
    assert!(!changed);
    token
}

/// How many bodies neither the index nor a stored list names.
async fn unused(cfg: &StorageConfig, server: &Server) -> usize {
    let options = ReconcileOptions {
        grace: Duration::ZERO,
        ..Default::default()
    };
    let NativeBlobs::Object(blobs) = cfg.native_blobs(None).unwrap() else {
        panic!("expected the object backend")
    };
    let report = reconcile_orphans(&server.index, &blobs, &options)
        .await
        .unwrap();
    assert_eq!(report.delete_errors, 0);
    report.orphaned
}

#[test]
fn the_writer_moves_to_a_replica_and_back_and_snapshots_keep_their_bytes() {
    move_and_return(false);
}

/// The new writer goes on with the data keys and the seal counts of the old one.
#[test]
fn the_writer_moves_with_encryption() {
    move_and_return(true);
}

fn move_and_return(encrypted: bool) {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(encrypted), true).await;
        site.put(&writer, "/kept", "in the snapshot").await;
        let image = site.image(&writer).await;
        let snapshot = image.file_name().unwrap().to_str().unwrap().to_owned();
        let origin = writer.listener.url.clone();
        let (b, on_b) = site.join(&image, &origin, "b", encrypted).await;
        let (c, on_c) = site.join(&image, &origin, "c", encrypted).await;
        site.put(&writer, "/moved", "before").await;

        let first = site.hand_over(&writer, &["b", "c"]).await;
        ended(writer).await;
        assert_eq!(role(&site.data.0.join("index")), "root-replica");
        assert_eq!(token(&site.writer(encrypted)).await, first);
        for replica in [&on_b, &on_c] {
            assert_eq!(
                replica.index.replica_history().await.unwrap().position(),
                first.position
            );
        }
        // The old directory is no writer any more, and `b` is none yet.
        assert!(site.writer(encrypted).open_embedded().await.is_err());
        on_b.stop().await;
        on_c.stop().await;
        assert!(site.writing(&b, encrypted).open_embedded().await.is_err());

        site.named(&b, &origin, "b", encrypted)
            .promote(&first)
            .await
            .unwrap();
        assert_eq!(role(&b.0.join("index")), "root-writer");
        assert!(
            site.writing(&b, encrypted).promote(&first).await.is_err(),
            "only once"
        );
        let writer = site.boot(&site.writing(&b, encrypted), false).await;
        let origin = writer.listener.url.clone();
        let on_c = site
            .boot(&site.named(&c, &origin, "c", encrypted), false)
            .await;
        let on_a = site
            .boot(&site.named(&site.data, &origin, "a", encrypted), false)
            .await;
        site.put(&writer, "/moved", "after").await;
        site.put(&writer, "/kept", "overwritten").await;
        for server in [&writer, &on_a, &on_c] {
            assert_eq!(body(site.read(server, "/moved").await).await, "after");
        }
        // The new writer has never held the snapshot, and still keeps its bytes. Only the first
        // body of the other resource is left over.
        assert_eq!(unused(&site.writing(&b, encrypted), &writer).await, 1);

        let second = site.hand_over(&writer, &["a"]).await;
        assert_ne!(second.position.timeline, first.position.timeline);
        assert_eq!(second.lists, first.lists);
        ended(writer).await;
        on_a.stop().await;
        on_c.stop().await;
        // A token of an earlier handover names a position that is past.
        assert!(site.writer(encrypted).promote(&first).await.is_err());
        site.writer(encrypted).promote(&second).await.unwrap();
        let writer = site.boot(&site.writer(encrypted), false).await;
        assert_eq!(body(site.read(&writer, "/kept").await).await, "overwritten");
        let history = writer.index.ship_reader().unwrap().head().unwrap().history;
        for past in [first.position, second.position] {
            assert_eq!(
                history.classify(past),
                sparq_core::shipping::Inclusion::Included
            );
        }
        assert_eq!(unused(&site.writer(encrypted), &writer).await, 1);
        writer.stop().await;
        site.writer(encrypted)
            .restore_snapshot(&snapshot)
            .await
            .unwrap();
        let writer = site.boot(&site.writer(encrypted), false).await;
        assert_eq!(
            body(site.read(&writer, "/kept").await).await,
            "in the snapshot"
        );
        writer.stop().await;
    });
}

#[test]
fn a_missing_replica_keeps_the_writer_unless_the_operator_goes_on_without_it() {
    run(async {
        let site = Site::new();
        let sweeping = Some(Duration::from_millis(100));
        let writer = site
            .try_boot(&site.writer(false), true, |app| app, sweeping)
            .await
            .unwrap();
        let image = site.image(&writer).await;
        let (b, on_b) = site.join(&image, &writer.listener.url, "b", false).await;
        let relay = Relay::start(&site, &writer).await;
        let (c, on_c) = site.join(&image, relay.url(), "c", false).await;
        relay.polling().await;
        relay.feed(Mode::Pause);
        site.put(&writer, "/item", "one").await;

        let ask = |names: &[&str], go_on: bool| {
            let ask = serde_json::json!({
                "wait_for": names, "time_limit_secs": 1, "without_missing": go_on,
            });
            site.ask(&writer.listener.url, ask)
        };
        for (names, go_on, missing) in [
            (vec!["b", "c", "unknown"], false, vec!["c", "unknown"]),
            // Nobody could go on.
            (vec!["c"], true, vec!["c"]),
        ] {
            let reply = answer(ask(&names, go_on), StatusCode::GATEWAY_TIMEOUT).await;
            assert_eq!(reply["missing"], serde_json::json!(missing));
            assert_eq!(role(&site.data.0.join("index")), "root-writer");
            // The writer goes on as before.
            site.put(&writer, "/item", "two").await;
            site.snapshot(&writer).await;
        }
        assert!(site.writer(false).handover_token().await.is_err());
        // Its background sweep goes on too, and marks a body that is left over for deletion.
        let before = site.position(&writer).await;
        let leftover = "b1-00000000000000000000000000000001";
        let blobs = site.writer(false).native_blobs(None).unwrap();
        blobs.put(leftover, Bytes::from("text")).await.unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
        let file = fs::File::options()
            .write(true)
            .open(site.objects.0.join(leftover))
            .unwrap();
        file.set_modified(old).unwrap();
        timeout(Duration::from_secs(5), async {
            while site.position(&writer).await == before {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the sweep has not started again");

        let reply = answer(ask(&["b", "c"], true), StatusCode::OK).await;
        assert_eq!(reply["missing"], serde_json::json!(["c"]));
        let token: HandoverToken = reply["token"].as_str().unwrap().parse().unwrap();
        ended(writer).await;
        on_b.stop().await;
        site.writing(&b, false).promote(&token).await.unwrap();
        let writer = site.boot(&site.writing(&b, false), false).await;
        assert_eq!(body(site.read(&writer, "/item").await).await, "two");

        // The other one has missed entries that the new writer does not have.
        relay.target(&writer);
        relay.feed(Mode::Pass);
        stopped(&site, &on_c, "waiting for a snapshot").await;
        on_c.stop().await;
        assert!(site.writing(&c, false).promote(&token).await.is_err());
        site.snapshot(&writer).await;
        let cfg = site.named(&c, relay.url(), "c", false);
        let on_c = site.boot(&cfg, false).await;
        ready(&site, &on_c).await;
        assert_eq!(body(site.read(&on_c, "/item").await).await, "two");
        on_c.stop().await;
        writer.stop().await;
        relay.stop().await;
    });
}

#[test]
fn while_it_waits_the_writer_serves_reads_and_refuses_changes() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "old").await;
        let image = site.image(&writer).await;
        let relay = Relay::start(&site, &writer).await;
        let (_b, on_b) = site.join(&image, relay.url(), "b", false).await;
        relay.polling().await;
        relay.feed(Mode::Pause);
        site.put(&writer, "/item", "new").await;

        let url = writer.listener.url.clone();
        let waiting = site.ask(&url, serde_json::json!({"wait_for": ["b"]}));
        let waiting = tokio::spawn(waiting.send());
        timeout(Duration::from_secs(5), async {
            loop {
                let put = site
                    .signed(&writer, Method::PUT, "/item")
                    .header("content-type", "text/plain")
                    .body("refused");
                let reply = put.send().await.unwrap();
                if reply.status() == StatusCode::SERVICE_UNAVAILABLE {
                    assert_eq!(reply.headers()["retry-after"], "2");
                    break;
                }
            }
        })
        .await
        .unwrap();
        let snapshot = site.http.post(format!("{url}/admin/snapshot"));
        let refused = snapshot.bearer_auth(SNAP).send().await.unwrap();
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(site.live(&writer, "/readyz").await.status(), 200);
        assert_eq!(site.read(&writer, "/item").await.status(), 200);
        let second = site.ask(&url, serde_json::json!({"wait_for": ["b"]}));
        answer(second, StatusCode::CONFLICT).await;

        // A commit that no request gate stops: the replica has to have this one as well.
        let before = site.position(&writer).await;
        let late = CompositeStore::new(
            writer.index.clone(),
            site.writer(false).native_blobs(None).unwrap(),
        );
        late.write(ITEM, Bytes::from("late"), "text/plain")
            .await
            .unwrap();
        drop(late);
        let after = site.position(&writer).await;
        assert!(after.seq > before.seq);
        assert!(!waiting.is_finished());
        relay.feed(Mode::Pass);
        let done = waiting.await.unwrap().unwrap();
        assert_eq!(done.status(), StatusCode::OK);
        let done: serde_json::Value = done.json().await.unwrap();
        let token: HandoverToken = done["token"].as_str().unwrap().parse().unwrap();
        assert_eq!(token.position, after);
        ended(writer).await;
        on_b.stop().await;
        relay.stop().await;
    });
}

#[test]
fn a_shutdown_ends_a_waiting_handover() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let url = writer.listener.url.clone();
        let waiting = site.ask(&url, serde_json::json!({"wait_for": ["nobody"]}));
        let waiting = tokio::spawn(waiting.send());
        sleep(Duration::from_millis(100)).await;
        writer.listener.drain.begin(false);
        let reply = waiting.await.unwrap().unwrap();
        assert_eq!(reply.status(), StatusCode::CONFLICT);
        assert!(!writer.index.handed_over());
        writer.stop().await;
        assert_eq!(role(&site.data.0.join("index")), "root-writer");
    });
}

#[test]
fn promotion_needs_the_position_and_the_key_lists_of_the_old_writer() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let image = site.image(&writer).await;
        let id = image.file_name().unwrap().to_str().unwrap().to_owned();
        let (b, on_b) = site.join(&image, &writer.listener.url, "b", false).await;
        let cfg = site.named(&b, &writer.listener.url, "b", false);
        site.put(&writer, "/item", "text").await;

        // Without the list of a snapshot the writer stays, and says which one it is.
        let (list, aside) = (site.lists().join(&id), site.objects.0.join("aside"));
        fs::rename(&list, &aside).unwrap();
        let ask = serde_json::json!({"wait_for": ["b"], "time_limit_secs": 5});
        let ask = site.ask(&writer.listener.url, ask);
        let reply = answer(ask, StatusCode::INTERNAL_SERVER_ERROR).await;
        assert!(reply["error"].as_str().unwrap().contains(&id), "{reply}");
        site.put(&writer, "/item", "still the writer").await;
        fs::rename(&aside, &list).unwrap();

        let token = site.hand_over(&writer, &["b"]).await;
        ended(writer).await;
        // A running server keeps its directory.
        assert!(cfg.promote(&token).await.is_err());
        on_b.stop().await;
        let mut wrong = Vec::new();
        for (timeline, seq) in [
            (token.position.timeline, token.position.seq - 1),
            (token.position.timeline, token.position.seq + 1),
            (token.position.timeline ^ 1, token.position.seq),
        ] {
            let mut other = token.clone();
            other.position = Position { timeline, seq };
            wrong.push(other);
        }
        for other in wrong {
            let error = cfg.promote(&other).await.unwrap_err().to_string();
            assert!(error.contains("this replica is at"), "{error}");
        }
        let extra = site.lists().join("1");
        for change in ["missing", "another", "damaged"] {
            match change {
                "missing" => fs::rename(&list, &aside).unwrap(),
                "another" => {
                    fs::copy(&list, &extra).unwrap();
                }
                _ => {
                    fs::copy(&list, &aside).unwrap();
                    fs::write(&list, "damaged").unwrap();
                }
            }
            assert!(cfg.promote(&token).await.is_err(), "{change}");
            match change {
                // The old writer notices when it has the snapshot itself, and warns otherwise.
                "another" => {
                    let (now, changed) = site.writer(false).handover_token().await.unwrap();
                    assert!(changed && now.position == token.position && now != token);
                    fs::remove_file(&extra).unwrap();
                }
                _ => {
                    assert!(site.writer(false).handover_token().await.is_err());
                    fs::rename(&aside, &list).unwrap();
                }
            }
            assert_eq!(role(&b.0.join("index")), "root-replica", "{change}");
        }
        // Only a directory that was handed over, and has not moved on, has a token.
        assert!(cfg.handover_token().await.is_err());
        cfg.promote(&token).await.unwrap();
        let writer = site.boot(&site.writing(&b, false), false).await;
        let old = site.named(&site.data, &writer.listener.url, "a", false);
        let on_a = site.boot(&old, false).await;
        at(&on_a, site.position(&writer).await).await;
        on_a.stop().await;
        assert!(old.handover_token().await.is_err());
        assert!(old.promote(&token).await.is_err());
        writer.stop().await;
        assert!(site.writing(&b, false).handover_token().await.is_err());
    });
}

#[test]
fn a_process_loss_around_the_marker_leaves_a_writer_or_a_token() {
    run(async {
        let site = Site::new();
        let cfg = site.writer(false);
        let writer = site.boot(&site.writer(false), true).await;
        site.snapshot(&writer).await;
        let position = site.position(&writer).await;
        let lists = writer.index.snapshot_lists().await.unwrap();
        let handover = HandoverToken {
            position,
            owner: writer.index.store_claim().unwrap(),
            lists,
        };
        writer.stop().await;
        // Before the marker: the record is there, and the directory is still a writer.
        fs::write(site.data.0.join("handover"), format!("{handover}\n")).unwrap();
        assert!(cfg.handover_token().await.is_err());
        let writer = site.boot(&site.writer(false), false).await;
        // This start has moved on from the recorded position.
        assert!(!writer.index.hand_over(handover.clone()).await.unwrap());
        assert!(!writer.index.handed_over());
        site.put(&writer, "/item", "text").await;
        let handover = HandoverToken {
            position: site.position(&writer).await,
            owner: writer.index.store_claim().unwrap(),
            ..handover
        };
        // After the marker: nobody was told the token, and the server may be killed here.
        assert!(writer.index.hand_over(handover.clone()).await.unwrap());
        let put = site
            .signed(&writer, Method::PUT, "/item")
            .header("content-type", "text/plain")
            .body("late");
        assert!(put.send().await.unwrap().status().is_server_error());
        assert_eq!(body(site.read(&writer, "/item").await).await, "text");
        writer.stop().await;
        assert!(cfg.open_embedded().await.is_err());
        assert_eq!(token(&cfg).await, handover);
        cfg.promote(&handover).await.unwrap();
        let writer = site.boot(&site.writer(false), false).await;
        assert_eq!(body(site.read(&writer, "/item").await).await, "text");
        writer.stop().await;
    });
}

#[test]
fn only_the_operator_of_a_shipping_writer_can_hand_it_over() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let url = format!("{}{ROUTE}", writer.listener.url);
        for token in [None, Some(SNAP), Some(SECRET)] {
            let mut ask = site.http.post(&url).body(r#"{"wait_for":["b"]}"#);
            if let Some(token) = token {
                ask = ask.bearer_auth(token);
            }
            assert_eq!(ask.send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
        }
        let long = "n".repeat(65);
        for ask in [
            "",
            "{}",
            r#"{"wait_for":[]}"#,
            r#"{"wait_for":["b"],"time_limit_secs":0}"#,
            r#"{"wait_for":["b"],"time_limit_secs":3601}"#,
            r#"{"wait_for":["b"],"force":true}"#,
            r#"{"wait_for":["b c"]}"#,
            &format!(r#"{{"wait_for":["{long}"]}}"#),
        ] {
            let ask = site
                .http
                .post(&url)
                .bearer_auth(DRAINER)
                .body(ask.to_owned());
            assert_eq!(ask.send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        // The feed records no name that a handover could not ask for.
        for (name, status) in [
            ("b", StatusCode::NO_CONTENT),
            ("b c", StatusCode::BAD_REQUEST),
            (&*long, StatusCode::BAD_REQUEST),
        ] {
            let asked = site
                .http
                .post(format!("{}{FEED}", writer.listener.url))
                .bearer_auth(SECRET)
                .header("x-sparq-replica", name)
                .json(&Cursor::from(site.position(&writer).await));
            assert_eq!(asked.send().await.unwrap().status(), status, "{name}");
        }
        // Any other method belongs to the resource of that name.
        assert_eq!(
            site.read(&writer, ROUTE).await.status(),
            StatusCode::NOT_FOUND
        );
        site.put(&writer, "/item", "never refused").await;
        let image = site.image(&writer).await;
        let (_b, on_b) = site.join(&image, &writer.listener.url, "b", false).await;
        let ask = site.ask(&on_b.listener.url, serde_json::json!({"wait_for": ["b"]}));
        let refused = ask.send().await.unwrap().status();
        assert_eq!(refused, StatusCode::MISDIRECTED_REQUEST);
        on_b.stop().await;
        writer.stop().await;

        // A name that the settings accept is one that the writer accepts.
        for (name, valid) in [
            ("eu-1.b_2", true),
            ("", false),
            ("b c", false),
            (&*long, false),
        ] {
            let vars = [
                (ENV_DATA_DIR, "data"),
                (ENV_BLOB_URL, "s3://bucket"),
                (ENV_SHIP_TOKEN, SECRET),
                (ENV_REPLICA_OF, "https://writer.example"),
                (ENV_REPLICA_NAME, name),
            ];
            assert_eq!(config(&vars).is_ok(), valid, "{name}");
            assert!(config(&vars[..3]).is_ok());
            assert!(config(&[vars[0], vars[1], vars[2], vars[4]]).is_err());
        }
        for token in ["", "a.1", &"0".repeat(64)] {
            assert!(token.parse::<HandoverToken>().is_err());
        }
    });
}

/// Accepted edits are stored only by the final checkpoint of a drain, which a handover skips.
#[cfg(feature = "crdt-sync")]
#[test]
fn a_server_with_collaboration_sessions_is_not_handed_over() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "text").await;
        let ticket = site
            .signed(&writer, Method::POST, "/.crdt/tickets")
            .json(&serde_json::json!({"room": format!("{BASE_URL}/")}))
            .send()
            .await
            .unwrap();
        assert_eq!(ticket.status(), StatusCode::CREATED);
        let ticket: serde_json::Value = ticket.json().await.unwrap();
        let url = url::Url::parse(ticket["url"].as_str().unwrap()).unwrap();
        let origin = writer.listener.url.replacen("http", "ws", 1);
        let url = format!("{origin}{}?{}", url.path(), url.query().unwrap());
        let (socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        // The room can keep edits after its last client has left.
        for socket in [Some(socket), None] {
            let ask = serde_json::json!({"wait_for": ["b"], "time_limit_secs": 1});
            let ask = site.ask(&writer.listener.url, ask);
            let reply = answer(ask, StatusCode::CONFLICT).await;
            let reason = reply["error"].as_str().unwrap();
            assert!(reason.contains("collaboration"), "{reason}");
            site.put(&writer, "/item", "still the writer").await;
            drop(socket);
        }
        // The step that stores the edits keeps the index open, and only `Drain::run` runs it.
        writer.listener.stop().await;
    });
}
