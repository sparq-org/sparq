use super::{fs, EmbeddedSparqClient, Graph, Path, Snapshots, SparqError};
use crate::store::{blob_fs::FsBlobStore, *};
use bytes::Bytes;

const DOC: &str = "https://pod.example/doc";
const HOLDER: &str = "urn:holder";

const INSERT: &[u8] = b"<urn:s> <urn:p> <urn:o> .\n";
const SWEEP_NOW: ReconcileOptions = ReconcileOptions {
    grace: std::time::Duration::ZERO,
    dry_run: false,
};

async fn wait_for_pause(entered: tokio::sync::oneshot::Receiver<()>) {
    tokio::time::timeout(STORE_CALL_TIMEOUT, entered)
        .await
        .expect("operation missed the expected pause")
        .unwrap();
}

/// Wait until another job has been queued on the actor since `before`.
async fn wait_for_job(index: &EmbeddedSparqClient, before: u64) {
    tokio::time::timeout(STORE_CALL_TIMEOUT, async {
        while index.engine_round_trips() == before {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("no job was queued");
}

fn open(data: &Path) -> (EmbeddedSparqClient, FsBlobStore) {
    fs::write(data.join("format.json"), b"{}").unwrap();
    let index = EmbeddedSparqClient::open_data_dir(data).unwrap();
    (index, FsBlobStore::open(data.join("blobs")).unwrap())
}

fn restore(data: &Path, id: &str) -> CompositeStore<EmbeddedSparqClient, FsBlobStore> {
    let mut live = Graph::open(&data.join("index")).unwrap();
    let (image, keys) = EmbeddedSparqClient::open_snapshot(data, id).unwrap();
    let blobs = FsBlobStore::open(data.join("blobs")).unwrap();
    for key in keys {
        assert!(blobs.exists(&key).unwrap(), "cannot restore missing {key}");
    }
    live.restore_in_place(image.fork()).unwrap();
    drop(live);
    CompositeStore::new(EmbeddedSparqClient::open_data_dir(data).unwrap(), blobs)
}

#[tokio::test]
async fn snapshot_between_hold_publication_and_validation_restores() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let old = store
        .write(DOC, Bytes::from_static(b"old"), "text/plain")
        .await
        .unwrap();
    // Leave an empty hold directory, as after an interrupted release. The
    // candidate's first create can now commit without any directory setup.
    let dir = crate::store::held_dir(&old.blob_key);
    let record = crate::store::held_record(&old.blob_key, HOLDER);
    store.hold(DOC, HOLDER).await.unwrap().unwrap();
    index
        .delete_meta_if_empty(&record, Some(&dir))
        .await
        .unwrap();
    drop(store);

    let counters = BackendCounters::new();
    let holder = CompositeStore::new(
        CountingSparqClient::new(index.clone(), counters.clone()),
        blobs.clone(),
    );
    let (publishing, publish) = counters.pause_next("index.create_child", &record);
    let hold = tokio::spawn(async move { holder.hold(DOC, HOLDER).await });
    wait_for_pause(publishing).await;
    let writer = CompositeStore::new(index.clone(), blobs.clone());
    writer.delete(DOC, None).await.unwrap();
    assert!(!blobs.exists(&old.blob_key).unwrap());
    let (validating, validate) = counters.pause_next("index.get_meta", DOC);
    publish.send(()).unwrap();
    wait_for_pause(validating).await;
    let id = index.snapshot().await.unwrap();
    validate.send(()).unwrap();
    assert!(hold.await.unwrap().unwrap().is_none());
    drop((writer, index, blobs));

    let restored = restore(temp.path(), &id);
    assert!(!restored.exists(DOC).await.unwrap());
    assert!(restored.holds().await.unwrap().is_empty());
}

#[tokio::test]
async fn held_bytes_can_be_held_again_under_the_name_they_moved_to() {
    let index = EmbeddedSparqClient::in_memory().unwrap();
    let store = CompositeStore::new(index.clone(), InMemoryBlobStore::new());
    let meta = store
        .write(DOC, Bytes::from_static(b"moved"), "text/plain")
        .await
        .unwrap();
    store.hold(DOC, HOLDER).await.unwrap().unwrap();
    let moved = "https://pod.example/moved";
    index.put_meta(moved, meta.clone()).await.unwrap();
    index.delete_resource(DOC, None).await.unwrap();
    let again = store.hold(moved, "urn:other").await.unwrap().unwrap();
    assert_eq!(again.blob_key, meta.blob_key);
}

#[tokio::test]
async fn sweep_overlapping_put_preserves_the_next_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let counters = BackendCounters::new();
    let store = CompositeStore::new(
        CountingSparqClient::new(index.clone(), counters.clone()),
        blobs.clone(),
    );
    let (published, commit) = counters.pause_next("index.replace_meta", DOC);
    let writer = tokio::spawn(async move {
        store
            .write(DOC, Bytes::from_static(b"saved"), "text/plain")
            .await
            .unwrap()
    });
    wait_for_pause(published).await;
    let key = blobs.list().unwrap().blobs.pop().unwrap().key;
    assert!(!index.exists(DOC).await.unwrap());
    // A clock discrepancy can make an in-flight write older than the grace.
    let suffix = key.strip_prefix("b1-").unwrap();
    let path = temp
        .path()
        .join("blobs/objects")
        .join(&suffix[..2])
        .join(&suffix[2..4])
        .join(&key);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    for grace in [DEFAULT_GRACE, std::time::Duration::ZERO] {
        let report = reconcile_orphans(
            &index,
            &blobs,
            &ReconcileOptions {
                grace,
                dry_run: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(report.skipped_revalidated, 1);
        assert_eq!(report.deleted, 0);
    }
    commit.send(()).unwrap();
    let saved = writer.await.unwrap();
    let id = index.snapshot().await.unwrap();
    drop((index, blobs));
    let restored = restore(temp.path(), &id);
    let read = restored.read(DOC).await.unwrap();
    assert_eq!(read.meta.blob_key, saved.blob_key);
    assert_eq!(read.meta.etag, saved.etag);
    assert_eq!(read.body, "saved");
}

#[tokio::test]
async fn cancelled_insert_unlink_retries_after_restart_without_an_orphan_sweep() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let counters = BackendCounters::new();
    let store = CompositeStore::new(
        index.clone(),
        CountingBlobStore::new(blobs.clone(), counters.clone()),
    );
    let base = store.write(DOC, Bytes::new(), "text/turtle").await.unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let dir = append_dir(&base.blob_key);
    let member = index.list_children(&dir).await.unwrap().pop().unwrap();
    let insert = index.get_meta(&member).await.unwrap().blob_key;
    let (unlinking, _resume) = counters.pause_next("blob.delete", &insert);
    let task = tokio::spawn(async move { store.delete(DOC, None).await });
    wait_for_pause(unlinking).await;
    assert!(blobs.exists(&insert).unwrap());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(blobs.exists(&insert).unwrap());
    drop((index, blobs));

    let (index, blobs) = open(temp.path());
    let store = CompositeStore::new(index.clone(), blobs.clone());
    store.finish_reclaims().await.unwrap();
    assert!(blobs.list().unwrap().blobs.is_empty());
    assert!(!index.exists(&dir).await.unwrap());
    assert!(index.reclaiming().await.unwrap().is_empty());
}

#[tokio::test]
async fn snapshot_between_an_insert_unlink_and_its_detach_restores() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let counters = BackendCounters::new();
    let store = CompositeStore::new(
        CountingSparqClient::new(index.clone(), counters.clone()),
        blobs.clone(),
    );
    let base = store.write(DOC, Bytes::new(), "text/turtle").await.unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let dir = append_dir(&base.blob_key);
    let member = index.list_children(&dir).await.unwrap().pop().unwrap();
    let insert = index.get_meta(&member).await.unwrap().blob_key;
    let (detaching, resume) = counters.pause_next("index.delete_resource", &member);
    let task = tokio::spawn(async move { store.delete(DOC, None).await });
    wait_for_pause(detaching).await;
    assert!(!blobs.exists(&insert).unwrap());
    let id = index.snapshot().await.unwrap();
    resume.send(()).unwrap();
    task.await.unwrap().unwrap();
    drop((index, blobs));

    let restored = restore(temp.path(), &id);
    assert!(!restored.exists(DOC).await.unwrap());
    restored.finish_reclaims().await.unwrap();
    assert!(!restored.sparq.exists(&dir).await.unwrap());
    assert!(restored.sparq.reclaiming().await.unwrap().is_empty());
}

#[tokio::test]
async fn inserts_of_a_document_deleted_as_the_snapshot_began_are_collectable_after_restore() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let counters = BackendCounters::new();
    let store = CompositeStore::new(
        CountingSparqClient::new(index.clone(), counters.clone()),
        blobs.clone(),
    );
    let base = store.write(DOC, Bytes::new(), "text/turtle").await.unwrap();
    store.append(DOC, Bytes::from_static(INSERT)).await.unwrap();
    let kept = "https://pod.example/kept";
    let live = store
        .write(kept, Bytes::new(), "text/turtle")
        .await
        .unwrap();
    store
        .append(kept, Bytes::from_static(INSERT))
        .await
        .unwrap();
    let before = store.read(kept).await.unwrap();
    // The document's row is gone and nothing yet marks its bytes as being reclaimed.
    let (claiming, claim) = counters.pause_next("index.begin_reclaim", &base.blob_key);
    let task = tokio::spawn(async move { store.delete(DOC, None).await });
    wait_for_pause(claiming).await;
    let id = index.snapshot().await.unwrap();
    claim.send(()).unwrap();
    task.await.unwrap().unwrap();
    assert!(!blobs.exists(&base.blob_key).unwrap());
    drop((index, blobs));

    drop(restore(temp.path(), &id));
    fs::remove_dir_all(temp.path().join("snapshots").join(&id)).unwrap();
    let (index, blobs) = open(temp.path());
    assert!(!index.exists(&append_dir(&base.blob_key)).await.unwrap());
    let report = reconcile_orphans(&index, &blobs, &SWEEP_NOW).await.unwrap();
    assert_eq!(report.deleted, 1);
    assert_eq!(blobs.list().unwrap().blobs.len(), 2);
    let store = CompositeStore::new(index.clone(), blobs);
    let read = store.read(kept).await.unwrap();
    assert_eq!((read.meta, read.body), (before.meta, before.body));
    assert!(index.exists(&append_dir(&live.blob_key)).await.unwrap());
}

