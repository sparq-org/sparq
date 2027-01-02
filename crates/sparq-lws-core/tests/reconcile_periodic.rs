// sq-5ruwm: mutation-witnessed boot wiring for the opt-in periodic reconciler.

#[path = "../src/reconcile_runtime.rs"]
mod reconcile_runtime;

use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use reconcile_runtime::{
    reconcile_interval_from_env, spawn_periodic_if_configured, SharedStore,
    ENV_RECONCILE_INTERVAL_SECS,
};
use sparq_lws_core::store::{
    BlobEntry, BlobError, BlobStore, InMemorySparqClient, ResourceMeta, SparqClient, DEFAULT_GRACE,
};

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn shared_embedded_delete_is_one_atomic_job_and_returns_the_overwritten_key() {
    use sparq_lws_core::store::embedded::EmbeddedSparqClient;

    let client = EmbeddedSparqClient::in_memory().unwrap();
    let shared = SharedStore::new(client.clone());
    let parent = "https://pod.example/c/";
    let child = "https://pod.example/c/item";
    let meta = |key: &str| ResourceMeta {
        content_type: "text/plain".into(),
        blob_key: key.into(),
        etag: format!("\"{key}\""),
        last_modified: None,
        append_seq: 0,
    };
    shared.put_meta(parent, meta("parent")).await.unwrap();
    shared
        .create_child(parent, child, meta("old"))
        .await
        .unwrap();
    shared.replace_meta(child, meta("latest")).await.unwrap();
    assert_eq!(shared.list_children(parent).await.unwrap(), [child]);
    let before = client.engine_round_trips();
    assert_eq!(
        shared.delete_resource(child, Some(parent)).await.unwrap(),
        Some("latest".into())
    );
    assert_eq!(
        client.engine_round_trips() - before,
        1,
        "one indivisible actor job"
    );
    assert!(matches!(
        shared.get_meta(child).await,
        Err(sparq_lws_core::store::SparqError::NotFound)
    ));
    assert!(shared.list_children(parent).await.unwrap().is_empty());
}

/// The store deletes the bytes of the record that a write replaced, so it has to learn of it.
#[tokio::test]
async fn a_shared_index_returns_the_record_that_a_child_replaced() {
    let shared = SharedStore::new(InMemorySparqClient::new());
    let (parent, child) = ("https://pod.example/c/", "https://pod.example/c/item");
    let meta = |key: &str| ResourceMeta {
        content_type: "text/plain".into(),
        blob_key: key.into(),
        etag: format!("\"{key}\""),
        last_modified: None,
        append_seq: 0,
    };
    shared.put_meta(parent, meta("parent")).await.unwrap();
    let mut replaced = Vec::new();
    for key in ["old", "new"] {
        let previous = shared.replace_child(parent, child, meta(key)).await;
        replaced.push(previous.unwrap().map(|record| record.blob_key));
    }
    assert_eq!(replaced, [None, Some("old".into())]);
}

#[derive(Clone)]
struct TestBlob {
    body: Bytes,
    last_modified: Option<SystemTime>,
    generation: u64,
}

#[derive(Default)]
struct TestBlobState {
    entries: HashMap<String, TestBlob>,
    next_generation: u64,
}

/// A deterministic blob seam that can represent the backend's fail-closed `last_modified = None`
/// case. Its compare-and-delete holds one mutex across the comparison and removal, matching the
/// atomicity contract the production reconciler requires. Only streaming enumeration is supported,
/// so the periodic path must preserve the backend's stream override through its shared handle.
#[derive(Default)]
struct TestBlobStore {
    state: Mutex<TestBlobState>,
}

impl TestBlobStore {
    fn insert(&self, key: &str, last_modified: Option<SystemTime>) {
        let mut state = self.state.lock().expect("test blob mutex poisoned");
        state.next_generation += 1;
        let generation = state.next_generation;
        state.entries.insert(
            key.to_string(),
            TestBlob {
                body: Bytes::from_static(b"test"),
                last_modified,
                generation,
            },
        );
    }
}

