use super::*;
use std::sync::Arc;

const DOC: &str = "https://pod.example/doc";
const INSERT: &[u8] = b"<https://e/s> <https://e/p> \"v\" .\n";

#[derive(Default)]
struct PausingBlobs {
    inner: InMemoryBlobStore,
    puts: std::sync::atomic::AtomicUsize,
    pause: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl BlobStore for PausingBlobs {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        self.inner.get(key).await
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.puts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self.pause.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.entered.notify_one();
            self.resume.notified().await;
        }
        self.inner.put(key, body).await
    }
    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        self.inner.exists(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.inner.delete(key).await
    }
    async fn list(&self) -> Result<Vec<blob::BlobEntry>, BlobError> {
        self.inner.list().await
    }
    async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
        self.inner.delete_if_unchanged(key, generation).await
    }
}

async fn publication_snapshot<S: SparqClient + 'static>(index: S) {
    let store = CompositeStore::new(index, PausingBlobs::default());
    store
        .write(DOC, Bytes::from_static(b"old\n"), "text/turtle")
        .await
        .unwrap();
    store
        .blob
        .pause
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let appending = store.clone();
    let task =
        tokio::spawn(async move { appending.append(DOC, Bytes::from_static(b"first\n")).await });
    store.blob.entered.notified().await;
    let reserved = store.read(DOC).await.unwrap();
    assert_eq!(reserved.body, "old\n");
    store
        .append(DOC, Bytes::from_static(b"second\n"))
        .await
        .unwrap();
    let second = store.read(DOC).await.unwrap();
    assert_eq!(second.body, "old\nsecond\n");
    store.blob.resume.notify_one();
    task.await.unwrap().unwrap();
    let final_read = store.read(DOC).await.unwrap();
    assert_ne!(
        final_read.meta.etag, second.meta.etag,
        "publication refreshes validators"
    );
    assert_eq!(
        store.read_at(DOC, &reserved.meta).await.unwrap(),
        reserved.body
    );
    assert_eq!(store.read_at(DOC, &second.meta).await.unwrap(), second.body);
    assert_eq!(final_read.body, "old\nsecond\nfirst\n");
}

