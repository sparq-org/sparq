//! No writes of our own, from requests, startup, maintenance, or reads.
use super::*;
use crate::tests::RealEnvVar;
use sparq_lws_core::store::{reconcile_orphans, ReconcileOptions, SparqError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn inventory(objects: &impl BlobStore) -> std::collections::BTreeMap<String, Bytes> {
    let mut all = std::collections::BTreeMap::new();
    for blob in objects.list().await.unwrap() {
        all.insert(blob.key.clone(), objects.get(&blob.key).await.unwrap());
    }
    all
}

#[test]
fn only_resource_reads_queries_and_probes_enter_the_replica() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "before").await;
        let relay = Relay::start(&site, &writer).await;
        let (_dir, replica) = site
            .follow(&site.image(&writer).await, relay.url(), 1500)
            .await;
        relay.polling().await;
        let heads = relay.head_count();
        for (method, path) in [
            (Method::PUT, "/item"),
            (Method::PATCH, "/item"),
            (Method::DELETE, "/item"),
            (Method::POST, "/"),
            (Method::POST, "/admin/snapshot"),
            (Method::POST, HEAD),
            (Method::POST, FEED),
            (Method::POST, "/admin/drain"),
            (Method::POST, "/admin/crypt/rotate-dek"),
            (Method::POST, "/admin/crypt/rewrap"),
            (Method::POST, "/admin/crypt/reencrypt"),
            (Method::GET, "/admin/crypt/rewrap"),
            (Method::GET, "/admin/other"),
            (Method::OPTIONS, "/admin/other"),
            (Method::POST, "/.notifications/WebSocketChannel2023/"),
            (Method::GET, "/.notifications/WebSocketChannel2023/receive"),
            (Method::POST, "/.crdt/tickets"),
            (Method::POST, "/sparql"),
            (Method::DELETE, "/.trash/x"),
            (Method::POST, "/.versions/"),
            (Method::TRACE, "/item"),
        ] {
            let r = site
                .signed(&replica, method.clone(), path)
                .header(
                    "content-type",
                    if path == "/sparql" {
                        "application/sparql-update"
                    } else {
                        "text/plain"
                    },
                )
                .body("must never be read")
                .send()
                .await
                .unwrap();
            assert_eq!(
                r.status(),
                StatusCode::MISDIRECTED_REQUEST,
                "{method} {path}"
            );
        }
        let r = site
            .http
            .get(format!("{}/.crdt/socket", replica.listener.url))
            .header("upgrade", "websocket")
            .header("connection", "upgrade")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::MISDIRECTED_REQUEST);
        assert_eq!(
            relay.head_count(),
            heads,
            "a refused mutation reached the read gate"
        );

        for upgrade in ["WebSocket", "h2c, websocket"] {
            let reply = site
                .signed(&replica, Method::GET, "/item")
                .header("upgrade", upgrade)
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), StatusCode::MISDIRECTED_REQUEST);
        }
        let reply = site
            .signed(&replica, Method::GET, "/item")
            .header("upgrade", "h2c")
            .header("connection", "upgrade")
            .send()
            .await
            .unwrap();
        assert_eq!(body(reply).await, "before");

        // Nothing after the headers is sent. Even a 100 Continue would
        // indicate that the body was polled before routing.
        let address = replica.listener.url.strip_prefix("http://").unwrap();
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        socket.write_all(format!("PUT /item HTTP/1.1\r\nHost: {address}\r\nExpect: 100-continue\r\nContent-Length: 9999\r\n\r\n").as_bytes()).await.unwrap();
        let mut line = String::new();
        timeout(
            Duration::from_secs(2),
            BufReader::new(socket).read_line(&mut line),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(line.starts_with("HTTP/1.1 421 "), "{line}");
        for method in [Method::HEAD, Method::OPTIONS] {
            let r = site
                .signed(&replica, method.clone(), "/item")
                .send()
                .await
                .unwrap();
            assert!(r.status().is_success(), "{method} {}", r.status());
        }
        assert_eq!(body(site.read(&replica, "/item").await).await, "before");
        assert_eq!(body(site.read(&writer, "/item").await).await, "before");
        replica.stop().await;
        relay.stop().await;
        writer.stop().await;
    });
}

