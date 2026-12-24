//! No byte-plane deletion can remove a wrapped data key, whatever an index row names.

use super::*;

/// Damage `victim`'s row so that it points at key material, then drive every path that ends in
/// a byte-plane deletion: overwrite, delete, the raw seam and a sweep with no grace period.
async fn deletions_keep_every_key<S: SparqClient, B: BlobStore>(
    store: CompositeStore<S, EncryptingBlobStore<B, Provider>>,
    clock: &ManualClock,
) {
    store
        .write(ALICE, Bytes::from_static(BODY), "text/plain")
        .await
        .unwrap();
    let victim = "https://pod.example/alice/victim";
    let intact = store
        .write(victim, Bytes::from_static(b"victim"), "text/plain")
        .await
        .unwrap();
    let saved = store.blob.records.all().await.unwrap();
    assert_eq!(saved.len(), 1);
    let id = saved[0].id().unwrap();
    // Writes reserve seals in the record. Everything else in it is the key and must not change.
    let key = async || {
        let row = store.sparq.get_meta(&record_iri(&id)).await.unwrap();
        let mut record: serde_json::Value = serde_json::from_str(&row.etag).unwrap();
        record.as_object_mut().unwrap().remove("reserved_seals");
        record
    };
    let original = key().await;

    for name in [
        record_iri(&id),
        DATA_KEY_CONTAINER.to_owned(),
        hex(&id),
        format!("keys/{}", hex(&id)),
    ] {
        let mut damaged = intact.clone();
        damaged.blob_key.clone_from(&name);
        // A backend may refuse the name or find nothing under it. Neither touches a key.
        let _ = store.blob.delete(&name).await;
        assert!(
            !store
                .blob
                .delete_if_unchanged(&name, 0)
                .await
                .unwrap_or(false),
            "{name}"
        );
        store.sparq.put_meta(victim, damaged.clone()).await.unwrap();
        store
            .write(victim, Bytes::from_static(b"replaced"), "text/plain")
            .await
            .unwrap();
        store.sparq.put_meta(victim, damaged).await.unwrap();
        store.delete(victim, None).await.unwrap();
        reconcile_orphans(
            store.sparq.as_ref(),
            store.blob.as_ref(),
            &ReconcileOptions {
                grace: Duration::ZERO,
                dry_run: false,
            },
        )
        .await
        .unwrap();
        let _ = store.finish_reclaims().await;

        assert_eq!(key().await, original, "{name}");
        assert_eq!(
            store.sparq.list_children(DATA_KEY_CONTAINER).await.unwrap(),
            [record_iri(&id)],
            "{name}"
        );
        // Expire the cached key, so this read must unwrap the stored record again.
        let unwraps = store.blob.provider.unwraps.load(Ordering::SeqCst);
        clock
            .0
            .fetch_add(DEFAULT_DEK_TTL.as_secs(), Ordering::SeqCst);
        assert_eq!(store.read(ALICE).await.unwrap().body, BODY, "{name}");
        assert_eq!(
            store.blob.provider.unwraps.load(Ordering::SeqCst),
            unwraps + 1,
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_row_naming_a_key_cannot_remove_it() {
    let f = Fixture::new();
    deletions_keep_every_key(f.encrypted().await, &f.clock).await;
}

#[cfg(all(feature = "blob-fs", feature = "embedded-sparq"))]
#[tokio::test]
async fn a_row_naming_a_key_cannot_remove_it_from_a_native_data_directory() {
    use crate::store::{blob_fs::FsBlobStore, EmbeddedSparqClient};
    let dir = tempfile::tempdir().unwrap();
    let f = Fixture::new();
    let store = CompositeStore::with_body_cache(
        EmbeddedSparqClient::open_or_create(&dir.path().join("index")).unwrap(),
        FsBlobStore::open(dir.path().join("blobs")).unwrap(),
        BodyCache::disabled(),
    )
    .encrypt_blobs(f.provider.clone(), CryptScheme::Solid, f.options())
    .await
    .unwrap();
    deletions_keep_every_key(store, &f.clock).await;
}