#[tokio::test]
async fn paused_sweep_keeps_keys_made_live_or_pinned_since_it_began() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let counters = BackendCounters::new();
    let (swept, sweeping) = (index.clone(), blobs.clone());
    let sweeper = CountingSparqClient::new(swept, counters.clone());
    // An orphan older than every write below keeps the sweep going to its
    // second reference query.
    let orphan = format!("b1-{}", "0".repeat(32));
    blobs.put(&orphan, b"orphan").unwrap();
    let (listed, list) = counters.pause_next("blob.list_stream", "");
    let blob = CountingBlobStore::new(sweeping, counters.clone());
    let sweep = tokio::spawn(async move { reconcile_orphans(&sweeper, &blob, &SWEEP_NOW).await });
    // The first reference query saw an empty index.
    wait_for_pause(listed).await;
    let pinned = store
        .write(DOC, Bytes::from_static(b"pinned"), "text/plain")
        .await
        .unwrap();
    let (requery, resume) = counters.pause_next("index.referenced_blob_keys", "");
    list.send(()).unwrap();
    // The sweep listed the live key as a candidate. It stops before looking again.
    wait_for_pause(requery).await;
    let id = index.snapshot().await.unwrap();
    let live = store
        .write(DOC, Bytes::from_static(b"live"), "text/plain")
        .await
        .unwrap();
    resume.send(()).unwrap();
    let report = sweep.await.unwrap().unwrap();
    assert_eq!((report.deleted, report.skipped_revalidated), (1, 1));
    assert!(!blobs.exists(&orphan).unwrap());
    assert_eq!(store.read(DOC).await.unwrap().meta.blob_key, live.blob_key);
    drop((store, index, blobs));
    let restored = restore(temp.path(), &id).read(DOC).await.unwrap();
    assert_eq!(restored.meta.blob_key, pinned.blob_key);
    assert_eq!(restored.body, "pinned");
}

