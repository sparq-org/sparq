use super::*;
use crate::store::CountingSparqClient;

const POD: &str = "https://pod.example/alice/";

#[tokio::test]
async fn reencrypt_reports_unfinished_cleanup_and_retries_even_for_a_current_envelope() {
    let f = Fixture::new();
    let plain = f.plain();
    let old = plain
        .write(ALICE, Bytes::from_static(b"base"), "text/turtle")
        .await
        .unwrap();
    plain
        .append(ALICE, Bytes::from_static(b"insert"))
        .await
        .unwrap();
    let store = f.encrypted().await;
    let pod = BlobScope(POD.into());
    f.backend.refuse_delete.store(true, Ordering::SeqCst);
    assert!(store.reencrypt(&pod).await.is_err());
    let migrated = store.read(ALICE).await.unwrap();
    assert_eq!(migrated.body, "base\ninsert");
    assert!(envelope_key(&migrated.meta.blob_key));
    assert_eq!(f.index.reclaiming().await.unwrap(), [old.blob_key]);
    assert!(store.reencrypt(&pod).await.is_err());
    f.backend.refuse_delete.store(false, Ordering::SeqCst);
    store.reencrypt(&pod).await.unwrap();
    assert_eq!(store.read(ALICE).await.unwrap().meta, migrated.meta);
    assert!(f.index.reclaiming().await.unwrap().is_empty());
    assert_eq!(f.backend.list().await.unwrap().len(), 1);
}