#[test]
fn each_seed_reconciliation_and_an_unbounded_query_are_refused_at_startup() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        let image = site.image(&writer).await;
        let data = Directory::new();
        let follower = || site.follower(&data, &writer.listener.url, 1500);
        follower().bootstrap_replica(&image).await.unwrap();
        let objects = site.writer(false).native_blobs(None).unwrap();
        let before = inventory(&objects).await;
        let _override = RealEnvVar::set(crate::ENV_ALLOW_SEED_NONMEMORY, Some("1"));
        for setting in [
            crate::ENV_SEED_DEMO,
            crate::ENV_SEED_BENCH,
            crate::ENV_SEED_CONFORMANCE,
        ] {
            let _var = RealEnvVar::set(setting, Some("1"));
            let result = site.try_boot(&follower(), false, |app| app, None).await;
            let error = result.err().expect("seed accepted").to_string();
            assert!(error.contains("cannot seed"), "{setting} {error}");
        }
        let error = site
            .try_boot(&follower(), false, |app| app, Some(Duration::from_secs(1)))
            .await
            .err()
            .expect("replica reconciliation enabled");
        assert!(error.to_string().contains("reconciliation"));
        #[cfg(feature = "sparql-endpoint")]
        {
            let _var = RealEnvVar::set("SOLID_SERVER_REQUEST_TIMEOUT_SECS", Some("0"));
            let error = site
                .try_boot(&follower(), false, |app| app, None)
                .await
                .err()
                .expect("replica query deadline disabled");
            assert!(
                error
                    .to_string()
                    .contains("SOLID_SERVER_REQUEST_TIMEOUT_SECS"),
                "{error}"
            );
            drop(_var);
            const BARRIER: &str = "SOLID_SERVER_LWS_SPARQL_BARRIER_MS";
            let _var = RealEnvVar::set(BARRIER, Some("1500"));
            let error = site
                .try_boot(&follower(), false, |app| app, None)
                .await
                .err()
                .expect("a query may hold back changes for as long as reads wait");
            assert!(
                error.to_string().contains(BARRIER) && error.to_string().contains(ENV_REPLICA_WAIT),
                "{error}"
            );
        }
        assert_eq!(inventory(&objects).await, before);
        let replica = site.boot(&follower(), false).await;
        assert_eq!(
            replica.index.replica_history().await.unwrap().position(),
            site.position(&writer).await
        );
        assert_eq!(
            replica
                .index
                .list_children(&format!("{BASE_URL}/"))
                .await
                .unwrap(),
            writer
                .index
                .list_children(&format!("{BASE_URL}/"))
                .await
                .unwrap()
        );
        replica.stop().await;
        writer.stop().await;
    });
}

fn rejected<T>(result: Result<T, SparqError>) {
    assert!(
        matches!(result, Err(SparqError::Backend(message)) if message.contains("replica cannot write"))
    );
}

async fn local_mutations(index: &EmbeddedSparqClient, objects: NativeBlobs) {
    use sparq_lws_core::store::history::{TrashFields, VersionFields};
    let meta = index.get_meta(ITEM).await.unwrap();
    let key = &meta.blob_key;
    let root = &format!("{BASE_URL}/");
    let missing = &format!("{BASE_URL}/missing");
    let trips = index.engine_round_trips();
    rejected(index.put_meta(ITEM, meta.clone()).await);
    rejected(index.replace_meta(ITEM, meta.clone()).await);
    rejected(
        index
            .replace_meta_retaining(
                ITEM,
                meta.clone(),
                missing,
                VersionFields {
                    original: ITEM.into(),
                    max_versions: 2,
                },
            )
            .await,
    );
    rejected(
        index
            .move_to_trash(
                ITEM,
                Some(root),
                missing,
                TrashFields {
                    original: ITEM.into(),
                    trashed_at: std::time::SystemTime::now(),
                    deleted_by: Some(WEBID.into()),
                    deleter_could_read: true,
                    rules: None,
                },
            )
            .await,
    );
    rejected(index.restore_from_trash(missing, ITEM, root).await);
    rejected(index.fold_appends(ITEM, &meta, key).await);
    rejected(index.publish_append(ITEM, key, key).await);
    rejected(index.raise_marker(ITEM, 2).await);
    rejected(index.begin_reclaim_with_appends(key).await);
    rejected(index.begin_reclaim(key).await);
    rejected(index.end_reclaim(key).await);
    rejected(index.delete_meta(missing).await);
    rejected(index.delete_resource(missing, Some(root)).await);
    rejected(index.delete_resource_retiring(missing, None).await);
    rejected(index.delete_meta_if_empty(root, None).await);
    rejected(index.delete_with_rules(missing, Some(root), ITEM).await);
    rejected(index.create_child(root, missing, meta.clone()).await);
    rejected(index.replace_child(root, ITEM, meta.clone()).await);
    // Even a conditional no-op must be an error on a replica.
    rejected(index.create_child_if_absent(root, ITEM, meta).await);
    rejected(index.remove_child(root, missing).await);
    rejected(index.save(&Directory::new().0).await);
    assert_eq!(trips, index.engine_round_trips());
    assert!(index.snapshot().await.is_err());
    let opts = ReconcileOptions {
        grace: Duration::ZERO,
        dry_run: false,
    };
    assert!(reconcile_orphans(index, &objects, &opts).await.is_err());
    let store = CompositeStore::new(index.clone(), objects);
    assert!(store
        .write(ITEM, Bytes::from_static(b"test"), "text/plain")
        .await
        .is_err());
    assert!(store
        .append(ITEM, Bytes::from_static(b"<urn:s> <urn:p> 4 ."))
        .await
        .is_err());
    assert!(store.finish_reclaims().await.is_err());
    assert!(store
        .sweep_history(std::time::SystemTime::now(), 5)
        .await
        .is_err());
    assert!(store
        .delay_reclaims(Duration::from_secs(1), Drain::new(None).unwrap())
        .is_err());
}

