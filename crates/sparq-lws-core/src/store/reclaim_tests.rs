//! §6.8 (15). Tokio's paused clock drives the real worker.
use crate::{drain::Drain, store::*};
use bytes::Bytes;
use std::{collections::BTreeSet, time::Duration};
use tokio::time::advance;

const DELAY: Duration = Duration::from_secs(60);
const DOC: &str = "https://pod.example/doc";
const ROOT: &str = "https://pod.example/";
const INSERT: Bytes = Bytes::from_static(b"<urn:x> <urn:p> <urn:y> .\n");
const SWEEP: ReconcileOptions = ReconcileOptions {
    grace: Duration::ZERO,
    dry_run: false,
};

fn start<S: SparqClient + 'static, B: BlobStore + 'static>(store: &CompositeStore<S, B>) -> Drain {
    let drain = Drain::new(None).unwrap();
    store.delay_reclaims(DELAY, drain.clone()).unwrap();
    drain.ready(|| None);
    drain
}

async fn keys<B: BlobStore>(blob: &B) -> BTreeSet<String> {
    blob.list()
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.key)
        .collect()
}

async fn wait_empty<S: SparqClient>(index: &S) {
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while !index.reclaiming().await.unwrap().is_empty() {
        assert!(std::time::Instant::now() < until, "queue never emptied");
        tokio::task::yield_now().await;
    }
}