#[tokio::test]
async fn cancelled_write_frees_its_key_for_the_next_sweep() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let counters = BackendCounters::new();
    let store = CompositeStore::new(
        CountingSparqClient::new(index.clone(), counters.clone()),
        blobs.clone(),
    );
    let (published, _commit) = counters.pause_next("index.replace_meta", DOC);
    let writer = tokio::spawn(async move {
        store
            .write(DOC, Bytes::from_static(b"lost"), "text/plain")
            .await
    });
    wait_for_pause(published).await;
    let sweep = || reconcile_orphans(&index, &blobs, &SWEEP_NOW);
    assert_eq!(sweep().await.unwrap().deleted, 0);
    writer.abort();
    assert!(writer.await.unwrap_err().is_cancelled());
    assert_eq!(sweep().await.unwrap().deleted, 1);
    assert!(blobs.list().unwrap().blobs.is_empty());
}

#[tokio::test]
async fn sweep_sees_the_commit_a_cancelled_write_had_queued() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let counters = BackendCounters::new();
    let sweeper = CountingSparqClient::new(index.clone(), counters.clone());
    let blob = CountingBlobStore::new(blobs.clone(), counters.clone());
    let (listed, list) = counters.pause_next("blob.list_stream", "");
    let sweep = tokio::spawn(async move { reconcile_orphans(&sweeper, &blob, &SWEEP_NOW).await });
    wait_for_pause(listed).await;
    // Keep the actor busy, so the commit stays queued when its request goes away.
    let (release, busy) = std::sync::mpsc::channel::<()>();
    let idle = index.engine_round_trips();
    let blocked = index.clone();
    let blocker = tokio::spawn(async move {
        blocked
            .dispatch(move |_| {
                busy.recv().unwrap();
                Ok(())
            })
            .await
    });
    wait_for_job(&index, idle).await;
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let before = index.engine_round_trips();
    let writer = tokio::spawn(async move {
        store
            .write(DOC, Bytes::from_static(b"kept"), "text/plain")
            .await
    });
    wait_for_job(&index, before).await;
    writer.abort();
    assert!(writer.await.unwrap_err().is_cancelled());
    let (requery, resume) = counters.pause_next("index.referenced_blob_keys", "");
    list.send(()).unwrap();
    wait_for_pause(requery).await;
    resume.send(()).unwrap();
    release.send(()).unwrap();
    blocker.await.unwrap().unwrap();
    let report = sweep.await.unwrap().unwrap();
    assert_eq!((report.deleted, report.skipped_revalidated), (0, 1));
    let store = CompositeStore::new(index, blobs);
    assert_eq!(store.read(DOC).await.unwrap().body, "kept");
}