#[test]
fn replica_reads_a_long_chain_without_folding_reclaiming_or_journaling_local_work() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/previous", "old").await;
        let old = writer
            .index
            .get_meta(&format!("{BASE_URL}/previous"))
            .await
            .unwrap()
            .blob_key;
        site.put(&writer, "/previous", "next").await;
        let grant = root_acl(&format!(
            "<#append> a acl:Authorization; acl:agent <{OTHER}>; acl:default <{BASE_URL}/>; acl:mode acl:Append."
        ));
        site.upload(&writer, "/.acl", "text/turtle", &grant).await;
        site.upload(
            &writer,
            "/item",
            "application/n-triples",
            "<urn:s> <urn:p> 0 .\n",
        )
        .await;
        // The two journals checkpoint independently, at group boundaries.
        // Start the comparison at a compacted image and ship the final inserts
        // of the long chain so both logs retain the entire compared interval.
        for i in 0..28 {
            site.patch(&writer, "/item", &format!("insert-{i}"), OTHER)
                .await;
        }
        let image = site.image(&writer).await;
        let start = site.position(&writer).await;
        let objects = site.writer(false).native_blobs(None).unwrap();
        let (dir, replica) = site.follow(&image, &writer.listener.url, 3000).await;
        assert!(replica.index.reclaiming().await.unwrap().contains(&old));
        assert!(objects.exists(&old).await.unwrap());
        for i in 28..36 {
            site.patch(&writer, "/item", &format!("insert-{i}"), OTHER)
                .await;
        }
        let end = site.position(&writer).await;
        assert_eq!(end.seq - start.seq, 8);
        at(&replica, end).await;
        let before = inventory(&objects).await;
        let meta = writer.index.get_meta(ITEM).await.unwrap();
        assert_eq!(meta.append_seq, 36);
        for _ in 0..2 {
            let content = body(site.read(&replica, "/item").await).await;
            assert_eq!(content.lines().count(), 37);
            for i in 0..36 {
                assert!(content.contains(&format!("\"insert-{i}\"")));
            }
            assert_eq!(replica.index.get_meta(ITEM).await.unwrap(), meta);
        }
        local_mutations(
            &replica.index,
            site.writer(false).native_blobs(None).unwrap(),
        )
        .await;
        assert_eq!(
            replica.index.reclaiming().await.unwrap(),
            writer.index.reclaiming().await.unwrap()
        );
        assert_eq!(inventory(&objects).await, before);
        let journal = fs::read(site.data.0.join("index/txn.log")).unwrap();
        assert!(
            !journal.is_empty(),
            "the writer must have journaled the inserts"
        );
        let applied = fs::read(dir.0.join("index/txn.log")).unwrap();
        assert_eq!(applied.len(), journal.len());
        assert!(
            applied == journal,
            "replica journal differs from the writer's"
        );
        replica.stop().await;
        writer.stop().await;
    });
}