#[tokio::test]
async fn append_publication_preserves_snapshots_and_validators() {
    publication_snapshot(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    publication_snapshot(EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn publication_replacement<S: SparqClient + 'static>(index: S) {
    let store = CompositeStore::new(index, PausingBlobs::default());
    let old = store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    store
        .blob
        .pause
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let appending = store.clone();
    let task = tokio::spawn(async move { appending.append(DOC, Bytes::from_static(INSERT)).await });
    store.blob.entered.notified().await;
    store
        .write(DOC, Bytes::from_static(b"new"), "text/turtle")
        .await
        .unwrap();
    let replacement = store.meta(DOC).await.unwrap().unwrap();
    store.blob.resume.notify_one();
    assert!(matches!(
        task.await.unwrap(),
        Err(ServerError::ResourceChanged)
    ));
    let current = store.read(DOC).await.unwrap();
    assert_eq!(current.meta, replacement);
    assert_eq!(current.body, "new");
    assert!(!store
        .sparq
        .exists(&append_dir(&old.blob_key))
        .await
        .unwrap());
    assert_eq!(store.blob.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_insert_racing_a_replacement_does_not_publish_into_the_retired_key() {
    publication_replacement(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    publication_replacement(EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn concurrent_inserts<S: SparqClient + 'static>(index: S) {
    let store = CompositeStore::new(index, InMemoryBlobStore::new());
    store
        .write(DOC, Bytes::new(), "text/turtle; charset=utf-8")
        .await
        .unwrap();
    let start = Arc::new(tokio::sync::Barrier::new(16));
    let mut tasks = Vec::new();
    for n in 0..16 {
        let store = store.clone();
        let start = start.clone();
        tasks.push(tokio::spawn(async move {
            start.wait().await;
            store
                .append(DOC, Bytes::from(format!("<urn:s{n}> <urn:p> \"{n}\" .\n")))
                .await
                .unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let read = store.read(DOC).await.unwrap();
    assert_eq!(read.meta.append_seq, 16);
    for name in store
        .sparq
        .list_children(&append_dir(&read.meta.blob_key))
        .await
        .unwrap()
    {
        let suffix = name.rsplit('-').next().unwrap();
        assert_eq!(suffix.len(), 32, "each record has a fresh random suffix");
        assert!(suffix.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    let text = std::str::from_utf8(&read.body).unwrap();
    let mut lines: Vec<_> = text.lines().map(str::to_owned).collect();
    let mut expected: Vec<_> = (0..16)
        .map(|n| format!("<urn:s{n}> <urn:p> \"{n}\" ."))
        .collect();
    lines.sort();
    expected.sort();
    assert_eq!(
        lines, expected,
        "every concurrent insert is represented exactly once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_stored_inserts_are_all_visible_once() {
    concurrent_inserts(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    concurrent_inserts(EmbeddedSparqClient::in_memory().unwrap()).await;
}

#[tokio::test]
async fn a_reclaimed_append_snapshot_never_returns_only_the_cached_base() {
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let snapshot = store.read(DOC).await.unwrap();
    assert_eq!(snapshot.body, [b"old\n".as_slice(), INSERT].concat());
    store
        .write(DOC, Bytes::from_static(b"new"), "text/turtle")
        .await
        .unwrap();
    match store.read_at(DOC, &snapshot.meta).await {
        Ok(bytes) => assert_eq!(
            bytes, snapshot.body,
            "a cached snapshot must include all inserts"
        ),
        Err(ServerError::ResourceChanged) => {}
        result => panic!("expected the full snapshot or a read-plan retry: {result:?}"),
    }
}

async fn put_back_fork<S: SparqClient>(index: S) {
    let store = CompositeStore::new(index, InMemoryBlobStore::new());
    for prior in [false, true] {
        store
            .write(DOC, Bytes::from_static(b"old\n"), "text/turtle")
            .await
            .unwrap();
        let expected = if prior {
            store
                .append(DOC, Bytes::from_static(b"kept\n"))
                .await
                .unwrap();
            "old\nkept\n"
        } else {
            "old\n"
        };
        let held = store.hold(DOC, "undo").await.unwrap().unwrap();
        store
            .append(DOC, Bytes::from_static(b"undone\n"))
            .await
            .unwrap();
        store.reinstate(DOC, None, &held).await.unwrap();
        store.release(&held, "undo").await.unwrap();
        assert_eq!(store.read(DOC).await.unwrap().body, expected);
        store
            .append(DOC, Bytes::from_static(b"later\n"))
            .await
            .unwrap();
        assert_eq!(
            store.read(DOC).await.unwrap().body,
            format!("{expected}later\n")
        );
    }
}

#[tokio::test]
async fn a_later_insert_does_not_resurrect_an_undone_insert() {
    put_back_fork(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    put_back_fork(EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn replace_hides<S: SparqClient>(index: S) {
    let store = CompositeStore::new(index, InMemoryBlobStore::new());
    store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    assert_eq!(
        store.read(DOC).await.unwrap().body,
        [b"old\n".as_slice(), INSERT].concat()
    );
    let old = store.meta(DOC).await.unwrap().unwrap();
    assert!(old.append_seq > 0);
    store
        .write(DOC, Bytes::from_static(b"new"), "text/turtle")
        .await
        .unwrap();
    let current = store.read(DOC).await.unwrap();
    assert_eq!(current.body, "new");
    assert_eq!(current.meta.append_seq, 0);
    assert_ne!(current.meta.blob_key, old.blob_key);
}

#[tokio::test]
async fn a_replace_hides_earlier_inserts() {
    replace_hides(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    replace_hides(EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn put_back<S: SparqClient>(index: S) {
    let store = CompositeStore::new(index, InMemoryBlobStore::new());
    store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let held = store.hold(DOC, "change").await.unwrap().unwrap();
    let body = store.read_at(DOC, &held).await.unwrap();
    assert_eq!(body, [b"old\n".as_slice(), INSERT].concat());
    store
        .write(DOC, Bytes::from_static(b"new"), "text/turtle")
        .await
        .unwrap();
    store.reinstate(DOC, None, &held).await.unwrap();
    store.release(&held, "change").await.unwrap();
    let restored = store.read(DOC).await.unwrap();
    assert_eq!(restored.body, body);
    assert_eq!(restored.meta, held);
    // Copied compensation writes the merged bytes to a new key: its sequence
    // resets, so later appends cannot duplicate anything in that copy.
    let copied = store.restore(DOC, None, body.clone(), &held).await.unwrap();
    assert_eq!(copied.append_seq, 0);
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    assert_eq!(
        store.read(DOC).await.unwrap().body,
        [body.as_ref(), INSERT].concat()
    );
}

#[tokio::test]
async fn a_put_back_restores_the_inserts_it_hid() {
    put_back(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    put_back(EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn reclaim<S: SparqClient>(index: S) {
    let store = CompositeStore::new(index, InMemoryBlobStore::new());
    let before = store.blob.list().await.unwrap().len();
    let meta = store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    for _ in 0..3 {
        store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    }
    let dir = append_dir(&meta.blob_key);
    let records = store.sparq.list_children(&dir).await.unwrap();
    assert_eq!(records.len(), 3);
    let referenced = store.sparq.referenced_blob_keys().await.unwrap();
    for record in &records {
        let meta = store.sparq.get_meta(record).await.unwrap();
        assert!(
            referenced.contains(&meta.blob_key),
            "the orphan sweep must retain each insert"
        );
    }
    assert_eq!(store.blob.list().await.unwrap().len(), before + 4);
    store.delete(DOC, None).await.unwrap();
    store.finish_reclaims().await.unwrap();
    assert!(store.sparq.list_children(&dir).await.unwrap().is_empty());
    assert!(!store.sparq.exists(&dir).await.unwrap());
    for record in records {
        assert!(!store.sparq.exists(&record).await.unwrap());
    }
    assert_eq!(store.blob.list().await.unwrap().len(), before);
}

#[tokio::test]
async fn reclaiming_a_document_removes_its_inserts() {
    reclaim(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    reclaim(EmbeddedSparqClient::in_memory().unwrap()).await;
}

#[cfg(all(feature = "http-sparq", feature = "embedded-sparq"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stored_append_publication_is_atomic_over_http() {
    use axum::{extract::State, http::HeaderMap, response::IntoResponse, routing::post, Router};
    use std::sync::Mutex;
    async fn endpoint(
        State(graph): State<Arc<Mutex<sparq_core::Graph>>>,
        headers: HeaderMap,
        body: String,
    ) -> axum::response::Response {
        let mut graph = graph.lock().unwrap();
        if headers["content-type"] == "application/sparql-update" {
            *graph = sparq_engine::update(&graph, &body).expect("valid index update");
            axum::http::StatusCode::NO_CONTENT.into_response()
        } else {
            (
                [("content-type", "application/sparql-results+json")],
                sparq_engine::query_json(&graph, &body).expect("valid index query"),
            )
                .into_response()
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/sparql", listener.local_addr().unwrap());
    let router = Router::new()
        .route("/sparql", post(endpoint))
        .with_state(Arc::new(Mutex::new(sparq_core::Graph::new())));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    publication_snapshot(HttpSparqClient::new(url.clone())).await;
    publication_replacement(HttpSparqClient::new(url.clone())).await;
    concurrent_inserts(HttpSparqClient::new(url.clone())).await;
    put_back_fork(HttpSparqClient::new(url.clone())).await;
    fold_keeps_held_snapshot(HttpSparqClient::new(url.clone())).await;
    fold_races_an_insert(HttpSparqClient::new(url.clone())).await;
    reclaim(HttpSparqClient::new(url)).await;
    server.abort();
}

#[tokio::test]
async fn a_read_snapshot_merges_only_its_own_sequence() {
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    store
        .write(DOC, Bytes::from_static(b"old\n"), "text/turtle")
        .await
        .unwrap();
    let mut expected = b"old\n".to_vec();
    for n in 1..=12 {
        let insert = format!("<urn:s{n}> <urn:p> \"{n}\" .\n");
        expected.extend_from_slice(insert.as_bytes());
        store.append(DOC, Bytes::from(insert)).await.unwrap();
    }
    let snapshot = store.meta(DOC).await.unwrap().unwrap();
    store
        .append(DOC, Bytes::from_static(b"last\n"))
        .await
        .unwrap();
    assert_eq!(store.read_at(DOC, &snapshot).await.unwrap(), expected);
    assert_eq!(
        store.read(DOC).await.unwrap().body,
        [expected, b"last\n".to_vec()].concat()
    );
}

#[tokio::test]
async fn unfinished_reclaims_remove_stored_inserts_on_start() {
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let meta = store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    store.sparq.delete_resource(DOC, None).await.unwrap();
    assert!(store.sparq.begin_reclaim(&meta.blob_key).await.unwrap());
    // Simulate the process stopping after removing the document bytes, before
    // it removed the append directory or completed the reclaim marker.
    store.blob.delete(&meta.blob_key).await.unwrap();
    assert_eq!(store.blob.list().await.unwrap().len(), 1);
    store.finish_reclaims().await.unwrap();
    assert!(store.blob.list().await.unwrap().is_empty());
    assert!(store
        .sparq
        .list_children(&append_dir(&meta.blob_key))
        .await
        .unwrap()
        .is_empty());
    assert!(store.sparq.reclaiming().await.unwrap().is_empty());
}

#[tokio::test]
async fn append_admission_counts_its_records_and_reclaims_failed_bytes() {
    let store = CompositeStore::new(
        InMemorySparqClient::with_limits(InMemoryStoreLimits::new(1024, 1)),
        InMemoryBlobStore::new(),
    );
    store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    let before = store.usage().unwrap();
    let meta = store.meta(DOC).await.unwrap();
    assert!(matches!(
        store.append(DOC, Bytes::from_static(INSERT)).await,
        Err(ServerError::InsufficientStorage)
    ));
    assert_eq!(store.usage().unwrap(), before);
    assert_eq!(store.meta(DOC).await.unwrap(), meta);
    assert_eq!(store.read(DOC).await.unwrap().body, "old");
}

#[tokio::test]
async fn each_insert_uses_one_content_slot_with_or_without_an_append_directory() {
    for prior in [false, true] {
        let store = CompositeStore::in_memory_with_limits(InMemoryStoreLimits::new(1024, 3));
        store
            .write(DOC, Bytes::from_static(b"old"), "text/turtle")
            .await
            .unwrap();
        if prior {
            store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
        } else {
            store
                .write("https://pod.example/other", Bytes::new(), "text/turtle")
                .await
                .unwrap();
        }
        store
            .append(DOC, Bytes::from_static(INSERT))
            .await
            .expect("one spare content slot admits one insert");
        assert!(matches!(
            store.append(DOC, Bytes::from_static(INSERT)).await,
            Err(ServerError::InsufficientStorage)
        ));
    }
}

#[tokio::test]
async fn orphan_reconciliation_removes_a_retired_documents_inserts() {
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let meta = store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    // Stop after removing the document's metadata, before starting its reclaim.
    store.sparq.delete_resource(DOC, None).await.unwrap();
    reconcile_orphans(
        &*store.sparq,
        &*store.blob,
        &ReconcileOptions {
            grace: std::time::Duration::ZERO,
            dry_run: false,
        },
    )
    .await
    .unwrap();
    assert!(store.blob.list().await.unwrap().is_empty());
    assert!(!store
        .sparq
        .exists(&append_dir(&meta.blob_key))
        .await
        .unwrap());
    assert!(store.sparq.reclaiming().await.unwrap().is_empty());
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn an_append_sequence_survives_embedded_reopen() {
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = Scratch(std::env::temp_dir().join(format!(
        "lws-append-{}",
        CompositeStore::<InMemorySparqClient, InMemoryBlobStore>::mint_blob_key(DOC, false).unwrap()
    )));
    std::fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("index");
    let index = EmbeddedSparqClient::open_or_create(&path).unwrap();
    index
        .put_meta(
            DOC,
            ResourceMeta {
                content_type: "text/turtle".into(),
                blob_key: "key".into(),
                etag: "\"old\"".into(),
                last_modified: None,
                append_seq: 0,
            },
        )
        .await
        .unwrap();
    index
        .publish_append(DOC, "key", "insert-bytes")
        .await
        .unwrap();
    let before = index.get_meta(DOC).await.unwrap();
    assert_eq!(before.append_seq, 1);
    drop(index);
    let reopened = EmbeddedSparqClient::open(&path).unwrap();
    assert_eq!(reopened.get_meta(DOC).await.unwrap(), before);
    #[cfg(all(feature = "blob-fs", not(target_arch = "wasm32")))]
    {
        let blobs = dir.0.join("blobs");
        let store = CompositeStore::new(reopened, blob_fs::FsBlobStore::open(&blobs).unwrap());
        store
            .write(DOC, Bytes::from_static(b"old"), "text/turtle")
            .await
            .unwrap();
        store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
        let before = store.read(DOC).await.unwrap();
        drop(store);
        let reopened = CompositeStore::new(
            EmbeddedSparqClient::open(&path).unwrap(),
            blob_fs::FsBlobStore::open(&blobs).unwrap(),
        );
        let after = reopened.read(DOC).await.unwrap();
        assert_eq!(after.meta, before.meta);
        assert_eq!(after.body, before.body);
        assert_eq!(after.body, [b"old\n".as_slice(), INSERT].concat());
    }
}

#[tokio::test]
async fn duplicate_append_sequences_are_storage_errors() {
    let store = CompositeStore::with_body_cache(
        InMemorySparqClient::new(),
        InMemoryBlobStore::new(),
        BodyCache::disabled(),
    );
    store
        .write(DOC, Bytes::from_static(b"old"), "text/turtle")
        .await
        .unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let meta = store.meta(DOC).await.unwrap().unwrap();
    let dir = append_dir(&meta.blob_key);
    let name = store
        .sparq
        .list_children(&dir)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let record = store.sparq.get_meta(&name).await.unwrap();
    let duplicate = format!("{}-duplicate", name.rsplit_once('-').unwrap().0);
    store
        .sparq
        .create_child(&dir, &duplicate, record)
        .await
        .unwrap();
    let result = store.read_at(DOC, &meta).await;
    assert!(
        matches!(result, Err(ServerError::Storage(ref message)) if message == "duplicate append sequence"),
        "{result:?}"
    );
}

#[tokio::test]
async fn merged_bodies_are_cached_by_key_sequence_and_etag() {
    let counters = counting::BackendCounters::new();
    let store = CompositeStore::new(
        counting::CountingSparqClient::new(InMemorySparqClient::new(), counters.clone()),
        counting::CountingBlobStore::new(InMemoryBlobStore::new(), counters.clone()),
    );
    store
        .write(DOC, Bytes::from_static(b"old\n"), "text/turtle")
        .await
        .unwrap();
    store
        .append(DOC, Bytes::from_static(b"first\n"))
        .await
        .unwrap();
    let first = store.read(DOC).await.unwrap();
    assert_eq!(first.body, "old\nfirst\n");
    let scope = counters.measure();
    assert_eq!(store.read(DOC).await.unwrap().body, first.body);
    let counts = scope.delta();
    assert_eq!(counts.blob_gets, 0, "a complete merged snapshot is cached");
    assert_eq!(
        counts.sparql_queries, 1,
        "only authoritative target metadata is read"
    );
    store
        .append(DOC, Bytes::from_static(b"second\n"))
        .await
        .unwrap();
    let second = store.read(DOC).await.unwrap();
    assert_eq!(second.body, "old\nfirst\nsecond\n");
    let mut distinct_sequence = second.meta.clone();
    distinct_sequence.append_seq = first.meta.append_seq;
    assert_eq!(
        store.read_at(DOC, &distinct_sequence).await.unwrap(),
        first.body,
        "the sequence is part of the cache identity even when key and tag agree"
    );
    assert_eq!(store.read_at(DOC, &second.meta).await.unwrap(), second.body);
}

async fn fold_keeps_held_snapshot<S: SparqClient>(index: S) {
    let store =
        CompositeStore::with_body_cache(index, InMemoryBlobStore::new(), BodyCache::disabled());
    store
        .write(DOC, Bytes::from_static(b"old\n"), "text/turtle")
        .await
        .unwrap();
    let mut expected = b"old\n".to_vec();
    for _ in 0..APPEND_FOLD_THRESHOLD {
        store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
        expected.extend_from_slice(INSERT);
    }
    let held = store.hold(DOC, "fold-test").await.unwrap().unwrap();
    assert_eq!(store.read(DOC).await.unwrap().body, expected);
    let folded = store.meta(DOC).await.unwrap().unwrap();
    assert_eq!(folded.append_seq, 0);
    assert_ne!(folded.blob_key, held.blob_key);
    assert_eq!(store.read_at(DOC, &held).await.unwrap(), expected);
    store.release(&held, "fold-test").await.unwrap();
    assert!(!store.blob.exists(&held.blob_key).await.unwrap());
    assert!(!store
        .sparq
        .exists(&append_dir(&held.blob_key))
        .await
        .unwrap());
}

#[tokio::test]
async fn folding_keeps_held_snapshots_until_release() {
    fold_keeps_held_snapshot(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    fold_keeps_held_snapshot(EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn fold_races_an_insert<S: SparqClient + 'static>(index: S) {
    let store =
        CompositeStore::with_body_cache(index, PausingBlobs::default(), BodyCache::disabled());
    store
        .write(DOC, Bytes::from_static(b"old\n"), "text/turtle")
        .await
        .unwrap();
    let mut expected = b"old\n".to_vec();
    for _ in 0..APPEND_FOLD_THRESHOLD {
        store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
        expected.extend_from_slice(INSERT);
    }
    store
        .blob
        .pause
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let reader = store.clone();
    let task = tokio::spawn(async move { reader.read(DOC).await.unwrap() });
    store.blob.entered.notified().await;
    store
        .append(DOC, Bytes::from_static(b"later\n"))
        .await
        .unwrap();
    store.blob.resume.notify_one();
    assert_eq!(task.await.unwrap().body, expected);
    expected.extend_from_slice(b"later\n");
    assert_eq!(
        store.read(DOC).await.unwrap().body,
        expected,
        "the fold cannot lose a later insert"
    );
    assert_eq!(store.meta(DOC).await.unwrap().unwrap().append_seq, 0);
    assert_eq!(
        store.blob.list().await.unwrap().len(),
        1,
        "failed candidates and retired chains are reclaimed"
    );
}

#[tokio::test]
async fn folding_does_not_overwrite_a_later_insert() {
    fold_races_an_insert(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    fold_races_an_insert(EmbeddedSparqClient::in_memory().unwrap()).await;
}

#[derive(Clone, Copy)]
enum OverlappingInsert {
    None,
    BeforeFold,
    AfterFold,
}

async fn insert_races_a_fold<S: SparqClient + 'static>(index: S, overlap: OverlappingInsert) {
    const LATER: &[u8] = b"overlapping insert\n";
    const RACING: &[u8] = b"racing insert\n";
    let store = CompositeStore::new(index, PausingBlobs::default());
    store
        .write(DOC, Bytes::from_static(b"base\n"), "text/turtle")
        .await
        .unwrap();
    let threshold_insert = u64::from(matches!(overlap, OverlappingInsert::BeforeFold));
    for _ in 0..APPEND_FOLD_THRESHOLD - threshold_insert {
        store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    }
    let before = store.meta(DOC).await.unwrap().unwrap();
    let puts_before = store.blob.puts.load(std::sync::atomic::Ordering::Relaxed);

    store
        .blob
        .pause
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let appending = store.clone();
    let task = tokio::spawn(async move { appending.append(DOC, Bytes::from_static(RACING)).await });
    store.blob.entered.notified().await;
    if matches!(overlap, OverlappingInsert::BeforeFold) {
        store.append(DOC, Bytes::from_static(LATER)).await.unwrap();
    }
    let mut merged = store.read(DOC).await.unwrap().body.to_vec();
    let folded = store.meta(DOC).await.unwrap().unwrap();
    assert_ne!(folded.blob_key, before.blob_key);
    if matches!(overlap, OverlappingInsert::BeforeFold) {
        assert_ne!(folded.etag, before.etag);
        assert!(merged.ends_with(LATER));
    } else {
        assert_eq!(folded.etag, before.etag);
    }
    assert_eq!(folded.append_seq, 0);
    let post_fold_insert = u64::from(matches!(overlap, OverlappingInsert::AfterFold));
    if post_fold_insert != 0 {
        store.append(DOC, Bytes::from_static(LATER)).await.unwrap();
        merged.extend_from_slice(LATER);
        assert_eq!(store.meta(DOC).await.unwrap().unwrap().append_seq, 1);
    }

    store.blob.resume.notify_one();
    task.await.unwrap().unwrap();
    let after = store.read(DOC).await.unwrap();
    assert_eq!(after.meta.blob_key, folded.blob_key);
    assert_eq!(after.meta.append_seq, 1 + post_fold_insert);
    merged.extend_from_slice(RACING);
    assert_eq!(after.body, merged);
    assert_eq!(
        store.blob.puts.load(std::sync::atomic::Ordering::Relaxed) - puts_before,
        2 + (threshold_insert + post_fold_insert) as usize,
        "the retry reuses the pending insert blob"
    );
    assert_eq!(
        store.blob.list().await.unwrap().len(),
        2 + post_fold_insert as usize
    );
}

async fn check_fold_race(overlap: OverlappingInsert) {
    insert_races_a_fold(InMemorySparqClient::new(), overlap).await;
    #[cfg(feature = "embedded-sparq")]
    insert_races_a_fold(EmbeddedSparqClient::in_memory().unwrap(), overlap).await;
}

#[tokio::test]
async fn an_insert_retries_after_a_reader_folds_its_base() {
    check_fold_race(OverlappingInsert::None).await;
}

#[tokio::test]
async fn an_insert_retries_after_a_fold_that_included_another_insert() {
    check_fold_race(OverlappingInsert::BeforeFold).await;
}

#[tokio::test]
async fn an_insert_retries_after_another_insert_reaches_the_folded_base() {
    check_fold_race(OverlappingInsert::AfterFold).await;
}

async fn insert_races_a_restore<S: SparqClient + 'static>(index: S) {
    let store = CompositeStore::new(index, PausingBlobs::default());
    store
        .write(DOC, Bytes::from_static(b"base\n"), "text/turtle")
        .await
        .unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let before = store.read(DOC).await.unwrap();
    assert_eq!(before.meta.append_seq, 1);

    store
        .blob
        .pause
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let appending = store.clone();
    let task = tokio::spawn(async move {
        appending
            .append(DOC, Bytes::from_static(b"racing insert\n"))
            .await
    });
    store.blob.entered.notified().await;
    store.delete(DOC, None).await.unwrap();
    let restored = store
        .restore(DOC, None, before.body.clone(), &before.meta)
        .await
        .unwrap();
    assert_ne!(restored.blob_key, before.meta.blob_key);
    assert_eq!(restored.append_seq, 0);
    assert_eq!(restored.etag, before.meta.etag);
    assert_eq!(restored.last_modified, before.meta.last_modified);
    assert_eq!(restored.content_type, before.meta.content_type);

    store.blob.resume.notify_one();
    assert!(matches!(
        task.await.unwrap(),
        Err(ServerError::ResourceChanged)
    ));
    let after = store.read(DOC).await.unwrap();
    assert_eq!(after.meta, restored);
    assert_eq!(after.body, before.body);
    assert_eq!(store.blob.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_insert_does_not_follow_a_validator_preserving_restore() {
    insert_races_a_restore(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    insert_races_a_restore(EmbeddedSparqClient::in_memory().unwrap()).await;
}

async fn conditional_child_creation<S: SparqClient>(index: S) {
    let store = CompositeStore::new(index, InMemoryBlobStore::new());
    let parent = "https://pod.example/";
    let child = "https://pod.example/new";
    let body = Bytes::from_static(b"candidate");
    assert!(matches!(
        store
            .create_in_container_if_absent(parent, child, body.clone(), "text/turtle")
            .await,
        Err(ServerError::NotFound)
    ));
    assert!(store.blob.list().await.unwrap().is_empty());
    store
        .write(parent, Bytes::new(), "text/turtle")
        .await
        .unwrap();
    store
        .write(DOC, Bytes::from_static(b"existing"), "text/turtle")
        .await
        .unwrap();
    let existing = store.meta(DOC).await.unwrap();
    assert!(!store
        .create_in_container_if_absent(parent, DOC, body.clone(), "text/turtle")
        .await
        .unwrap());
    assert_eq!(store.meta(DOC).await.unwrap(), existing);
    assert_eq!(store.read(DOC).await.unwrap().body, "existing");
    assert!(store.list_children(parent).await.unwrap().is_empty());
    assert!(store
        .create_in_container_if_absent(parent, child, body.clone(), "text/turtle")
        .await
        .unwrap());
    assert_eq!(store.read(child).await.unwrap().body, body);
    assert_eq!(store.sparq.list_children(parent).await.unwrap(), [child]);
    assert_eq!(store.blob.list().await.unwrap().len(), 3);
}

#[tokio::test]
async fn conditional_child_creation_never_replaces_or_adopts_an_existing_record() {
    conditional_child_creation(InMemorySparqClient::new()).await;
    #[cfg(feature = "embedded-sparq")]
    conditional_child_creation(EmbeddedSparqClient::in_memory().unwrap()).await;
}

struct YieldingBlobs(InMemoryBlobStore);

#[async_trait::async_trait]
impl BlobStore for YieldingBlobs {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        tokio::task::yield_now().await;
        self.0.get(key).await
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.0.put(key, body).await
    }
    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        self.0.exists(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.0.delete(key).await
    }
    async fn list(&self) -> Result<Vec<blob::BlobEntry>, BlobError> {
        self.0.list().await
    }
    async fn delete_if_unchanged(&self, key: &str, generation: u64) -> Result<bool, BlobError> {
        self.0.delete_if_unchanged(key, generation).await
    }
}

#[tokio::test]
async fn insert_blob_fetches_overlap_in_bounded_batches() {
    let counters = counting::BackendCounters::new();
    let store = CompositeStore::with_body_cache(
        counting::CountingSparqClient::new(InMemorySparqClient::new(), counters.clone()),
        counting::CountingBlobStore::new(YieldingBlobs(InMemoryBlobStore::new()), counters.clone()),
        BodyCache::disabled(),
    );
    store
        .write(DOC, Bytes::from_static(b"old\n"), "text/turtle")
        .await
        .unwrap();
    let mut expected = String::from("old\n");
    for n in 0..17 {
        let insert = format!("insert {n}\n");
        expected.push_str(&insert);
        store.append(DOC, Bytes::from(insert)).await.unwrap();
    }
    let scope = counters.measure();
    assert_eq!(store.read(DOC).await.unwrap().body, expected);
    let counts = scope.delta();
    assert!(
        counts.max_in_flight > 1,
        "insert fetches must overlap: {counts:?}"
    );
    assert!(
        counts.max_in_flight <= 16,
        "the fetch fan-out must stay bounded: {counts:?}"
    );
}

#[tokio::test]
async fn a_quota_refused_fold_still_serves_the_complete_snapshot() {
    let insert_count = APPEND_FOLD_THRESHOLD as usize;
    let store = CompositeStore::in_memory_with_limits(InMemoryStoreLimits::new(
        b"old\n".len() + insert_count * INSERT.len(),
        insert_count + 2,
    ));
    store
        .write(DOC, Bytes::from_static(b"old\n"), "text/turtle")
        .await
        .unwrap();
    let mut expected = b"old\n".to_vec();
    for _ in 0..insert_count {
        store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
        expected.extend_from_slice(INSERT);
    }
    let before = store.meta(DOC).await.unwrap();
    assert_eq!(store.read(DOC).await.unwrap().body, expected);
    assert_eq!(
        store.meta(DOC).await.unwrap(),
        before,
        "quota can defer maintenance"
    );
    assert!(
        store.blob.exists(&before.unwrap().blob_key).await.unwrap(),
        "a refused fold must retain the original base bytes"
    );
}

struct YieldingIndex(InMemorySparqClient);

#[async_trait::async_trait]
impl SparqClient for YieldingIndex {
    fn lifecycle(&self) -> Arc<Lifecycle> {
        self.0.lifecycle()
    }
    async fn get_meta(&self, iri: &str) -> Result<ResourceMeta, SparqError> {
        tokio::task::yield_now().await;
        self.0.get_meta(iri).await
    }
    async fn put_meta(&self, iri: &str, meta: ResourceMeta) -> Result<(), SparqError> {
        self.0.put_meta(iri, meta).await
    }
    async fn publish_append(&self, iri: &str, key: &str, blob_key: &str) -> Result<(), SparqError> {
        self.0.publish_append(iri, key, blob_key).await
    }
    async fn exists(&self, iri: &str) -> Result<bool, SparqError> {
        self.0.exists(iri).await
    }
    async fn begin_reclaim_with_appends(&self, key: &str) -> Result<(bool, bool), SparqError> {
        self.0.begin_reclaim_with_appends(key).await
    }
    async fn end_reclaim(&self, key: &str) -> Result<(), SparqError> {
        self.0.end_reclaim(key).await
    }
    async fn delete_meta(&self, iri: &str) -> Result<(), SparqError> {
        self.0.delete_meta(iri).await
    }
    async fn delete_meta_if_empty(
        &self,
        iri: &str,
        parent: Option<&str>,
    ) -> Result<DeleteOutcome, SparqError> {
        self.0.delete_meta_if_empty(iri, parent).await
    }
    async fn create_child(
        &self,
        container: &str,
        child: &str,
        meta: ResourceMeta,
    ) -> Result<(), SparqError> {
        self.0.create_child(container, child, meta).await
    }
    async fn remove_child(&self, container: &str, child: &str) -> Result<(), SparqError> {
        self.0.remove_child(container, child).await
    }
    async fn list_children(&self, container: &str) -> Result<Vec<String>, SparqError> {
        self.0.list_children(container).await
    }
    async fn referenced_blob_keys(&self) -> Result<std::collections::HashSet<String>, SparqError> {
        self.0.referenced_blob_keys().await
    }
}

#[tokio::test]
async fn a_failed_fold_is_deferred_for_the_same_snapshot() {
    let counters = counting::BackendCounters::new();
    let store = CompositeStore::with_body_cache(
        YieldingIndex(InMemorySparqClient::new()),
        counting::CountingBlobStore::new(InMemoryBlobStore::new(), counters.clone()),
        BodyCache::disabled(),
    );
    store
        .write(DOC, Bytes::from_static(b"base\n"), "text/turtle")
        .await
        .unwrap();
    let mut expected = b"base\n".to_vec();
    for _ in 0..33 {
        store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
        expected.extend_from_slice(INSERT);
    }
    let before = store.meta(DOC).await.unwrap().unwrap();
    let scope = counters.measure();
    assert_eq!(store.read(DOC).await.unwrap().body, expected);
    assert_eq!(scope.delta().blob_puts, 1);
    assert_eq!(scope.delta().blob_others, 1);
    assert_eq!(store.meta(DOC).await.unwrap().unwrap(), before);

    let clone = store.clone();
    let scope = counters.measure();
    assert_eq!(clone.read(DOC).await.unwrap().body, expected);
    assert_eq!(
        scope.delta().blob_puts,
        0,
        "a repeat read skips the failed fold"
    );
    assert_eq!(scope.delta().blob_others, 0);

    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    expected.extend_from_slice(INSERT);
    let scope = counters.measure();
    assert_eq!(store.read(DOC).await.unwrap().body, expected);
    assert_eq!(
        scope.delta().blob_puts,
        1,
        "a fresh snapshot can fold immediately"
    );

    for failure in store.failed_folds.lock().unwrap().iter_mut() {
        failure.at -= FOLD_RETRY_DELAY;
    }
    let scope = counters.measure();
    assert_eq!(store.read(DOC).await.unwrap().body, expected);
    assert_eq!(
        scope.delta().blob_puts,
        1,
        "an expired failure can be retried"
    );
}

#[tokio::test]
async fn insert_metadata_fetches_overlap_in_bounded_batches() {
    let counters = counting::BackendCounters::new();
    let store = CompositeStore::with_body_cache(
        counting::CountingSparqClient::new(
            YieldingIndex(InMemorySparqClient::new()),
            counters.clone(),
        ),
        InMemoryBlobStore::new(),
        BodyCache::disabled(),
    );
    store
        .write(DOC, Bytes::from_static(b"base\n"), "text/turtle")
        .await
        .unwrap();
    let mut expected = String::from("base\n");
    for n in 0..17 {
        let insert = format!("insert {n}\n");
        expected.push_str(&insert);
        store.append(DOC, Bytes::from(insert)).await.unwrap();
    }
    let scope = counters.measure();
    assert_eq!(store.read(DOC).await.unwrap().body, expected);
    let counts = scope.delta();
    assert!(
        counts.max_in_flight > 1,
        "metadata fetches must overlap: {counts:?}"
    );
    assert!(
        counts.max_in_flight <= 16,
        "metadata fan-out must stay bounded: {counts:?}"
    );
}
