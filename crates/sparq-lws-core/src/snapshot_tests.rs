use super::*;
use crate::reconcile_runtime::SharedStore;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::Router;
use bytes::Bytes;
use sparq_lws_core::store::{
    reconcile_orphans, CompositeStore, EmbeddedSparqClient, ReconcileOptions, SparqClient, Store,
};
use std::collections::{BTreeMap, BTreeSet};
use tower::ServiceExt;

const TOKEN: &str = "snapshot-test";
const PATH: &str = "/admin/snapshot";
const DOC: &str = "https://pod.example/doc";
const INSERT: &[u8] = b"<urn:s> <urn:p> <urn:o> .\n";

fn request(auth: Option<&str>) -> Request<Body> {
    let mut builder = Request::post(PATH);
    if let Some(value) = auth {
        builder = builder.header(header::AUTHORIZATION, value);
    }
    builder.body(Body::empty()).unwrap()
}

async fn take(app: Router) -> String {
    let response = app
        .oneshot(request(Some("Bearer snapshot-test")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    let response: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = response["timestamp"].as_str().unwrap();
    assert!(id.parse::<u128>().is_ok());
    id.into()
}

#[tokio::test]
async fn snapshot_route_is_opt_in_and_operator_only_in_both_protocols() {
    assert!(config(&[(ENV_SNAPSHOT_TOKEN, TOKEN)]).is_err());
    for bad in ["", "  ", "a b"] {
        assert!(config(&[(ENV_DATA_DIR, "data"), (ENV_SNAPSHOT_TOKEN, bad)]).is_err());
    }
    for lws in [false, true] {
        let dir = Directory::new();
        let cfg = config(&[
            (ENV_DATA_DIR, dir.0.to_str().unwrap()),
            (ENV_SNAPSHOT_TOKEN, TOKEN),
        ])
        .unwrap();
        let (index, blobs) = cfg.open_embedded().await.unwrap();
        let disabled = dir
            .config()
            .with_snapshot_route(Router::new(), index.clone());
        assert_eq!(
            disabled.oneshot(request(None)).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );

        let issuer = auth_fixture::KeyKit::generate();
        let router = embedded::protocol_router(index.clone(), blobs, lws, true, &issuer).await;
        let app = cfg.with_snapshot_route(router.clone(), index.clone());
        for bad in [
            None,
            Some("Bearer snapshot-tesT"),
            Some("Basic snapshot-test"),
        ] {
            let response = app.clone().oneshot(request(bad)).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
        }
        let mut duplicate = request(Some("Bearer snapshot-test"));
        duplicate
            .headers_mut()
            .append(header::AUTHORIZATION, "Bearer another".parse().unwrap());
        assert_eq!(
            app.clone().oneshot(duplicate).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert!(!dir.0.join("snapshots").exists());
        // Only the operator's POST is answered here. Any other response is the
        // storage router's own, headers included.
        for (method, path) in [("GET", PATH), ("DELETE", PATH), ("POST", "/admin/other")] {
            let ask = || {
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap()
            };
            let with = app.clone().oneshot(ask()).await.unwrap();
            let without = router.clone().oneshot(ask()).await.unwrap();
            assert_eq!(with.status(), without.status(), "{method} {path}");
            assert_eq!(
                with.headers().get(header::ALLOW),
                without.headers().get(header::ALLOW),
                "{method} {path}"
            );
        }
        let id = take(app).await;
        let snapshot = dir.0.join("snapshots").join(id);
        assert_eq!(
            fs::read(snapshot.join("format.json")).unwrap(),
            fs::read(dir.0.join("format.json")).unwrap()
        );
        assert!(snapshot.join("index").is_dir());
        let logs = embedded::logs(&dir.0.join("index"));
        assert!(!logs.is_empty());
        assert!(logs
            .iter()
            .all(|path| fs::metadata(path).unwrap().len() == 0));
        assert!(!index.referenced_blob_keys().await.unwrap().is_empty());
    }
}

async fn sweep(index: &EmbeddedSparqClient, blobs: &impl BlobStore) -> usize {
    let report = reconcile_orphans(
        index,
        blobs,
        &ReconcileOptions {
            grace: Duration::ZERO,
            dry_run: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(report.delete_errors, 0);
    report.deleted
}

async fn concurrent_restore(cfg: StorageConfig) {
    const OVERWRITE: &str = "https://pod.example/overwrite";
    const LATER: &str = "https://pod.example/later";
    const WRITER: &str = "https://pod.example/writer";
    let data = cfg.data_dir.as_ref().unwrap();
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let blobs = SharedStore::new(raw);
    let store = CompositeStore::new(index.clone(), blobs.clone());
    store
        .write(
            OVERWRITE,
            Bytes::from_static(b"\0old\xff"),
            "application/octet-stream",
        )
        .await
        .unwrap();
    let initial = store.meta(OVERWRITE).await.unwrap().unwrap();
    store.write(DOC, Bytes::new(), "text/turtle").await.unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let mut before = BTreeMap::new();
    for entry in blobs.list().await.unwrap() {
        before.insert(entry.key.clone(), blobs.get(&entry.key).await.unwrap());
    }
    assert_eq!(before.len(), 3);
    let mut writer_keys = BTreeMap::new();
    let app = cfg.with_snapshot_route(Router::new(), index.clone());
    // Acknowledge one revision, then race the next ones against the HTTP request.
    // Any single revision is valid, but the index, manifest, and body must agree.
    let first = store
        .write(WRITER, Bytes::from_static(b"0"), "text/plain")
        .await
        .unwrap();
    writer_keys.insert(first.blob_key, Bytes::from_static(b"0"));
    let ((), id) = tokio::join!(
        async {
            for n in 1..=5 {
                let body = Bytes::from(n.to_string());
                let meta = store
                    .write(WRITER, body.clone(), "text/plain")
                    .await
                    .unwrap();
                writer_keys.insert(meta.blob_key, body);
            }
        },
        take(app)
    );
    let snapshot = data.join("snapshots").join(&id);
    let manifest = fs::read_to_string(snapshot.join("blob-keys.txt")).unwrap();
    let keys: BTreeSet<_> = manifest.lines().map(str::to_owned).collect();
    let revisions: Vec<_> = writer_keys
        .keys()
        .filter(|key| keys.contains(*key))
        .collect();
    assert_eq!(revisions.len(), 1);
    let revision = revisions[0];
    before.insert(revision.clone(), writer_keys[revision].clone());
    assert_eq!(keys, before.keys().cloned().collect());
    assert_eq!(manifest.lines().count(), keys.len());

    store.delete(DOC, None).await.unwrap();
    store.delete(WRITER, None).await.unwrap();
    let replaced = store
        .write(OVERWRITE, Bytes::from_static(b"new"), "text/plain")
        .await
        .unwrap();
    let later = store
        .write(LATER, Bytes::from_static(b"later"), "text/plain")
        .await
        .unwrap();
    assert_eq!(sweep(&index, &blobs).await, 0);
    for (key, body) in &before {
        assert_eq!(blobs.get(key).await.unwrap(), *body);
    }
    drop((store, index, blobs));

    // Pins must be reconstructed before the first sweep of a restarted server.
    let (index, blobs) = cfg.open_embedded().await.unwrap();
    assert_eq!(sweep(&index, &blobs).await, 0);
    drop((index, blobs));
    cfg.restore_snapshot(&id).await.unwrap();
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let blobs = SharedStore::new(raw);
    let store = CompositeStore::new(index.clone(), blobs.clone());
    assert!(!store.exists(LATER).await.unwrap());
    assert_eq!(store.read(OVERWRITE).await.unwrap().meta, initial);
    assert_eq!(store.read(DOC).await.unwrap().body, INSERT);
    assert_eq!(
        store.read(WRITER).await.unwrap().body,
        writer_keys[revision]
    );
    for key in [&replaced.blob_key, &later.blob_key] {
        assert!(blobs.exists(key).await.unwrap());
    }
    assert_eq!(sweep(&index, &blobs).await, 2);
    for key in [&replaced.blob_key, &later.blob_key] {
        assert!(!blobs.exists(key).await.unwrap());
    }
    for (key, body) in &before {
        assert_eq!(blobs.get(key).await.unwrap(), *body);
    }
}

#[tokio::test]
async fn snapshot_restores_bytes_after_overwrite_delete_and_gc() {
    let data = Directory::new();
    concurrent_restore(
        config(&[
            (ENV_DATA_DIR, data.0.to_str().unwrap()),
            (ENV_SNAPSHOT_TOKEN, TOKEN),
        ])
        .unwrap(),
    )
    .await;
}

#[cfg(feature = "blob-object")]
#[tokio::test]
async fn object_snapshot_restores_bytes_after_overwrite_delete_and_gc() {
    let data = Directory::new();
    let objects = Directory::new();
    let url = url::Url::from_directory_path(&objects.0).unwrap();
    concurrent_restore(
        config(&[
            (ENV_DATA_DIR, data.0.to_str().unwrap()),
            (ENV_BLOB_URL, url.as_str()),
            (ENV_SNAPSHOT_TOKEN, TOKEN),
        ])
        .unwrap(),
    )
    .await;
}

#[tokio::test]
async fn snapshot_pins_survive_pending_reclaim_and_expire_independently() {
    let dir = Directory::new();
    let cfg = dir.config();
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let blobs = SharedStore::new(raw);
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let first = store
        .write(DOC, Bytes::from_static(b"one"), "text/plain")
        .await
        .unwrap();
    let one = index.snapshot().await.unwrap();
    // Interrupt a delete between its durable reclaim marker and byte cleanup.
    index.delete_resource(DOC, None).await.unwrap();
    assert!(index.begin_reclaim(&first.blob_key).await.unwrap());
    drop((store, index, blobs));

    let (index, raw) = cfg.open_embedded().await.unwrap();
    let blobs = SharedStore::new(raw);
    let store = CompositeStore::new(index.clone(), blobs.clone());
    store.finish_reclaims().await.unwrap();
    assert!(index.reclaiming().await.unwrap().is_empty());
    assert_eq!(blobs.get(&first.blob_key).await.unwrap(), b"one"[..]);
    let second = store
        .write(DOC, Bytes::from_static(b"two"), "text/plain")
        .await
        .unwrap();
    let two = index.snapshot().await.unwrap();
    let root = dir.0.join("snapshots");
    // A new manifest only pins the new image, never all earlier images.
    assert_eq!(
        fs::read_to_string(root.join(&two).join("blob-keys.txt")).unwrap(),
        format!("{}\n", second.blob_key)
    );
    store.delete(DOC, None).await.unwrap();
    assert_eq!(sweep(&index, &blobs).await, 0);
    drop((store, index, blobs));

    fs::remove_dir_all(root.join(one)).unwrap();
    // A stop while copying leaves an unfinished directory, which pins nothing.
    let unfinished = root.join(".pending-9");
    fs::create_dir(&unfinished).unwrap();
    fs::write(unfinished.join("blob-keys.txt"), &first.blob_key).unwrap();
    let (index, blobs) = cfg.open_embedded().await.unwrap();
    assert!(!unfinished.exists());
    assert_eq!(sweep(&index, &blobs).await, 1);
    assert!(!blobs.exists(&first.blob_key).await.unwrap());
    assert_eq!(blobs.get(&second.blob_key).await.unwrap(), b"two"[..]);
    drop((index, blobs));
    fs::write(root.join(two).join("blob-keys.txt"), "").unwrap();
    let error = cfg.open_embedded().await.err().unwrap();
    assert!(error.to_string().contains("checksum"));
}

#[tokio::test]
async fn failed_snapshot_publishes_nothing_and_does_not_pin_live_bytes() {
    let dir = Directory::new();
    let cfg = config(&[
        (ENV_DATA_DIR, dir.0.to_str().unwrap()),
        (ENV_SNAPSHOT_TOKEN, TOKEN),
    ])
    .unwrap();
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let blobs = SharedStore::new(raw);
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let old = store
        .write(DOC, Bytes::from_static(b"old"), "text/plain")
        .await
        .unwrap();
    let marker = dir.0.join("format.json");
    let moved = dir.0.join("saved-format");
    fs::rename(&marker, &moved).unwrap();
    let app = cfg.with_snapshot_route(Router::new(), index);
    let response = app
        .oneshot(request(Some("Bearer snapshot-test")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(fs::read_dir(dir.0.join("snapshots"))
        .unwrap()
        .next()
        .is_none());
    fs::rename(moved, marker).unwrap();
    store.delete(DOC, None).await.unwrap();
    assert!(!blobs.exists(&old.blob_key).await.unwrap());
}

#[tokio::test]
async fn empty_snapshot_has_no_phantom_pins_and_only_native_roots_can_publish() {
    let memory = EmbeddedSparqClient::in_memory().unwrap();
    assert!(memory.snapshot().await.is_err());
    let dir = Directory::new();
    let cfg = dir.config();
    let (index, blobs) = cfg.open_embedded().await.unwrap();
    let id = index.snapshot().await.unwrap();
    let root = dir.0.join("snapshots");
    assert_eq!(fs::read(root.join(&id).join("blob-keys.txt")).unwrap(), b"");
    let store = CompositeStore::new(index, blobs);
    store
        .write(DOC, Bytes::from_static(b"later"), "text/plain")
        .await
        .unwrap();
    drop(store);
    cfg.restore_snapshot(&id).await.unwrap();
    let (index, blobs) = cfg.open_embedded().await.unwrap();
    assert!(!index.exists(DOC).await.unwrap());
    assert_eq!(sweep(&index, &blobs).await, 1);
    drop((index, blobs));
    fs::write(root.join("123"), b"incomplete").unwrap();
    assert!(cfg.open_embedded().await.is_err());
}

#[tokio::test]
async fn failed_insert_cleanup_stays_retryable_and_out_of_the_next_snapshot() {
    let dir = Directory::new();
    let cfg = dir.config();
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let blobs = SharedStore::new(raw);
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let base = store.write(DOC, Bytes::new(), "text/turtle").await.unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let insert = blobs
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|entry| entry.key != base.blob_key)
        .unwrap()
        .key;
    // Interpose a directory so unlink fails even when the test runs as root.
    let suffix = insert.strip_prefix("b1-").unwrap();
    let file = dir
        .0
        .join("blobs/objects")
        .join(&suffix[..2])
        .join(&suffix[2..4])
        .join(&insert);
    let saved = dir.0.join("saved-insert");
    fs::rename(&file, &saved).unwrap();
    fs::create_dir(&file).unwrap();
    store.delete(DOC, None).await.unwrap();
    fs::remove_dir(&file).unwrap();
    fs::rename(saved, file).unwrap();
    assert_eq!(index.reclaiming().await.unwrap(), [base.blob_key]);
    let id = index.snapshot().await.unwrap();
    assert_eq!(
        fs::read(dir.0.join("snapshots").join(id).join("blob-keys.txt")).unwrap(),
        b""
    );
    store.finish_reclaims().await.unwrap();
    assert!(blobs.list().await.unwrap().is_empty());
    assert!(index.reclaiming().await.unwrap().is_empty());
}

#[tokio::test]
async fn snapshot_post_leaves_the_allocated_lws_resource_reachable() {
    let dir = Directory::new();
    let cfg = config(&[
        (ENV_DATA_DIR, dir.0.to_str().unwrap()),
        (ENV_SNAPSHOT_TOKEN, TOKEN),
    ])
    .unwrap();
    let (index, blobs) = cfg.open_embedded().await.unwrap();
    let issuer = auth_fixture::KeyKit::generate();
    let router = embedded::protocol_router(index.clone(), blobs, true, true, &issuer).await;
    let enabled = cfg.with_snapshot_route(router.clone(), index.clone());
    let disabled = dir.config().with_snapshot_route(router, index);
    let container = Request::post("/")
        .header("slug", "admin")
        .header(header::CONTENT_TYPE, "text/plain")
        .header(
            header::LINK,
            r#"<https://www.w3.org/ns/lws#Container>; rel="type""#,
        )
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        enabled.clone().oneshot(container).await.unwrap().status(),
        StatusCode::CREATED
    );
    let child = Request::post("/admin/")
        .header("slug", "snapshot")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("resource"))
        .unwrap();
    let created = enabled.clone().oneshot(child).await.unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let location = created.headers()[header::LOCATION].to_str().unwrap();
    assert_eq!(location, "https://pod.example/admin/snapshot");
    for app in [disabled, enabled] {
        let get = Request::get(location).body(Body::empty()).unwrap();
        let response = app.oneshot(get).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(response.into_body(), 1024).await.unwrap(),
            "resource"
        );
    }
}

#[tokio::test]
async fn snapshot_only_base_allows_orphan_append_cleanup_after_restart() {
    let dir = Directory::new();
    let cfg = dir.config();
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let blobs = SharedStore::new(raw);
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let base = store
        .write(DOC, Bytes::from_static(b"base"), "text/turtle")
        .await
        .unwrap();
    let id = index.snapshot().await.unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let appends = sparq_lws_core::store::append_dir(&base.blob_key);
    assert!(index.exists(&appends).await.unwrap());
    assert_eq!(sweep(&index, &blobs).await, 0);
    assert_eq!(blobs.list().await.unwrap().len(), 2);
    index.delete_resource(DOC, None).await.unwrap();
    drop((store, index, blobs));

    let (index, blobs) = cfg.open_embedded().await.unwrap();
    sweep(&index, &blobs).await;
    assert!(!index.exists(&appends).await.unwrap());
    assert!(index.reclaiming().await.unwrap().is_empty());
    assert_eq!(blobs.list().await.unwrap().len(), 1);
    assert_eq!(blobs.get(&base.blob_key).await.unwrap(), "base");
    drop((index, blobs));
    cfg.restore_snapshot(&id).await.unwrap();
}

/// A snapshot already started completes before the checkpoint. One requested during the drain is
/// refused as any other mutation, ahead of its credential check.
#[tokio::test]
async fn drain_waits_for_a_snapshot_in_progress_and_refuses_later_ones() {
    let dir = Directory::new();
    let cfg = config(&[
        (ENV_DATA_DIR, dir.0.to_str().unwrap()),
        (ENV_SNAPSHOT_TOKEN, TOKEN),
    ])
    .unwrap();
    drain_with_a_snapshot_in_progress(cfg).await;
    #[cfg(feature = "blob-object")]
    {
        let (dir, bucket) = (Directory::new(), Directory::new());
        drain_with_a_snapshot_in_progress(bucket_config(&dir, &bucket)).await;
    }
}

async fn drain_with_a_snapshot_in_progress(cfg: StorageConfig) {
    let (index, _blobs) = cfg.open_embedded().await.unwrap();
    let mut shutdown = StorageShutdown::default();
    shutdown.retain(&cfg, &index);
    let drain = sparq_lws_core::drain::Drain::new(None).unwrap();
    let app = drain.wrap(
        cfg.with_snapshot_route(Router::new(), index),
        Default::default(),
        None,
    );
    drain.ready(|| None);

    // The first poll queues the job on the index actor. On a busy machine the actor can finish
    // it before that poll returns, and then another one has to be in progress.
    let mut finished = Vec::new();
    let mut progress = loop {
        let mut snapshot = Box::pin(take(app.clone()));
        match futures_util::poll!(&mut snapshot) {
            std::task::Poll::Pending => break snapshot,
            std::task::Poll::Ready(id) => finished.push(id),
        }
        assert!(finished.len() < 100, "no snapshot was ever in progress");
    };
    let snapshots = cfg.data_dir.as_ref().unwrap().join("snapshots");
    let checkpoint = async {
        let published = fs::read_dir(&snapshots)?.all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        });
        assert!(published, "the checkpoint must follow the snapshot");
        shutdown.compact().await
    };
    let serving = async {
        while app
            .clone()
            .oneshot(Request::get("/readyz").body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
            != StatusCode::SERVICE_UNAVAILABLE
        {
            tokio::task::yield_now().await;
        }
        for auth in [None, Some("Bearer snapshot-test")] {
            let refused = app.clone().oneshot(request(auth)).await.unwrap();
            assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(refused.headers()[header::RETRY_AFTER], "2");
            assert_eq!(
                refused.headers()[header::CONTENT_TYPE],
                "application/problem+json"
            );
        }
        drain.clone().stopped().await;
        Ok(())
    };
    let (run, id) = tokio::join!(
        drain.run(serving, async { true }, checkpoint),
        &mut progress
    );
    run.unwrap();
    let names: std::collections::BTreeSet<_> = fs::read_dir(&snapshots)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    finished.push(id);
    assert_eq!(names, finished.into_iter().collect());
}

/// A writer whose blobs, and so whose stored key lists, are in `bucket`.
#[cfg(feature = "blob-object")]
fn bucket_config(data: &Directory, bucket: &Directory) -> StorageConfig {
    let url = url::Url::from_directory_path(&bucket.0).unwrap();
    config(&[
        (ENV_DATA_DIR, data.0.to_str().unwrap()),
        (ENV_BLOB_URL, url.as_str()),
        (ENV_SNAPSHOT_TOKEN, TOKEN),
    ])
    .unwrap()
}

#[cfg(feature = "blob-object")]
fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

#[cfg(feature = "blob-object")]
#[tokio::test]
async fn a_writer_without_the_snapshot_directories_keeps_their_bytes_until_they_are_forgotten() {
    let bucket = Directory::new();
    let old_host = Directory::new();
    let cfg = bucket_config(&old_host, &bucket);
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let store = CompositeStore::new(index.clone(), SharedStore::new(raw));
    let mut taken = Vec::new();
    for body in ["one", "two"] {
        let meta = store.write(DOC, body.into(), "text/plain").await.unwrap();
        let app = cfg.with_snapshot_route(Router::new(), index.clone());
        taken.push((take(app).await, meta.blob_key));
    }
    drop((store, index));
    let [(first, one), (second, two)] = taken.try_into().unwrap();

    // Another host continues from the index alone.
    let host = Directory::new();
    copy_dir(&old_host.0.join("index"), &host.0.join("index"));
    fs::copy(old_host.0.join("format.json"), host.0.join("format.json")).unwrap();
    let cfg = bucket_config(&host, &bucket);
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let blobs = SharedStore::new(raw);
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let three = store
        .write(DOC, "three".into(), "text/plain")
        .await
        .unwrap();
    store.delete(DOC, None).await.unwrap();
    assert_eq!(sweep(&index, &blobs).await, 0);
    assert!(!blobs.exists(&three.blob_key).await.unwrap());
    for key in [&one, &two] {
        assert!(blobs.exists(key).await.unwrap());
    }
    // Only a stopped writer can forget.
    assert_eq!(
        cfg.forget_snapshot(&second).await.unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    drop((store, index, blobs));

    // A snapshot from the old host restores here.
    fs::create_dir(host.0.join("snapshots")).unwrap();
    let copied = host.0.join("snapshots").join(&first);
    copy_dir(&old_host.0.join("snapshots").join(&first), &copied);
    cfg.restore_snapshot(&first).await.unwrap();

    for (id, reason) in [
        (first.as_str(), "out of `snapshots/`"),
        ("1", "no key list"),
        ("../x", "no key list"),
    ] {
        let error = cfg.forget_snapshot(id).await.unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
    cfg.forget_snapshot(&second).await.unwrap();
    assert!(cfg.forget_snapshot(&second).await.is_err());
    let (index, blobs) = cfg.open_embedded().await.unwrap();
    assert_eq!(sweep(&index, &blobs).await, 1);
    assert!(blobs.exists(&one).await.unwrap());
    assert!(!blobs.exists(&two).await.unwrap());
    let store = CompositeStore::new(index, blobs);
    assert_eq!(store.read(DOC).await.unwrap().body, "one");
}

#[cfg(feature = "blob-object")]
#[tokio::test]
async fn a_writer_does_not_start_without_every_stored_key_list() {
    let bucket = Directory::new();
    let data = Directory::new();
    let cfg = bucket_config(&data, &bucket);
    let (index, raw) = cfg.open_embedded().await.unwrap();
    let store = CompositeStore::new(index.clone(), SharedStore::new(raw));
    store.write(DOC, "one".into(), "text/plain").await.unwrap();
    let first = index.snapshot().await.unwrap();
    store.write(DOC, "two".into(), "text/plain").await.unwrap();
    let second = index.snapshot().await.unwrap();
    drop((store, index));

    let lists = bucket.0.join("pins");
    let whole = fs::read(lists.join(&first)).unwrap();
    let other = fs::read(lists.join(&second)).unwrap();
    for (id, list, reason) in [
        // Cut between two lines, or before the checksum's end.
        (&first, &whole[..65], "checksum mismatch"),
        (&first, &whole[..10], "not a key list"),
        (&first, b"\xff\n", "not a key list"),
        (&first, &other, "differs from the snapshot"),
        (&"5".to_owned(), &whole[..65], "checksum mismatch"),
    ] {
        fs::write(lists.join(id), list).unwrap();
        let error = cfg.open_embedded().await.err().unwrap().to_string();
        assert!(error.contains(reason) && error.contains(id), "{error}");
    }
    // A snapshot in this directory can store its list again.
    fs::remove_file(lists.join("5")).unwrap();
    fs::remove_file(lists.join(&first)).unwrap();
    drop(cfg.open_embedded().await.unwrap());
    assert_eq!(fs::read(lists.join(&first)).unwrap(), whole);
}

#[cfg(feature = "blob-object")]
#[tokio::test]
async fn only_a_writer_on_the_object_backend_can_forget_a_snapshot() {
    let dir = Directory::new();
    let cfg = dir.config();
    let (index, _blobs) = cfg.open_embedded().await.unwrap();
    let id = index.snapshot().await.unwrap();
    drop(index);
    let error = cfg.forget_snapshot(&id).await.unwrap_err().to_string();
    assert!(error.contains(ENV_BLOB_URL), "{error}");
}