/// A replaced body whose deletion is delayed is no failure to re-encrypt, but the pass is not
/// complete while it exists either.
#[tokio::test]
async fn reencrypt_reports_replaced_bodies_that_wait_for_their_deletion() {
    let delay = std::time::Duration::from_secs(60);
    let f = Fixture::new();
    // Unlike the fixture's store, this one shares the index's lifecycle, as a server's does.
    let plain = CompositeStore::new((*f.index).clone(), f.backend.clone());
    plain
        .write(ALICE, Bytes::from_static(b"base"), "text/turtle")
        .await
        .unwrap();
    plain
        .append(ALICE, Bytes::from_static(b"insert"))
        .await
        .unwrap();
    let store = plain
        .encrypt_blobs(f.provider.clone(), CryptScheme::Solid, f.options())
        .await
        .unwrap();
    let drain = crate::drain::Drain::new(None).unwrap();
    store.delay_reclaims(delay, drain.clone()).unwrap();
    drain.ready(|| None);
    let pod = BlobScope(POD.into());
    for _ in 0..2 {
        let error = store.reencrypt(&pod).await.unwrap_err().to_string();
        let expected = "0 bodies not re-encrypted; 2 replaced plaintext bodies of any pod wait";
        assert!(error.contains(expected), "{error}");
        assert!(has_plaintext(&f).await);
    }
    tokio::time::pause();
    tokio::time::advance(delay * 2).await;
    tokio::time::resume();
    tokio::time::timeout(delay / 2, async {
        while !f.index.reclaiming().await.unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the claims were carried out");
    store.reencrypt(&pod).await.unwrap();
    assert!(!has_plaintext(&f).await);
}

/// Whether any stored object is still plaintext.
async fn has_plaintext(f: &Fixture) -> bool {
    let mut found = false;
    for entry in f.backend.list().await.unwrap() {
        found |= !is_envelope(&f.backend.bytes.get(&entry.key).await.unwrap());
    }
    found
}

#[tokio::test]
async fn reencrypt_follows_a_plaintext_body_into_history_records_made_during_the_pass() {
    use crate::store::history::{HistoryConfig, TrashFields};

    for trash in [false, true] {
        let f = Fixture::new();
        let old = f
            .plain()
            .write(ALICE, Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
        let counters = BackendCounters::new();
        let store = CompositeStore::new((*f.index).clone(), counted_backend(&f, &counters).await)
            .with_history(HistoryConfig {
                versions: true,
                trash: true,
                ..Default::default()
            })
            .unwrap();
        let pod = BlobScope(POD.into());
        let pass = store.reencrypt(&pod);
        tokio::pin!(pass);
        // The record that takes over the plaintext body was never in the pass's listing.
        let resume = pause_read(&counters, &old.blob_key, &mut pass).await;
        let member = if trash {
            let fields = TrashFields {
                original: ALICE.into(),
                trashed_at: crate::clock::now(),
                deleted_by: None,
                deleter_could_read: true,
                rules: None,
            };
            store.trash_resource(ALICE, None, fields).await.unwrap()
        } else {
            store
                .write(ALICE, Bytes::from_static(b"newer"), "text/plain")
                .await
                .unwrap();
            store.versions(Some(ALICE)).await.unwrap()[0].member.clone()
        };
        let moved = f.index.get_meta(&member).await.unwrap();
        assert_eq!(moved.blob_key, old.blob_key);
        resume.send(()).unwrap();
        pass.await.unwrap();
        assert!(!has_plaintext(&f).await);
        let after = store.read(&member).await.unwrap();
        assert_eq!(after.body, BODY);
        assert_eq!(after.meta.etag, old.etag);
    }
}

#[tokio::test]
async fn reencrypt_reports_a_held_plaintext_body_until_its_release() {
    let f = Fixture::new();
    let plain = f.plain();
    for iri in [ALICE, BOB] {
        plain
            .write(iri, Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
    }
    let store = f.encrypted().await;
    let held = store.hold(ALICE, "writer").await.unwrap().unwrap();
    // Another pod's hold and plaintext bodies are not this pass's concern.
    let other = store.hold(BOB, "writer").await.unwrap().unwrap();
    let pod = BlobScope(POD.into());
    for _ in 0..2 {
        assert!(store.reencrypt(&pod).await.is_err());
        assert_eq!(store.read(ALICE).await.unwrap().body, BODY);
        assert!(f.backend.exists(&held.blob_key).await.unwrap());
    }
    store.release(&held, "writer").await.unwrap();
    store.reencrypt(&pod).await.unwrap();
    assert!(!f.backend.exists(&held.blob_key).await.unwrap());
    assert_eq!(f.backend.get(&other.blob_key).await.unwrap(), BODY);
}

#[tokio::test]
async fn reencrypt_removes_plaintext_no_record_names() {
    let f = Fixture::new();
    f.plain()
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    // A server stopped between storing this body and committing its record.
    let orphan = "b1-0123456789abcdef0123456789abcdef";
    f.backend
        .put(orphan, Bytes::from_static(BODY))
        .await
        .unwrap();
    let store = f.encrypted().await;
    // An encrypted write in flight looks the same, but must survive the pass.
    let pending = "e1-0123456789abcdef0123456789abcdef";
    let pod = BlobScope(POD.into());
    store
        .blob
        .put_scoped(&pod, pending, Bytes::from_static(BODY))
        .await
        .unwrap();
    store.reencrypt(&pod).await.unwrap();
    assert!(!has_plaintext(&f).await);
    assert!(f.backend.exists(pending).await.unwrap());
    assert_eq!(store.read(ALICE).await.unwrap().body, BODY);
}

#[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
#[tokio::test]
async fn reencrypt_counts_a_plaintext_insert_that_only_a_snapshot_keeps() {
    use crate::store::{append_dir, blob_fs::FsBlobStore, EmbeddedSparqClient};

    // A server stopped after deleting the row, before or after marking the base.
    for claimed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("format.json"), b"{}").unwrap();
        let open = || {
            let index = EmbeddedSparqClient::open_data_dir(dir.path()).unwrap();
            let blobs = FsBlobStore::open(dir.path().join("blobs")).unwrap();
            (index, blobs)
        };
        let (index, blobs) = open();
        let plain = CompositeStore::new(index.clone(), blobs.clone());
        let base = plain
            .write(ALICE, Bytes::from_static(b"base"), "text/turtle")
            .await
            .unwrap();
        plain.append(ALICE, Bytes::from_static(BODY)).await.unwrap();
        let inserts = index.list_children(&append_dir(&base.blob_key)).await;
        let insert = index.get_meta(&inserts.unwrap()[0]).await.unwrap().blob_key;
        index.delete_resource(ALICE, None).await.unwrap();
        let id = index.snapshot().await.unwrap();
        if claimed {
            assert!(index.begin_reclaim(&base.blob_key).await.unwrap());
        }
        let store = plain
            .encrypt_blobs(provider(1), CryptScheme::Solid, CryptOptions::default())
            .await
            .unwrap();
        let pod = BlobScope(POD.into());
        for _ in 0..2 {
            let error = store.reencrypt(&pod).await.unwrap_err().to_string();
            assert!(error.contains("0 bodies not re-encrypted; 1 plaintext bodies"));
            assert!(index.reclaiming().await.unwrap().is_empty());
            assert!(!blobs.exists(&base.blob_key).unwrap());
            assert!(blobs.exists(&insert).unwrap());
        }
        drop((store, index, blobs));
        std::fs::remove_dir_all(dir.path().join("snapshots").join(id)).unwrap();
        let (index, blobs) = open();
        let store = CompositeStore::new(index, blobs.clone())
            .encrypt_blobs(provider(1), CryptScheme::Solid, CryptOptions::default())
            .await
            .unwrap();
        store.reencrypt(&pod).await.unwrap();
        assert!(blobs.list().unwrap().blobs.is_empty());
    }
}

#[tokio::test]
async fn shutdown_ends_a_pass_between_snapshots() {
    let f = Fixture::new();
    let second = "https://pod.example/alice/second";
    let plain = f.plain();
    for iri in [ALICE, second] {
        plain
            .write(iri, Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
    }
    // The protocol adapters create the pod's container with its first resource.
    let container = ResourceMeta {
        content_type: "text/turtle".into(),
        blob_key: String::new(),
        etag: String::new(),
        last_modified: None,
        append_seq: 0,
    };
    f.index.put_meta(POD, container).await.unwrap();
    let store = f.encrypted().await;
    // Pause the first seal, inside the first snapshot.
    f.provider.pause.store(true, Ordering::SeqCst);
    let query = format!("pod={POD}");
    let path = "/admin/crypt/reencrypt";
    let status = crate::crypt_http::serve(&store, "https://pod.example/", path, Some(&query)).await;
    assert_eq!(status, axum::http::StatusCode::ACCEPTED);
    f.provider.entered.notified().await;
    let lifecycle = store.lifecycle();
    let stop = lifecycle.stop_crypt();
    tokio::pin!(stop);
    assert!(futures_util::poll!(&mut stop).is_pending());
    f.provider.release.notify_one();
    stop.await;
    let mut migrated = 0;
    for iri in [ALICE, second] {
        let resource = store.read(iri).await.unwrap();
        assert_eq!(resource.body, BODY);
        migrated += usize::from(envelope_key(&resource.meta.blob_key));
    }
    assert_eq!(migrated, 1);
}

#[tokio::test]
async fn shutdown_ends_the_removal_of_leftovers_and_the_claim_drain() {
    let f = Fixture::new();
    let counters = BackendCounters::new();
    let store = CompositeStore::new((*f.index).clone(), counted_backend(&f, &counters).await);
    let stop = |on| store.lifecycle.crypt_stop.store(on, Ordering::SeqCst);
    for suffix in ["0", "1", "2"] {
        let key = format!("b1-{}", suffix.repeat(32));
        f.backend.put(&key, Bytes::from_static(BODY)).await.unwrap();
    }
    let pod = BlobScope(POD.into());
    // Already set: the listing itself ends the pass.
    stop(true);
    assert!(store.reencrypt(&pod).await.is_err());
    assert!(f.index.reclaiming().await.unwrap().is_empty());
    stop(false);
    for drain in [false, true] {
        let mut keys: Vec<_> = f.backend.list().await.unwrap();
        let before = keys.len();
        if drain {
            for entry in &keys {
                assert!(f.index.begin_reclaim(&entry.key).await.unwrap());
            }
            keys.retain(|_| false);
        }
        let first = match keys.first() {
            Some(entry) => entry.key.clone(),
            None => f.index.reclaiming().await.unwrap()[0].clone(),
        };
        let (deleting, resume) = counters.pause_next("blob.delete", &first);
        let pass = async {
            if drain {
                store.finish_reclaims().await
            } else {
                store.reencrypt(&pod).await
            }
        };
        tokio::pin!(pass);
        tokio::select! {
            reached = deleting => reached.unwrap(),
            result = &mut pass => panic!("missed the first delete: {result:?}"),
        }
        stop(true);
        resume.send(()).unwrap();
        assert!(pass.await.is_err());
        // Only the delete already begun ran.
        assert_eq!(f.backend.list().await.unwrap().len(), before - 1);
        stop(false);
    }
    store.reencrypt(&pod).await.unwrap();
    assert!(f.backend.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_unknown_pod_is_refused_without_a_key_a_pass_or_a_scan() {
    use crate::store::history::{HistoryConfig, TrashFields};

    let f = Fixture::new();
    let plain = f
        .plain()
        .with_history(HistoryConfig {
            versions: true,
            trash: true,
            ..Default::default()
        })
        .unwrap();
    for iri in [
        "https://pod.example/alice/",
        "https://pod.example/note",
        "https://pod.example/binned/file",
        "https://pod.example/versioned/file",
    ] {
        for body in ["first", "second"] {
            plain
                .write(iri, Bytes::from_static(body.as_bytes()), "text/plain")
                .await
                .unwrap();
        }
    }
    let fields = |iri: &str| TrashFields {
        original: iri.into(),
        trashed_at: crate::clock::now(),
        deleted_by: None,
        deleter_could_read: true,
        rules: None,
    };
    let binned = "https://pod.example/binned/file";
    plain
        .trash_resource(binned, None, fields(binned))
        .await
        .unwrap();
    let counters = BackendCounters::new();
    let store = CompositeStore::new(
        CountingSparqClient::new((*f.index).clone(), counters.clone()),
        f.backend.clone(),
    )
    .encrypt_blobs(f.provider.clone(), CryptScheme::Solid, f.options())
    .await
    .unwrap();
    let post = |operation: &'static str, pod: &'static str| {
        let store = &store;
        async move {
            let query = format!("pod=https://pod.example/{pod}");
            let path = format!("/admin/crypt/{operation}");
            let status =
                crate::crypt_http::serve(store, "https://pod.example/", &path, Some(&query)).await;
            store.lifecycle.wait_for_crypt().await;
            status.as_u16()
        }
    };
    counters.take_methods();
    for operation in ["rotate-dek", "reencrypt"] {
        for pod in ["alcie/", "file/"] {
            assert_eq!(post(operation, pod).await, 404, "{operation} {pod}");
        }
    }
    assert!(store.blob.records.all().await.unwrap().is_empty());
    assert!(!counters.take_methods().contains_key("index.blob_records"));

    // Pods still in plaintext: a container, a resource at the root, trash and versions.
    let pods = ["alice/", "note/", "binned/", "versioned/", ""];
    for pod in pods {
        assert_eq!(post("reencrypt", pod).await, 202, "{pod}");
        assert_eq!(post("rotate-dek", pod).await, 204, "{pod}");
    }
    assert!(!has_plaintext(&f).await);
    assert!(store.blob.records.all().await.unwrap().len() >= pods.len());
}

#[tokio::test]
async fn a_pod_is_known_by_its_keys_alone() {
    let f = Fixture::new();
    let store = f.encrypted().await;
    let (root, pod) = ("https://pod.example/", BlobScope(POD.into()));
    assert!(!store.has_pod(root, &pod).await.unwrap());
    store
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    store.delete(ALICE, None).await.unwrap();
    assert!(store.has_pod(root, &pod).await.unwrap());
    let mut record = current(&store, POD).await;
    record.current = false;
    store.blob.records.update(&record).await.unwrap();
    drop(store);
    let store = f.encrypted().await;
    assert!(store.has_pod(root, &pod).await.unwrap());
}

#[tokio::test]
async fn a_sweep_during_reencryption_leaves_the_new_body_alone() {
    let f = Fixture::new();
    f.plain()
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    let counters = BackendCounters::new();
    let index = CountingSparqClient::new((*f.index).clone(), counters.clone());
    let store = CompositeStore::new(index, counted_backend(&f, &counters).await);
    let pod = BlobScope(POD.into());
    // The new body is stored, and no record names it yet.
    let (committing, commit) = counters.pause_next("index.fold_appends", ALICE);
    let pass = store.reencrypt(&pod);
    tokio::pin!(pass);
    tokio::select! {
        reached = committing => reached.unwrap(),
        result = &mut pass => panic!("missed the commit: {result:?}"),
    }
    assert_eq!(f.backend.list().await.unwrap().len(), 2);
    let options = ReconcileOptions {
        grace: Duration::ZERO,
        dry_run: false,
    };
    let report = reconcile_orphans(&*f.index, &f.backend, &options)
        .await
        .unwrap();
    assert_eq!(report.deleted, 0);
    commit.send(()).unwrap();
    pass.await.unwrap();
    assert_eq!(store.read(ALICE).await.unwrap().body, BODY);
}

async fn counted_backend(
    f: &Fixture,
    counters: &Arc<BackendCounters>,
) -> EncryptingBlobStore<CountingBlobStore<Backend>, Provider> {
    EncryptingBlobStore::new(
        CountingBlobStore::new(f.backend.clone(), counters.clone()),
        f.provider.clone(),
        f.index.clone(),
        CryptScheme::Solid,
        f.options(),
    )
    .await
    .unwrap()
}

async fn pause_read(
    counters: &BackendCounters,
    key: &str,
    pass: impl std::future::Future<Output = crate::ServerResult<()>>,
) -> tokio::sync::oneshot::Sender<()> {
    let (entered, resume) = counters.pause_next("blob.get_scoped", key);
    tokio::select! {
        reached = entered => reached.unwrap(),
        result = pass => panic!("missed read: {result:?}"),
    }
    resume
}

#[tokio::test]
async fn reencrypt_distinguishes_concurrent_deletion_from_a_missing_live_body() {
    for deleted in [true, false] {
        let f = Fixture::new();
        let old = f
            .plain()
            .write(ALICE, Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
        let counters = BackendCounters::new();
        let store = CompositeStore::new((*f.index).clone(), counted_backend(&f, &counters).await);
        let pod = BlobScope(POD.into());
        let pass = store.reencrypt(&pod);
        tokio::pin!(pass);
        let resume = pause_read(&counters, &old.blob_key, &mut pass).await;
        if deleted {
            store.delete(ALICE, None).await.unwrap();
        } else {
            f.backend.delete(&old.blob_key).await.unwrap();
        }
        resume.send(()).unwrap();
        assert_eq!(pass.await.is_ok(), deleted);
        assert_eq!(store.meta(ALICE).await.unwrap().is_none(), deleted);
        assert!(f.backend.list().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn reencrypt_retries_a_concurrent_insert_and_reports_continuous_changes() {
    for continuous in [false, true] {
        let f = Fixture::new();
        let old = f
            .plain()
            .write(ALICE, Bytes::from_static(b"base"), "text/turtle")
            .await
            .unwrap();
        let counters = BackendCounters::new();
        let store = CompositeStore::new((*f.index).clone(), counted_backend(&f, &counters).await);
        f.backend.plain_writes.store(0, Ordering::SeqCst);
        let pod = BlobScope(POD.into());
        let pass = store.reencrypt(&pod);
        tokio::pin!(pass);
        let mut expected = String::from("base");
        let attempts = if continuous {
            crate::store::READ_RACE_RETRIES + 1
        } else {
            1
        };
        for _ in 0..attempts {
            let resume = pause_read(&counters, &old.blob_key, &mut pass).await;
            store
                .append(ALICE, Bytes::from_static(b"insert"))
                .await
                .unwrap();
            expected.push_str("\ninsert");
            resume.send(()).unwrap();
        }
        let winner = store.meta(ALICE).await.unwrap().unwrap();
        assert_eq!(winner.blob_key, old.blob_key);
        assert_eq!(winner.append_seq, attempts as u64);
        if continuous {
            assert!(pass.await.is_err());
            assert_eq!(store.meta(ALICE).await.unwrap().unwrap(), winner);
            assert_eq!(f.backend.list().await.unwrap().len(), attempts + 1);
            store.reencrypt(&pod).await.unwrap();
        } else {
            pass.await.unwrap();
        }
        let after = store.read(ALICE).await.unwrap();
        assert_eq!(after.body, expected);
        assert_eq!(after.meta.etag, winner.etag);
        assert_eq!(after.meta.last_modified, winner.last_modified);
        assert_eq!(after.meta.append_seq, 0);
        assert!(envelope_key(&after.meta.blob_key));
        assert!(!f.backend.exists(&old.blob_key).await.unwrap());
        assert_eq!(f.backend.list().await.unwrap().len(), 1);
        // Neither rejected candidates nor the merged body reach the store unsealed.
        assert_eq!(f.backend.plain_writes.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn outer_counter_observes_reseal_and_verification_reads() {
    let f = Fixture::new();
    let old = f
        .plain()
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    let counters = BackendCounters::new();
    let inner = BackendCounters::new();
    let blob = counted_backend(&f, &inner).await;
    let store = CompositeStore::new(
        (*f.index).clone(),
        CountingBlobStore::new(blob, counters.clone()),
    );
    let pod = BlobScope(POD.into());
    store.rotate_dek(&pod).await.unwrap();
    store.rewrap().await.unwrap();
    let mut previous = old.blob_key;
    for replace in [true, false] {
        let window = counters.measure();
        let pass = store.reencrypt(&pod);
        tokio::pin!(pass);
        let resume = pause_read(&inner, &previous, &mut pass).await;
        // A new window observes the read while the inner backend is paused.
        assert_eq!(counters.measure().delta().max_in_flight, 1);
        resume.send(()).unwrap();
        pass.await.unwrap();
        assert_eq!(counters.measure().delta().max_in_flight, 0);
        let counts = window.delta();
        assert_eq!(counts.blob_gets, 1);
        assert_eq!(counts.blob_puts, u64::from(replace));
        assert_eq!(counts.max_in_flight, 1);
        let next = store.meta(ALICE).await.unwrap().unwrap().blob_key;
        assert_eq!(next != previous, replace);
        previous = next;
    }
}

fn transition_provider() -> Provider {
    let mut previous = tempfile::NamedTempFile::new().unwrap();
    previous.write_all(&[1; 32]).unwrap();
    let mut transition = provider(2);
    transition.inner = Arc::new(
        Arc::try_unwrap(transition.inner)
            .unwrap()
            .with_previous_file(previous.path())
            .unwrap(),
    );
    transition
}

#[tokio::test]
async fn rewrap_updates_current_and_retired_records_without_reinserting_children() {
    use crate::store::CountingSparqClient;

    let f = Fixture::new();
    let counters = BackendCounters::new();
    let open = |provider| {
        CompositeStore::new(
            CountingSparqClient::new((*f.index).clone(), counters.clone()),
            f.backend.clone(),
        )
        .encrypt_blobs(provider, CryptScheme::Solid, f.options())
    };
    let store = open(provider(1)).await.unwrap();
    for iri in [ALICE, BOB] {
        store
            .write(iri, Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
    }
    store.rotate_dek(&BlobScope(POD.into())).await.unwrap();
    let children = f.index.list_children(DATA_KEY_CONTAINER).await.unwrap();
    assert_eq!(children.len(), 3);
    drop(store);
    let store = open(transition_provider()).await.unwrap();
    counters.take_methods();
    store.rewrap().await.unwrap();
    let methods = counters.take_methods();
    assert!(!methods.contains_key("index.create_child"));
    assert_eq!(methods["index.put_meta"], children.len());
    assert_eq!(
        f.index.list_children(DATA_KEY_CONTAINER).await.unwrap(),
        children
    );
    drop(store);
    let store = open(provider(2)).await.unwrap();
    for iri in [ALICE, BOB] {
        assert_eq!(store.read(iri).await.unwrap().body, BODY);
    }
}

/// A store with the keys of two pods under the old KEK, opened to move them, and a rewrap
/// request held at its first key.
async fn held_rewrap(
    f: &Fixture,
) -> (
    Encrypted,
    Provider,
    tokio::task::JoinHandle<axum::http::StatusCode>,
) {
    let open = |provider| {
        CompositeStore::new((*f.index).clone(), f.backend.clone()).encrypt_blobs(
            provider,
            CryptScheme::Solid,
            f.options(),
        )
    };
    let store = open(provider(1)).await.unwrap();
    for iri in [ALICE, BOB] {
        store
            .write(iri, Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
    }
    drop(store);
    let provider = transition_provider();
    let store = open(provider.clone()).await.unwrap();
    provider.pause.store(true, Ordering::SeqCst);
    let served = store.clone();
    let request = tokio::spawn(async move {
        let root = "https://pod.example/";
        crate::crypt_http::serve(&served, root, "/admin/crypt/rewrap", None).await
    });
    tokio::time::timeout(Duration::from_secs(5), provider.entered.notified())
        .await
        .unwrap();
    (store, provider, request)
}

async fn keys_under(store: &Encrypted, provider: &Provider) -> usize {
    let records = store.blob.records.all().await.unwrap();
    records
        .iter()
        .filter(|record| {
            let wrapped = WrappedKey::from_bytes(&record.wrapped).unwrap();
            provider.check_kek(&wrapped).is_ok()
        })
        .count()
}

#[tokio::test]
async fn a_rewrap_outlives_the_request_that_started_it() {
    let f = Fixture::new();
    let (store, held, request) = held_rewrap(&f).await;
    // What a request timeout or a closed connection does.
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    held.release.notify_one();
    store.lifecycle().wait_for_crypt().await;
    assert_eq!(keys_under(&store, &provider(2)).await, 2);
}

#[tokio::test]
async fn shutdown_ends_a_rewrap_between_keys() {
    let f = Fixture::new();
    let (store, held, request) = held_rewrap(&f).await;
    let lifecycle = store.lifecycle();
    let stop = lifecycle.stop_crypt();
    tokio::pin!(stop);
    assert!(futures_util::poll!(&mut stop).is_pending());
    held.release.notify_one();
    stop.await;
    let status = request.await.unwrap();
    assert_eq!(status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(keys_under(&store, &provider(2)).await, 1);
}

#[tokio::test]
async fn rewrap_keeps_seal_reservations_raised_by_concurrent_writes() {
    let f = Fixture::new();
    let open = |provider| {
        // Every seal extends the reservation by one, so each write commits its key record.
        let options = CryptOptions {
            block: 1,
            ..f.options()
        };
        f.plain()
            .encrypt_blobs(provider, CryptScheme::Solid, options)
    };
    let store = open(provider(1)).await.unwrap();
    let write = |iri| store.write(iri, Bytes::from_static(BODY), "text/plain");
    write(ALICE).await.unwrap();
    write(BOB).await.unwrap();
    drop(store);

    let transition = transition_provider();
    let store = open(transition.clone()).await.unwrap();
    let bob = "https://pod.example/bob/";
    let before = [
        current(&store, POD).await.reserved_seals,
        current(&store, bob).await.reserved_seals,
    ];
    transition.pause.store(true, Ordering::SeqCst);
    let writes = async {
        transition.entered.notified().await;
        // Rewrap holds one pod's key now. Both writes queue, and the other one lands.
        let write = |iri| store.write(iri, Bytes::from_static(BODY), "text/plain");
        let release = async {
            while current(&store, POD).await.reserved_seals == before[0]
                && current(&store, bob).await.reserved_seals == before[1]
            {
                tokio::task::yield_now().await;
            }
            transition.release.notify_one();
        };
        tokio::join!(write(ALICE), write(BOB), release)
    };
    let (rewrapped, (alice, bobs, ())) = tokio::join!(store.rewrap(), writes);
    rewrapped.unwrap();
    alice.unwrap();
    bobs.unwrap();
    for (pod, old) in [(POD, before[0]), (bob, before[1])] {
        let record = current(&store, pod).await;
        assert!(record.reserved_seals > old);
        let dek = store.blob.key_slot(record.id().unwrap()).await;
        let sealed = dek.lock().await.value.as_ref().unwrap().dek.seal_count();
        assert!(sealed <= record.reserved_seals);
    }
    // Only the new KEK is needed now.
    drop(store);
    let store = open(provider(2)).await.unwrap();
    for iri in [ALICE, BOB] {
        assert_eq!(store.read(iri).await.unwrap().body, BODY);
    }
}

#[tokio::test]
async fn reencrypt_preserves_appends_validators_and_other_pods_until_holds_release() {
    let f = Fixture::new();
    let store = f.encrypted().await;
    let scope = BlobScope(POD.into());
    store
        .write(ALICE, Bytes::from_static(b"base"), "text/turtle")
        .await
        .unwrap();
    store
        .append(ALICE, Bytes::from_static(b"insert"))
        .await
        .unwrap();
    let held = store.hold(ALICE, "writer").await.unwrap().unwrap();
    let bob = store
        .write(BOB, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    let old = current(&store, POD).await;
    store.rotate_dek(&scope).await.unwrap();
    let active = current(&store, POD).await;
    assert_ne!(active.dek_id, old.dek_id);
    assert!(
        !store
            .blob
            .records
            .load(&old.id().unwrap())
            .await
            .unwrap()
            .current
    );
    assert_eq!(store.read(ALICE).await.unwrap().meta, held);
    store.reencrypt(&scope).await.unwrap();
    let new = store.read(ALICE).await.unwrap();
    assert_ne!(new.meta.blob_key, held.blob_key);
    assert_eq!(new.meta.append_seq, 0);
    assert_eq!(new.meta.etag, held.etag);
    assert_eq!(new.meta.last_modified, held.last_modified);
    assert_eq!(new.body, "base\ninsert");
    assert_eq!(store.read_at(ALICE, &held).await.unwrap(), new.body);
    assert_eq!(store.read(BOB).await.unwrap().meta, bob);
    let raw = f.backend.get(&new.meta.blob_key).await.unwrap();
    assert_eq!(parse_header(&raw).unwrap().dek_id, active.id().unwrap());
    store.release(&held, "writer").await.unwrap();
    assert!(!f.backend.exists(&held.blob_key).await.unwrap());
    store.reencrypt(&scope).await.unwrap();
    assert_eq!(store.read(ALICE).await.unwrap().meta, new.meta);
}

#[tokio::test]
async fn reseal_skips_a_concurrent_replacement_and_reclaims_its_candidate() {
    let f = Fixture::new();
    let store = Arc::new(f.encrypted().await);
    let scope = BlobScope(POD.into());
    store
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    store.rotate_dek(&scope).await.unwrap();
    f.clock.0.store(DEFAULT_DEK_TTL.as_secs(), Ordering::SeqCst);
    // Pause the unwrap of the retired DEK, after the job read the old pointer.
    f.provider.pause.store(true, Ordering::SeqCst);
    use crate::crypt_http::serve;
    use axum::http::StatusCode;
    let root = "https://pod.example/";
    assert_eq!(
        serve(
            &*store,
            root,
            "/admin/crypt/reencrypt",
            Some(&format!("pod={POD}"))
        )
        .await,
        StatusCode::ACCEPTED
    );
    tokio::time::timeout(Duration::from_secs(5), f.provider.entered.notified())
        .await
        .unwrap();
    assert_eq!(
        serve(&*store, root, "/admin/crypt/rewrap", None).await,
        StatusCode::CONFLICT
    );
    let winner = store
        .write(ALICE, Bytes::from_static(b"winner"), "text/plain")
        .await
        .unwrap();
    f.provider.release.notify_one();
    store.lifecycle().wait_for_crypt().await;
    assert_eq!(store.read(ALICE).await.unwrap().meta, winner);
    assert_eq!(store.read(ALICE).await.unwrap().body, "winner");
    assert_eq!(f.backend.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn legacy_migration_reports_reserved_magic_and_keeps_the_original_on_failure() {
    let f = Fixture::new();
    let legacy = f
        .plain()
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    let malformed = format!("{ALICE}-bad");
    let bad = f
        .plain()
        .write(&malformed, Bytes::from_static(b"SQLB"), "text/plain")
        .await
        .unwrap();
    let store = f.encrypted().await;
    let scope = BlobScope(POD.into());
    f.backend.refuse.store(true, Ordering::SeqCst);
    assert!(store.reencrypt(&scope).await.is_err());
    assert_eq!(store.read(ALICE).await.unwrap().meta, legacy);
    assert!(store.reencrypt(&scope).await.is_err());
    let migrated = store.read(ALICE).await.unwrap();
    assert_eq!(migrated.meta.etag, legacy.etag);
    assert_eq!(migrated.body, BODY);
    assert!(envelope_key(&migrated.meta.blob_key));
    assert!(!f.backend.exists(&legacy.blob_key).await.unwrap());
    assert_eq!(store.meta(&malformed).await.unwrap(), Some(bad.clone()));
    assert_eq!(f.backend.get(&bad.blob_key).await.unwrap(), "SQLB");
}

#[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
fn disk_holds_body(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            return disk_holds_body(&path);
        }
        let bytes = std::fs::read(path).unwrap();
        bytes.windows(BODY.len()).any(|part| part == BODY)
    })
}

#[cfg(all(feature = "embedded-sparq", feature = "blob-fs"))]
#[tokio::test]
async fn reopen_mid_rewrap_and_mid_reencrypt_preserves_each_committed_snapshot() {
    use crate::store::{blob_fs::FsBlobStore, EmbeddedSparqClient};

    let dir = tempfile::tempdir().unwrap();
    let open_store = |provider| {
        let index = EmbeddedSparqClient::open_or_create(&dir.path().join("index")).unwrap();
        let bytes = FsBlobStore::open(dir.path().join("blobs")).unwrap();
        let store = CompositeStore::with_body_cache(index, bytes, BodyCache::disabled());
        store.encrypt_blobs(
            provider,
            CryptScheme::Solid,
            CryptOptions {
                ttl: Duration::ZERO,
                ..Default::default()
            },
        )
    };
    let scope = BlobScope(POD.into());
    let iris = [ALICE, "https://pod.example/alice/second"];
    let store = open_store(provider(1)).await.unwrap();
    let mut before = Vec::new();
    for iri in iris {
        store
            .write(iri, Bytes::from_static(BODY), "text/plain")
            .await
            .unwrap();
        // Compare at the embedded index's persisted timestamp precision.
        before.push(store.meta(iri).await.unwrap().unwrap());
    }
    store.rotate_dek(&scope).await.unwrap();
    let keys = store.blob.records.all().await.unwrap();
    assert_eq!(keys.len(), 2);
    drop(store);

    let transition = transition_provider();
    let store = open_store(transition.clone()).await.unwrap();
    // Stop the actual job at the next provider call after its first durable swap.
    transition.pause_at.store(
        transition.calls.load(Ordering::SeqCst) + 2,
        Ordering::SeqCst,
    );
    tokio::select! {
        _ = transition.entered.notified() => {}
        result = store.rewrap() => panic!("missed interruption: {result:?}"),
    }
    drop(store);
    assert!(open_store(provider(1)).await.is_err());
    assert!(open_store(provider(2)).await.is_err());
    let store = open_store(transition).await.unwrap();
    for (iri, original) in iris.iter().zip(&before) {
        let resource = store.read(iri).await.unwrap();
        assert_eq!(&resource.meta, original);
        assert_eq!(resource.body, BODY);
    }
    store.rewrap().await.unwrap();
    for key in &keys {
        let after = store.blob.records.load(&key.id().unwrap()).await.unwrap();
        assert_ne!(key.wrapped, after.wrapped);
        assert_eq!(key.current, after.current);
        assert_eq!(key.reserved_seals, after.reserved_seals);
    }
    drop(store);

    let active = provider(2);
    let store = open_store(active.clone()).await.unwrap();
    // TTL zero requires one unwrap for the old body and one for the new write.
    active
        .pause_at
        .store(active.calls.load(Ordering::SeqCst) + 3, Ordering::SeqCst);
    tokio::select! {
        _ = active.entered.notified() => {}
        result = store.reencrypt(&scope) => panic!("missed interruption: {result:?}"),
    }
    drop(store);
    assert!(!disk_holds_body(&dir.path().join("blobs")));
    let store = open_store(provider(2)).await.unwrap();
    let mut migrated = 0;
    for (iri, old) in iris.iter().zip(&before) {
        let resource = store.read(iri).await.unwrap();
        assert_eq!(resource.body, BODY);
        assert_eq!(resource.meta.etag, old.etag);
        migrated += usize::from(resource.meta.blob_key != old.blob_key);
    }
    assert_eq!(migrated, 1);
    store.reencrypt(&scope).await.unwrap();
    drop(store);
    let store = open_store(provider(2)).await.unwrap();
    let current = keys.iter().find(|k| k.current).unwrap().id().unwrap();
    for (iri, old) in iris.iter().zip(&before) {
        let resource = store.read(iri).await.unwrap();
        assert_eq!(resource.body, BODY);
        assert_eq!(resource.meta.etag, old.etag);
        assert_eq!(resource.meta.last_modified, old.last_modified);
        let raw = store.blob.inner.get(&resource.meta.blob_key).unwrap();
        assert_eq!(parse_header(&raw).unwrap().dek_id, current);
        assert!(!raw.windows(BODY.len()).any(|bytes| bytes == BODY));
        assert!(!store.blob.inner.exists(&old.blob_key).unwrap());
    }
}

#[tokio::test]
async fn nested_solid_admin_uses_the_same_first_segment_as_resource_writes() {
    use axum::http::StatusCode;

    let base = "https://pod.example/tenant/solid";
    let store = Fixture::new().encrypted().await;
    let http = Http::new_at(store.clone(), base).await;
    let iri = crate::ldp::target::parse_target(base, "/file").unwrap().iri;
    let before = store
        .write(&iri, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    let pod = "https://pod.example/tenant/";
    let key = current(&store, pod).await;
    for (path, status) in [
        ("rotate-dek", StatusCode::NO_CONTENT),
        ("reencrypt", StatusCode::ACCEPTED),
    ] {
        for other in [
            "https://pod.example/sibling/",
            "https://pod.example/tenant/solid/",
        ] {
            let invalid = format!("/admin/crypt/{path}?pod={other}");
            assert_eq!(
                http.call("POST", &invalid, "text/plain", "").await.status(),
                StatusCode::BAD_REQUEST
            );
        }
        let valid = format!("/admin/crypt/{path}?pod={pod}");
        assert_eq!(
            http.call("POST", &valid, "text/plain", "").await.status(),
            status
        );
    }
    store.lifecycle().wait_for_crypt().await;
    let after = store.read(&iri).await.unwrap();
    assert_ne!(after.meta.blob_key, before.blob_key);
    assert_ne!(current(&store, pod).await.dek_id, key.dek_id);
    assert_eq!(after.body, BODY);
    assert_eq!(after.meta.etag, before.etag);
}

#[test]
fn a_fixed_scope_accepts_only_the_scopes_its_writes_use() {
    let fixed = CompositeStore::new(InMemorySparqClient::new(), InMemoryBlobStore::new())
        .with_blob_scope(BlobScopePolicy::Fixed(BlobScope("tenant".into())));
    let root = "https://pod.example/tenant/solid/";
    for iri in [
        "https://pod.example/tenant/solid/file",
        "https://pod.example/.lws/subscriptions/x",
    ] {
        assert!(fixed.accepts_pod(root, &fixed.blob_scope.scope(iri)));
    }
    for other in [
        root,
        "https://pod.example/tenant/",
        "https://other.example/",
    ] {
        assert!(!fixed.accepts_pod(root, &BlobScope(other.into())));
    }
}

#[tokio::test]
async fn solid_admin_denies_authenticated_read_only_access() {
    let store = Fixture::new().encrypted().await;
    let root = "https://pod.example/";
    store
        .write(root, Bytes::new(), "text/turtle")
        .await
        .unwrap();
    let acl = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>. <#reader> a acl:Authorization; \
         acl:agent <{}>; acl:accessTo <{root}>; acl:mode acl:Read.",
        common::WEBID,
    );
    store
        .write(&format!("{root}.acl"), acl.into(), "text/turtle")
        .await
        .unwrap();
    let http = Http::from_store(store);
    let response = http
        .call("POST", "/admin/crypt/rewrap", "text/plain", "")
        .await;
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn lws_admin_requires_authenticated_root_modify_and_correct_storage_scope() {
    use crate::lws::{router, tokens, LwsConfig};
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    let mut config = LwsConfig::new("https://pod.example/alice");
    let owner = "https://owner.example/#me";
    config.owner = Some(owner.into());
    let token = |subject| tokens::mint(&config, subject, "https://app.example/", &config.realm());
    let owner_token = token(owner);
    let outsider = token("https://other.example/#me");
    let f = Fixture::new();
    let store = CompositeStore::new(InMemorySparqClient::new(), f.backend.clone())
        .with_blob_scope(BlobScopePolicy::LwsStorage(BlobScope(POD.into())))
        .encrypt_blobs(f.provider.clone(), CryptScheme::Lws, f.options())
        .await
        .unwrap();
    let app = router(store.clone(), config).await.unwrap();
    let before = current(&store, POD).await.dek_id;
    for (who, pod, expected) in [
        (None, POD, StatusCode::UNAUTHORIZED),
        (Some(&outsider), POD, StatusCode::FORBIDDEN),
        (
            Some(&owner_token),
            "https://pod.example/",
            StatusCode::BAD_REQUEST,
        ),
        (Some(&owner_token), POD, StatusCode::NO_CONTENT),
    ] {
        let mut request = Request::post(format!("/admin/crypt/rotate-dek?pod={pod}"));
        if let Some(bearer) = who {
            request = request.header("authorization", format!("Bearer {bearer}"));
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(
            current(&store, POD).await.dek_id == before,
            !expected.is_success()
        );
    }
}