async fn almost_due() {
    advance(DELAY - Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
}

#[tokio::test(start_paused = true)]
async fn reclaim_waits_from_commit_even_if_a_sweep_finds_old_bytes() {
    let counters = BackendCounters::new();
    let store = CompositeStore::new(
        CountingSparqClient::new(InMemorySparqClient::new(), counters.clone()),
        InMemoryBlobStore::new(),
    );
    let _drain = start(&store);
    let old = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    // Pause at the marker, after the write that dropped the reference.
    let (entered, resume) = counters.pause_next("index.begin_reclaim", &old.blob_key);
    let writer = store.clone();
    let deleting = tokio::spawn(async move { writer.delete(DOC, None).await.unwrap() });
    entered.await.unwrap();
    advance(DELAY * 3).await;
    assert!(store.sparq.reclaiming().await.unwrap().is_empty());
    assert!(store.blob.exists(&old.blob_key).await.unwrap());
    resume.send(()).unwrap();
    deleting.await.unwrap();
    assert_eq!(
        store.sparq.reclaiming().await.unwrap(),
        std::slice::from_ref(&old.blob_key)
    );
    almost_due().await;
    let report = reconcile_orphans(&*store.sparq, &*store.blob, &SWEEP)
        .await
        .unwrap();
    assert_eq!((report.deleted, report.queued), (0, 1));
    assert!(
        store.blob.exists(&old.blob_key).await.unwrap(),
        "deleted before the marker's delay"
    );
    advance(Duration::from_secs(2)).await;
    wait_empty(&*store.sparq).await;
    assert!(!store.blob.exists(&old.blob_key).await.unwrap());
}

#[tokio::test(start_paused = true)]
async fn failed_writes_folds_holds_children_and_containers_share_the_delay() {
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let _drain = start(&store);
    let root = store
        .write(ROOT, Bytes::new(), "text/turtle")
        .await
        .unwrap();
    let base = store
        .create_in_container(ROOT, DOC, INSERT, "text/turtle")
        .await
        .unwrap();
    for _ in 0..APPEND_FOLD_THRESHOLD {
        store.append(DOC, INSERT).await.unwrap();
    }
    let before_fold = keys(&*store.blob).await;
    assert_eq!(before_fold.len(), APPEND_FOLD_THRESHOLD as usize + 2);
    store.read(DOC).await.unwrap();
    let folded = store.meta(DOC).await.unwrap().unwrap();
    assert_ne!(folded.blob_key, base.blob_key);
    assert!(!store
        .create_in_container_if_absent(ROOT, DOC, INSERT, "text/turtle")
        .await
        .unwrap());
    let replaced = store
        .create_in_container(ROOT, DOC, INSERT, "text/turtle")
        .await
        .unwrap();
    let held = store.hold(DOC, "urn:holding").await.unwrap().unwrap();
    assert_eq!(held.blob_key, replaced.blob_key);
    let latest = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    assert!(!store
        .sparq
        .reclaiming()
        .await
        .unwrap()
        .contains(&held.blob_key));
    store.release(&held, "urn:holding").await.unwrap();
    let holds = store.meta(HELD_CONTAINER).await.unwrap().unwrap();
    store.delete(HELD_CONTAINER, None).await.unwrap();
    store.delete(DOC, Some(ROOT)).await.unwrap();
    store.delete_container_if_empty(ROOT, None).await.unwrap();
    assert!(store
        .create_in_container(ROOT, DOC, INSERT, "text/turtle")
        .await
        .is_err());

    let marked: BTreeSet<_> = store
        .sparq
        .reclaiming()
        .await
        .unwrap()
        .into_iter()
        .collect();
    let expected = BTreeSet::from([
        root.blob_key,
        base.blob_key,
        folded.blob_key,
        held.blob_key,
        holds.blob_key,
        latest.blob_key,
    ]);
    assert!(expected.is_subset(&marked));
    assert_eq!(marked.len(), expected.len() + 2, "both failed creates");
    almost_due().await;
    assert_eq!(
        keys(&*store.blob).await,
        before_fold.union(&marked).cloned().collect()
    );
    advance(Duration::from_secs(2)).await;
    wait_empty(&*store.sparq).await;
    assert!(keys(&*store.blob).await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn history_pruning_expiry_and_reconciliation_wait_and_preserve_cas() {
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new())
        .with_history(history::HistoryConfig {
            versions: true,
            versions_max: 1,
            versions_retention: Duration::from_secs(10),
            ..Default::default()
        })
        .unwrap();
    let _drain = start(&store);
    let pruned = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    let expired = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    let live = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    assert_eq!(
        store
            .sweep_history(crate::clock::now() + DELAY, 10)
            .await
            .unwrap(),
        1
    );
    for key in ["orphan", "recreated"] {
        store
            .blob
            .put_with_time(key, INSERT, std::time::UNIX_EPOCH)
            .unwrap();
    }
    let report = reconcile_orphans(&*store.sparq, &*store.blob, &SWEEP)
        .await
        .unwrap();
    assert_eq!((report.queued, report.deleted), (4, 0));
    store
        .blob
        .put_with_time(
            "recreated",
            Bytes::from_static(b"again"),
            std::time::UNIX_EPOCH,
        )
        .unwrap();
    almost_due().await;
    let expected = BTreeSet::from([
        pruned.blob_key,
        expired.blob_key,
        "orphan".into(),
        "recreated".into(),
    ]);
    assert_eq!(
        store
            .sparq
            .reclaiming()
            .await
            .unwrap()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        expected
    );
    assert_eq!(
        keys(&*store.blob).await,
        expected
            .union(&BTreeSet::from([live.blob_key.clone()]))
            .cloned()
            .collect()
    );
    advance(Duration::from_secs(2)).await;
    wait_empty(&*store.sparq).await;
    assert_eq!(
        keys(&*store.blob).await,
        BTreeSet::from([live.blob_key, "recreated".into()])
    );
    assert_eq!(store.blob.get("recreated").await.unwrap(), "again");
}

#[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
#[tokio::test(start_paused = true)]
async fn drain_and_restart_reset_the_delay_and_keep_snapshot_inserts() {
    use super::super::blob_fs::FsBlobStore;
    // Do not let Tokio auto-advance while the actor or filesystem works.
    let clock_guard = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    std::fs::write(data.join("format.json"), "{}").unwrap();
    let blobs = FsBlobStore::open(data.join("blobs")).unwrap();
    let open = || {
        CompositeStore::new(
            EmbeddedSparqClient::open_data_dir(data).unwrap(),
            blobs.clone(),
        )
    };
    let store = open();
    let drain = start(&store);
    let old = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    store.append(DOC, INSERT).await.unwrap();
    let pinned = keys(&blobs).await;
    assert_eq!(pinned.len(), 2);
    store.sparq.snapshot().await.unwrap();
    store.append(DOC, INSERT).await.unwrap();
    // Simulate a stop just before the first reclaim. The sweep must delay even
    // the insert cleanup of a pinned base.
    store.sparq.delete_resource(DOC, None).await.unwrap();
    reconcile_orphans(&*store.sparq, &blobs, &SWEEP)
        .await
        .unwrap();
    let removed = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    store.delete(DOC, None).await.unwrap();
    let all = keys(&blobs).await;
    assert_eq!(all.len(), 4);
    almost_due().await;
    assert_eq!(keys(&blobs).await, all);
    drain.begin(true);
    advance(DELAY * 2).await;
    tokio::task::yield_now().await;
    assert_eq!(keys(&blobs).await, all);
    drop(store);
    let restored = open();
    let _drain = start(&restored);
    restored.finish_reclaims().await.unwrap();
    almost_due().await;
    assert_eq!(keys(&blobs).await, all);
    assert_eq!(
        restored
            .sparq
            .reclaiming()
            .await
            .unwrap()
            .into_iter()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([old.blob_key.clone(), removed.blob_key])
    );
    advance(Duration::from_secs(2)).await;
    wait_empty(&*restored.sparq).await;
    assert_eq!(keys(&blobs).await, pinned);
    assert!(!restored
        .sparq
        .exists(&append_dir(&old.blob_key))
        .await
        .unwrap());
    clock_guard.abort();
}

#[tokio::test(start_paused = true)]
async fn a_stalled_delete_keeps_its_marker_and_gives_the_next_key_a_turn() {
    let counters = BackendCounters::new();
    let store = CompositeStore::new(
        InMemorySparqClient::new(),
        CountingBlobStore::new(InMemoryBlobStore::new(), counters.clone()),
    );
    let drain = start(&store);
    assert!(store.delay_reclaims(DELAY, drain.clone()).is_err());
    let first = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    let (entered, _stalled) = counters.pause_next("blob.delete", &first.blob_key);
    let second = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    store.delete(DOC, None).await.unwrap();
    advance(DELAY).await;
    entered.await.unwrap();
    advance(STORE_CALL_TIMEOUT + Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        store.sparq.reclaiming().await.unwrap(),
        std::slice::from_ref(&first.blob_key)
    );
    assert!(store.blob.exists(&first.blob_key).await.unwrap());
    assert!(!store.blob.exists(&second.blob_key).await.unwrap());
    advance(DELAY + Duration::from_secs(1)).await;
    wait_empty(&*store.sparq).await;
    assert!(!store.blob.exists(&first.blob_key).await.unwrap());
}

#[tokio::test(start_paused = true)]
async fn zero_delay_finishes_inline_and_a_live_key_cannot_be_claimed() {
    let store = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new());
    let drain = Drain::new(None).unwrap();
    assert!(store.delay_reclaims(Duration::MAX, drain.clone()).is_err());
    store.delay_reclaims(Duration::ZERO, drain).unwrap();
    let old = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    store.reclaim_blob(&old.blob_key).await;
    assert!(store.blob.exists(&old.blob_key).await.unwrap());
    assert!(store.sparq.reclaiming().await.unwrap().is_empty());
    store.delete(DOC, None).await.unwrap();
    assert!(!store.blob.exists(&old.blob_key).await.unwrap());
    assert!(store.sparq.reclaiming().await.unwrap().is_empty());
}

/// Answers a deletion on a condition with "changed", and can refuse every other one.
#[derive(Default)]
struct Unwilling {
    inner: InMemoryBlobStore,
    refuses: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl BlobStore for Unwilling {
    async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        self.inner.get(key).await
    }
    async fn put(&self, key: &str, body: Bytes) -> Result<(), BlobError> {
        self.inner.put(key, body).await
    }
    async fn exists(&self, key: &str) -> Result<bool, BlobError> {
        Ok(key != "lost" && self.inner.exists(key).await?)
    }
    async fn delete(&self, key: &str) -> Result<(), BlobError> {
        if self.refuses.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(BlobError::Backend("refused".into()));
        }
        self.inner.delete(key).await
    }
    async fn list(&self) -> Result<Vec<BlobEntry>, BlobError> {
        self.inner.list().await
    }
    async fn stat(&self, key: &str) -> Result<Option<BlobEntry>, BlobError> {
        self.inner.stat(key).await
    }
    async fn delete_if_unchanged(&self, _: &str, _: u64) -> Result<bool, BlobError> {
        Ok(false)
    }
}