#[async_trait]
impl BlobStore for TestBlobStore {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        self.state
            .lock()
            .map_err(|_| BlobError::Backend("poisoned".into()))?
            .entries
            .get(key)
            .map(|entry| entry.body.clone())
            .ok_or(BlobError::NotFound)
    }

    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| BlobError::Backend("poisoned".into()))?;
        state.next_generation += 1;
        let generation = state.next_generation;
        state.entries.insert(
            key.to_string(),
            TestBlob {
                body,
                last_modified: Some(SystemTime::now()),
                generation,
            },
        );
        Ok(())
    }

    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        Ok(self
            .state
            .lock()
            .map_err(|_| BlobError::Backend("poisoned".into()))?
            .entries
            .contains_key(key))
    }

    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        self.state
            .lock()
            .map_err(|_| BlobError::Backend("poisoned".into()))?
            .entries
            .remove(key);
        Ok(())
    }

    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        Err(BlobError::Backend("snapshot enumeration unsupported".into()))
    }

    async fn list_stream(
        &self,
    ) -> Result<futures_util::stream::BoxStream<'_, Result<BlobEntry, BlobError>>, BlobError> {
        use futures_util::StreamExt;
        let entries: Vec<_> = self
            .state
            .lock()
            .map_err(|_| BlobError::Backend("poisoned".into()))?
            .entries
            .iter()
            .map(|(key, entry)| BlobEntry {
                key: key.clone(),
                last_modified: entry.last_modified,
                generation: Some(entry.generation),
            })
            .collect();
        Ok(futures_util::stream::iter(entries.into_iter().map(Ok)).boxed())
    }

    async fn stat(&self, key: &str) -> Result<Option<BlobEntry>, BlobError> {
        Ok(self
            .state
            .lock()
            .map_err(|_| BlobError::Backend("poisoned".into()))?
            .entries
            .get(key)
            .map(|entry| BlobEntry {
                key: key.to_string(),
                last_modified: entry.last_modified,
                generation: Some(entry.generation),
            }))
    }

    async fn delete_if_unchanged(
        &self,
        key: &str,
        expected_generation: u64,
    ) -> Result<bool, BlobError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| BlobError::Backend("poisoned".into()))?;
        let matches = state
            .entries
            .get(key)
            .is_some_and(|entry| entry.generation == expected_generation);
        if matches {
            state.entries.remove(key);
        }
        Ok(matches)
    }
}

struct EnvRestore {
    previous: Option<OsString>,
}

impl EnvRestore {
    fn capture() -> Self {
        Self {
            previous: std::env::var_os(ENV_RECONCILE_INTERVAL_SECS),
        }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var(ENV_RECONCILE_INTERVAL_SECS, value),
            None => std::env::remove_var(ENV_RECONCILE_INTERVAL_SECS),
        }
    }
}

async fn wait_until_deleted(blob: &SharedStore<TestBlobStore>, key: &str) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while blob.exists(key).await.expect("probe test blob") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("periodic reconciler did not reclaim the old orphan");
}

#[tokio::test]
async fn runtime_flag_controls_periodic_sweep_without_weakening_delete_safety() {
    let _env_restore = EnvRestore::capture();
    let old = SystemTime::now() - DEFAULT_GRACE - Duration::from_secs(60);

    for invalid in ["", "0", "not-a-number"] {
        std::env::set_var(ENV_RECONCILE_INTERVAL_SECS, invalid);
        assert!(
            reconcile_interval_from_env().is_err(),
            "invalid configured interval {invalid:?} must fail boot"
        );
    }

    // Flag ON: one delayed tick must invoke the existing pure sweep with its DEFAULT (one-hour)
    // grace. The old orphan is the only deletable entry; referenced, young, and undated entries are
    // mutation witnesses for all three fail-closed retention paths.
    std::env::set_var(ENV_RECONCILE_INTERVAL_SECS, "1");
    let interval = reconcile_interval_from_env()
        .expect("valid periodic reconciler configuration")
        .expect("a present flag must select the shared boot path");
    assert_eq!(interval, Duration::from_secs(1));
    let sparq = SharedStore::new(InMemorySparqClient::new());
    let blob = SharedStore::new(TestBlobStore::default());
    blob.as_ref().insert("old-orphan", Some(old));
    blob.as_ref()
        .insert("young-write-in-progress", Some(SystemTime::now()));
    blob.as_ref().insert("undated-orphan", None);
    blob.as_ref().insert("referenced-live", Some(old));
    assert!(
        blob.list().await.is_err(),
        "this backend requires streaming enumeration"
    );
    sparq
        .put_meta(
            "https://pod.example/live",
            ResourceMeta {
                content_type: "text/turtle".into(),
                blob_key: "referenced-live".into(),
                etag: "\"live\"".into(),
                last_modified: Some(SystemTime::now()),
                append_seq: 0,
            },
        )
        .await
        .expect("index live blob");

    let task = spawn_periodic_if_configured(sparq.clone(), blob.clone(), Some(interval))
        .expect("set interval must spawn exactly one task");
    wait_until_deleted(&blob, "old-orphan").await;
    assert!(
        blob.exists("young-write-in-progress").await.unwrap(),
        "the unchanged grace period must retain a too-young orphan"
    );
    assert!(
        blob.exists("undated-orphan").await.unwrap(),
        "an undated blob must remain fail-closed"
    );
    assert!(
        blob.exists("referenced-live").await.unwrap(),
        "the authoritative referenced-key snapshot must retain live bytes"
    );
    task.abort();
    let _ = task.await;

    // Flag OFF: the helper returns no handle and even an old orphan remains untouched. Removing the
    // opt-in check (or spawning unconditionally) makes this assertion fail.
    std::env::remove_var(ENV_RECONCILE_INTERVAL_SECS);
    let interval = reconcile_interval_from_env().expect("unset interval is valid");
    assert_eq!(interval, None, "an absent flag must select the direct path");
    let off_sparq = SharedStore::new(InMemorySparqClient::new());
    let off_blob = SharedStore::new(TestBlobStore::default());
    off_blob.as_ref().insert("off-old-orphan", Some(old));
    assert!(
        spawn_periodic_if_configured(off_sparq, off_blob.clone(), interval).is_none(),
        "flag OFF must not spawn a reconciler task"
    );
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    assert!(
        off_blob.exists("off-old-orphan").await.unwrap(),
        "with no task, an old orphan must remain untouched beyond an enabled tick interval"
    );
}

