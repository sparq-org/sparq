use super::*;

const POD: &str = "https://pod.example/alice/";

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

    let mut previous = tempfile::NamedTempFile::new().unwrap();
    previous.write_all(&[1; 32]).unwrap();
    let mut transition = provider(2);
    transition.inner = Arc::new(
        Arc::try_unwrap(transition.inner)
            .unwrap()
            .with_previous_file(previous.path())
            .unwrap(),
    );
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