#[tokio::test]
async fn the_inserts_of_replaced_bytes_stay_and_those_of_lost_bytes_go() {
    for (base, kept) in [("replaced", true), ("lost", false)] {
        let (index, blobs) = (InMemorySparqClient::new(), Unwilling::default());
        let dir = append_dir(base);
        let insert = format!("{dir}1");
        let record = |key: &str| ResourceMeta {
            content_type: "text/turtle".into(),
            blob_key: key.into(),
            etag: "\"e\"".into(),
            last_modified: None,
            append_seq: 0,
        };
        index.put_meta(&dir, record("")).await.unwrap();
        index
            .create_child(&dir, &insert, record("insert"))
            .await
            .unwrap();
        for key in [base, "insert"] {
            blobs
                .inner
                .put_with_time(key, INSERT, std::time::UNIX_EPOCH)
                .unwrap();
        }
        let report = reconcile_orphans(&index, &blobs, &SWEEP).await.unwrap();
        assert_eq!((report.deleted, report.delete_errors), (0, 0), "{base}");
        assert_eq!(report.skipped_revalidated, 1, "{base}");
        assert_eq!(blobs.exists("insert").await.unwrap(), kept, "{base}");
        assert_eq!(index.exists(&dir).await.unwrap(), kept, "{base}");
        assert!(index.reclaiming().await.unwrap().is_empty(), "{base}");
    }
}