fn snapshots(data: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(data.join("snapshots")) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort_unstable();
    names
}

/// Other jobs run between the copy and its rename, while the key list is stored.
#[tokio::test]
async fn bytes_of_an_unpublished_copy_stay_until_it_is_published_or_dropped() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let lifecycle = index.lifecycle.clone();
    let mut published = Vec::new();
    for publish in [false, true] {
        let old = store
            .write(DOC, Bytes::from_static(b"old"), "text/plain")
            .await
            .unwrap();
        let staged = index.snapshot_job(Snapshots::stage).await.unwrap();
        let id = staged.id.clone();
        store.delete(DOC, None).await.unwrap();
        reconcile_orphans(&index, &blobs, &SWEEP_NOW).await.unwrap();
        assert!(blobs.exists(&old.blob_key).unwrap());
        if publish {
            index
                .snapshot_job(move |snapshots, _| snapshots.publish(&staged))
                .await
                .unwrap();
            published.push(id);
        } else {
            let failed: Result<(), _> = Err(SparqError::NotFound);
            let snapshots = lifecycle.snapshots.as_ref().unwrap();
            assert!(snapshots.or_abandon(&id, failed).is_err());
        }
        assert_eq!(snapshots(temp.path()), published);
        reconcile_orphans(&index, &blobs, &SWEEP_NOW).await.unwrap();
        assert_eq!(blobs.exists(&old.blob_key).unwrap(), publish);
    }
    drop((store, index, blobs, lifecycle));
    let restored = restore(temp.path(), &published[0]);
    assert_eq!(restored.read(DOC).await.unwrap().body, "old");
}

