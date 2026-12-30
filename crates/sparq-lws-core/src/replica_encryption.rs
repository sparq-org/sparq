use super::*;

#[test]
fn enabling_encryption_stops_the_old_replica_until_an_encrypted_bootstrap() {
    run(async {
        let site = Site::new();
        let writer = site.boot(&site.writer(false), true).await;
        site.put(&writer, "/item", "old plaintext").await;
        let relay = Relay::start(&site, &writer).await;
        let image = site.image(&writer).await;
        let (old, replica) = site.follow(&image, relay.url(), 2500).await;
        relay.polling().await;
        assert_eq!(
            body(site.read(&replica, "/item").await).await,
            "old plaintext"
        );
        let previous = site.position(&writer).await;
        relay.feed(Mode::Pause);
        writer.stop().await;

        let writer = site.boot(&site.writer(true), false).await;
        relay.target(&writer);
        site.put(&writer, "/encrypted", "new secret").await;
        let encrypted = writer
            .index
            .get_meta(&format!("{BASE_URL}/encrypted"))
            .await
            .unwrap();
        assert!(encrypted.blob_key.starts_with("e1-"));
        refused(site.read(&replica, "/encrypted").await).await;
        stopped(&site, &replica, "fingerprint").await;
        relay.feed(Mode::Pass);
        refused(site.read(&replica, "/item").await).await;
        replica.stop().await;
        relay.stop().await;
        assert_eq!(
            Graph::open_replica(&old.0.join("index"))
                .unwrap()
                .shipping_history()
                .unwrap()
                .position(),
            previous
        );

        let configured = |data: &Directory| {
            site.config(
                data,
                &[
                    (ENV_SHIP_TOKEN, SECRET),
                    (ENV_REPLICA_OF, &writer.listener.url),
                    (ENV_CRYPT_PROVIDER, "local"),
                ],
            )
        };
        assert!(
            configured(&old).open_embedded().await.is_err(),
            "the plaintext replica cannot upgrade itself"
        );
        let image = site.image(&writer).await;
        let data = Directory::new();
        assert!(site
            .follower(&data, &writer.listener.url, 2500)
            .bootstrap_replica(&image)
            .await
            .is_err());
        let cfg = configured(&data);
        cfg.bootstrap_replica(&image).await.unwrap();
        let fresh = site.boot(&cfg, false).await;
        assert_eq!(
            body(site.read(&fresh, "/item").await).await,
            "old plaintext"
        );
        assert_eq!(
            body(site.read(&fresh, "/encrypted").await).await,
            "new secret"
        );
        site.put(&writer, "/item", "rewritten encrypted").await;
        assert_eq!(
            body(site.read(&fresh, "/item").await).await,
            "rewritten encrypted"
        );
        fresh.stop().await;
        writer.stop().await;
    });
}

#[test]
fn undecoded_envelope_keys_never_return_a_body_in_either_pool() {
    use sparq_lws_core::store::{InMemorySparqClient, ResourceMeta};
    run(async {
        for prefix in ["e1-", "$pool$e1-"] {
            let key = format!("{prefix}0123456789abcdef0123456789abcdef");
            let meta = ResourceMeta {
                blob_key: key.clone(),
                etag: "\"sample\"".into(),
                content_type: "text/plain".into(),
                append_seq: 0,
                last_modified: None,
            };
            let index = InMemorySparqClient::new();
            let raw = InMemoryBlobStore::new();
            raw.put(&key, Bytes::from_static(b"opaque bytes"))
                .await
                .unwrap();
            index.put_meta(ITEM, meta.clone()).await.unwrap();
            let store = CompositeStore::new(index, raw);
            let error = store.read(ITEM).await.unwrap_err();
            assert!(error.to_string().contains("requires a decoder"), "{error}");
            assert!(store.read_at(ITEM, &meta).await.is_err());
        }
    });
}