#[cfg(feature = "embedded-sparq")]
#[tokio::test]
async fn a_sweep_removes_old_inserts_after_a_snapshot_but_not_in_a_dry_run() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("format.json"), "{}").unwrap();
    let store = CompositeStore::new(
        EmbeddedSparqClient::open_data_dir(temp.path()).unwrap(),
        Unwilling::default(),
    );
    let base = store.write(DOC, INSERT, "text/turtle").await.unwrap();
    store.sparq.snapshot().await.unwrap();
    store.append(DOC, INSERT).await.unwrap();
    // The process stopped after the document had gone, before its bytes were claimed.
    store.sparq.delete_resource(DOC, None).await.unwrap();
    let dir = append_dir(&base.blob_key);
    let sweep = |grace, dry_run| {
        let store = store.clone();
        async move {
            reconcile_orphans(
                &*store.sparq,
                &*store.blob,
                &ReconcileOptions { grace, dry_run },
            )
            .await
            .unwrap()
        }
    };
    for (grace, dry_run) in [(Duration::ZERO, true), (Duration::from_secs(3600), false)] {
        let report = sweep(grace, dry_run).await;
        assert_eq!((report.scanned, report.referenced), (2, 2), "{report:?}");
        assert!(store.sparq.exists(&dir).await.unwrap(), "{report:?}");
    }
    let refuses = |on| {
        let refuses = &store.blob.refuses;
        refuses.store(on, std::sync::atomic::Ordering::SeqCst);
    };
    refuses(true);
    let report = sweep(Duration::ZERO, false).await;
    assert_eq!(
        (report.referenced, report.orphaned, report.delete_errors),
        (1, 1, 1),
        "{report:?}"
    );
    refuses(false);
    let report = sweep(Duration::ZERO, false).await;
    assert_eq!(report.delete_errors, 0, "{report:?}");
    assert!(!store.sparq.exists(&dir).await.unwrap());
    // The snapshot still names the document's bytes, not the later insert.
    assert_eq!(keys(&*store.blob).await, BTreeSet::from([base.blob_key]));
}