#[cfg(feature = "log-shipping")]
#[tokio::test]
async fn the_newest_shipping_image_stays_newest_when_an_older_one_is_published_after_it() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("format.json"), b"{}").unwrap();
    let index = EmbeddedSparqClient::open_shipping_writer(temp.path(), Default::default()).unwrap();
    let first = index.snapshot_job(Snapshots::stage).await.unwrap();
    let second = index.snapshot_job(Snapshots::stage).await.unwrap();
    let ids = [first.id.clone(), second.id.clone()];
    for staged in [second, first] {
        index
            .snapshot_job(move |snapshots, _| snapshots.publish(&staged))
            .await
            .unwrap();
        assert_eq!(index.latest_shipping_image().unwrap().0, ids[1]);
    }
    assert_eq!(snapshots(temp.path()), ids);
}

#[cfg(feature = "blob-object")]
mod lists {
    use super::*;
    use crate::store::blob_object::{ObjectBlobAdapter, ObjectBlobStore};

    fn objects(dir: &Path) -> ObjectBlobStore {
        let url = url::Url::from_directory_path(dir).unwrap();
        ObjectBlobStore::from_url(url.as_str(), std::iter::empty::<(&str, &str)>()).unwrap()
    }

    fn index(data: &Path) -> EmbeddedSparqClient {
        fs::write(data.join("format.json"), b"{}").unwrap();
        EmbeddedSparqClient::open_data_dir(data).unwrap()
    }

    /// What `pins/<id>` must hold for the snapshot `id` in `data`.
    fn expected(data: &Path, id: &str) -> Vec<u8> {
        let dir = data.join("snapshots").join(id);
        let mut list = fs::read(dir.join("blob-keys.sha256")).unwrap();
        list.push(b'\n');
        list.extend(fs::read(dir.join("blob-keys.txt")).unwrap());
        list
    }

    #[tokio::test]
    async fn a_snapshot_is_published_only_once_its_key_list_is_stored() {
        let (data, bucket) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let index = index(data.path());
        let lists = objects(bucket.path());
        assert!(index
            .share_snapshot_pins(lists.clone())
            .await
            .unwrap()
            .is_empty());
        assert!(index.share_snapshot_pins(lists.clone()).await.is_err());
        let blobs = ObjectBlobAdapter(lists.clone());
        let store = CompositeStore::new(index.clone(), blobs.clone());
        let old = store
            .write(DOC, Bytes::from_static(b"old"), "text/plain")
            .await
            .unwrap();
        // Nothing can be created below a regular file.
        fs::write(bucket.path().join("pins"), b"").unwrap();
        let error = index.snapshot().await.unwrap_err().to_string();
        assert!(error.contains("key list of snapshot"), "{error}");
        assert!(snapshots(data.path()).is_empty());
        store
            .write(DOC, Bytes::from_static(b"new"), "text/plain")
            .await
            .unwrap();
        reconcile_orphans(&index, &blobs, &SWEEP_NOW).await.unwrap();
        assert!(!blobs.exists(&old.blob_key).await.unwrap());

        fs::remove_file(bucket.path().join("pins")).unwrap();
        let id = index.snapshot().await.unwrap();
        assert_eq!(snapshots(data.path()), [id.as_str()]);
        assert_eq!(lists.key_list_ids().await.unwrap(), [id.as_str()]);
        assert_eq!(
            lists.key_list(&id).await.unwrap(),
            expected(data.path(), &id)
        );
    }