#[cfg(feature = "crypt")]
#[tokio::test]
async fn shared_blob_adapter_preserves_scoped_encryption_writes_and_subtree_moves() {
    use sparq_lws_core::store::{
        blob_crypt::{CryptOptions, CryptScheme, EncryptingBlobStore},
        CompositeStore, Store,
    };
    use sparq_lws_crypt::LocalKeyProvider;
    use std::{fs::OpenOptions, io::Write, sync::Arc};

    let mut id = [0; 16];
    getrandom::getrandom(&mut id).unwrap();
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let path = std::env::temp_dir().join(format!("lane-3-shared-kek-{id}"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&path).unwrap().write_all(&[0x51; 32]).unwrap();
    let provider = LocalKeyProvider::from_file(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let index = SharedStore::new(InMemorySparqClient::new());
    let raw = SharedStore::new(TestBlobStore::default());
    let encrypted = EncryptingBlobStore::new(
        raw.clone(),
        provider,
        Arc::new(index.clone()),
        CryptScheme::Solid,
        CryptOptions::default(),
    )
    .await
    .unwrap();
    let encrypted = SharedStore::new(encrypted);
    shared_subtree(index.clone(), encrypted.clone()).await;
    let store = CompositeStore::with_body_cache(
        index.clone(),
        encrypted,
        sparq_lws_core::store::BodyCache::disabled(),
    );
    let iri = "https://pod.example/alice/shared";
    let body = Bytes::from_static(b"a scoped shared resource");
    let meta = store.write(iri, body.clone(), "text/plain").await.unwrap();
    assert!(raw.get(&meta.blob_key).await.unwrap().starts_with(b"SQLB"));
    assert_eq!(store.read(iri).await.unwrap().body, body);
    let other = "https://pod.example/bob/shared";
    index.replace_meta(other, meta).await.unwrap();
    assert!(
        matches!(store.read(other).await, Err(sparq_lws_core::error::ServerError::Storage(e)) if e.contains("data-key pod"))
    );
}

async fn shared_subtree<S: SparqClient + 'static, B: BlobStore + 'static>(
    index: SharedStore<S>,
    blob: SharedStore<B>,
) {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use sparq_lws_core::{
        lws::{self, LwsConfig, LWS_JSON},
        store::{history::HistoryConfig, CompositeStore, Store},
    };
    use tower::ServiceExt;

    let mut cfg = LwsConfig::new("https://pod.example");
    cfg.open = true;
    let root = cfg.storage();
    let folder = format!("{root}tree/");
    let leaf = format!("{folder}note");
    let store = CompositeStore::with_body_cache(
        index,
        blob.clone(),
        sparq_lws_core::store::BodyCache::disabled(),
    )
    .with_history(HistoryConfig {
        trash: true,
        ..Default::default()
    })
    .unwrap();
    let app = lws::router(store.clone(), cfg).await.unwrap();
    store
        .create_in_container(&root, &folder, Bytes::new(), LWS_JSON)
        .await
        .unwrap();
    let key = store
        .create_in_container(&folder, &leaf, "kept".into(), "text/plain")
        .await
        .unwrap()
        .blob_key;
    let send = |method: &str, path: &str, body: String| {
        app.clone().oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("depth", "infinity")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
    };
    for restore in [true, false] {
        let response = send("DELETE", "/tree/", String::new()).await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(!store.exists(&leaf).await.unwrap());
        let member = store.trash_entries().await.unwrap().remove(0).member;
        assert_eq!(
            store.read(&format!("{member}note")).await.unwrap().body,
            "kept"
        );
        let id = member
            .strip_prefix(sparq_lws_core::store::history::TRASH)
            .unwrap();
        let url = format!("{root}.lws/trash/{id}");
        if restore {
            let body = serde_json::json!({"restore": url}).to_string();
            let response = send("POST", "/.lws/trash/", body).await.unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
            assert_eq!(store.read(&leaf).await.unwrap().body, "kept");
        } else {
            let path = url.strip_prefix("https://pod.example").unwrap();
            let response = send("DELETE", path, String::new()).await.unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
            assert!(!blob.exists(&key).await.unwrap());
        }
        assert!(store.trash_entries().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn shared_subtree_memory() {
    shared_subtree(
        SharedStore::new(InMemorySparqClient::new()),
        SharedStore::new(TestBlobStore::default()),
    )
    .await;
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn shared_subtree_embedded() {
    shared_subtree(
        SharedStore::new(sparq_lws_core::store::EmbeddedSparqClient::in_memory().unwrap()),
        SharedStore::new(TestBlobStore::default()),
    )
    .await;
}