    #[tokio::test]
    async fn a_snapshot_is_whole_when_its_caller_goes_away() {
        let (data, bucket) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let index = index(data.path());
        let lists = objects(bucket.path());
        index.share_snapshot_pins(lists.clone()).await.unwrap();
        {
            let mut caller = Box::pin(index.snapshot());
            assert!(futures_util::poll!(&mut caller).is_pending());
        }
        let published = tokio::time::timeout(STORE_CALL_TIMEOUT, async {
            loop {
                match snapshots(data.path()).as_slice() {
                    [id] if !id.starts_with('.') => break id.clone(),
                    _ => tokio::time::sleep(std::time::Duration::from_millis(1)).await,
                }
            }
        })
        .await
        .expect("the snapshot was not published");
        assert_eq!(
            lists.key_list(&published).await.unwrap(),
            expected(data.path(), &published)
        );
    }

    #[tokio::test]
    async fn a_start_stores_the_lists_it_lacks_and_reports_those_from_elsewhere() {
        let (data, bucket) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let lists = objects(bucket.path());
        // An earlier build keeps snapshots without a stored list.
        let index = index(data.path());
        let earlier = index.snapshot().await.unwrap();
        assert!(lists.key_list_ids().await.unwrap().is_empty());
        drop(index);
        for id in ["10", "9", "7"] {
            lists
                .put_key_list(id, super::super::encode_list(""))
                .await
                .unwrap();
        }
        // A stop can leave a list without its snapshot, or a copy without a list.
        for id in ["7", "8"] {
            fs::create_dir(data.path().join(format!("snapshots/.pending-{id}"))).unwrap();
        }
        let index = self::index(data.path());
        assert_eq!(
            index.share_snapshot_pins(lists.clone()).await.unwrap(),
            ["7", "9", "10"]
        );
        assert_eq!(snapshots(data.path()), [earlier.as_str()]);
        let mut ids = lists.key_list_ids().await.unwrap();
        ids.sort_unstable();
        assert_eq!(ids, ["10", earlier.as_str(), "7", "9"]);
        assert_eq!(
            lists.key_list(&earlier).await.unwrap(),
            expected(data.path(), &earlier)
        );
    }
}

#[tokio::test]
async fn a_snapshot_keeps_the_rules_deleted_with_their_document() {
    let temp = tempfile::tempdir().unwrap();
    let (index, blobs) = open(temp.path());
    let store = CompositeStore::new(index.clone(), blobs.clone());
    let rules = format!("{DOC}.acl");
    let mut keys = Vec::new();
    for iri in [DOC, &rules] {
        let body = Bytes::copy_from_slice(iri.as_bytes());
        keys.push(
            store
                .write(iri, body, "text/turtle")
                .await
                .unwrap()
                .blob_key,
        );
    }
    let id = index.snapshot().await.unwrap();
    store.delete_with_rules(DOC, None, &rules).await.unwrap();
    let kept = || keys.iter().filter(|key| blobs.exists(key).unwrap()).count();
    let sweep = |index: EmbeddedSparqClient| {
        let blobs = blobs.clone();
        async move { reconcile_orphans(&index, &blobs, &SWEEP_NOW).await.unwrap() }
    };
    assert_eq!((sweep(index.clone()).await.deleted, kept()), (0, 2));
    drop((store, index));

    // Without the snapshot nothing names them.
    fs::remove_dir_all(temp.path().join("snapshots").join(&id)).unwrap();
    let index = EmbeddedSparqClient::open_data_dir(temp.path()).unwrap();
    assert_eq!((sweep(index).await.deleted, kept()), (2, 0));
}
