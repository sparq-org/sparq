//! Restart, crash and orphan-sweep invariants of the real executable over the optional byte
//! planes: encrypted bodies, object storage, and both together.
#![cfg(all(
    unix,
    feature = "embedded-sparq",
    feature = "blob-fs",
    any(feature = "crypt", feature = "blob-object")
))]

mod common;
#[path = "common/durable.rs"]
#[allow(dead_code)]
mod durable;

use std::collections::BTreeSet;
use std::time::Duration;

use bytes::Bytes;
use durable::{payload, Corpus, Fixture, Mode};
use sparq_lws_core::store::{
    reconcile_orphans, BlobStore, EmbeddedSparqClient, ReconcileOptions, SparqClient,
};

const TEST_DEADLINE: Duration = Duration::from_secs(240);
const BINARY: &str = "application/octet-stream";

async fn bounded(work: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(TEST_DEADLINE, work)
        .await
        .expect("restart test exceeded deadline");
}

/// Restart after SIGTERM and after SIGKILL, then sweep one planted orphan and serve again.
async fn restarts(f: &Fixture, blobs: &impl BlobStore, encrypted: bool) {
    let server = f.boot().await;
    let corpus = Corpus::write(f).await;
    server.stop();

    let server = f.boot().await;
    corpus.verify(f).await;
    // This write is recovered from the journals: SIGKILL skips shutdown compaction.
    f.put("/journalled.bin", payload(5, 70_001), BINARY).await;
    server.kill();

    let server = f.boot().await;
    corpus.verify(f).await;
    assert_eq!(
        f.snapshot("/journalled.bin").await.body,
        payload(5, 70_001),
        "a write acknowledged before SIGKILL"
    );
    server.stop();

    sweep(f, blobs, encrypted).await;
    let server = f.boot().await;
    corpus.verify(f).await;
    assert_eq!(f.snapshot("/journalled.bin").await.body, payload(5, 70_001));
    server.stop();
}

/// The server is stopped, so this owns the index lock and nothing races a zero grace period.
async fn sweep(f: &Fixture, blobs: &impl BlobStore, encrypted: bool) {
    let index = EmbeddedSparqClient::open_or_create(&f.data().join("index")).unwrap();
    let orphan = "b1-00000000000000000000000000000000";
    blobs
        .put(orphan, Bytes::from_static(b"orphan"))
        .await
        .unwrap();
    // Service markers and key records carry an empty pointer, which names no blob.
    let mut referenced: BTreeSet<String> = index
        .referenced_blob_keys()
        .await
        .unwrap()
        .into_iter()
        .filter(|key| !key.is_empty())
        .collect();
    assert!(referenced.len() > 5, "the corpus must reach this plane");
    referenced.insert(orphan.into());
    assert_eq!(stored(blobs).await, referenced, "before the sweep");
    let options = ReconcileOptions {
        grace: Duration::ZERO,
        dry_run: false,
    };
    let report = reconcile_orphans(&index, blobs, &options).await.unwrap();
    assert_eq!((report.deleted, report.delete_errors), (1, 0));
    referenced.remove(orphan);
    assert_eq!(stored(blobs).await, referenced, "after the sweep");

    let mut envelopes = 0;
    for key in &referenced {
        let body = blobs.get(key).await.unwrap();
        if !encrypted {
            assert!(!body.starts_with(b"SQLB"), "{key}");
        } else if key.trim_start_matches("$pool$").starts_with("e1-") {
            envelopes += 1;
            assert!(body.starts_with(b"SQLB\x01"), "{key}");
            for plain in [payload(9, 64), payload(4, 64), payload(5, 64)] {
                assert!(!body.windows(64).any(|bytes| bytes == plain), "{key}");
            }
        } else {
            // Only the Solid root and its ACL, which the fixture provisions offline.
            assert_eq!(f.mode, Mode::Solid, "plaintext body {key}");
        }
    }
    if encrypted {
        let provisioned = if f.mode == Mode::Solid { 2 } else { 0 };
        assert_eq!(envelopes + provisioned, referenced.len());
    }
}

async fn stored(blobs: &impl BlobStore) -> BTreeSet<String> {
    blobs
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.key)
        .collect()
}

#[cfg(feature = "crypt")]
mod crypt {
    use super::common::process::Directory;
    use super::*;
    use sparq_lws_core::store::blob_fs::FsBlobStore;

    const KEK: &str = "SOLID_SERVER_CRYPT_LOCAL_KEK_FILE";

    fn kek(directory: &Directory, name: &str, bytes: &[u8], mode: u32) -> String {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let path = directory.0.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(bytes).unwrap();
        // Set it explicitly: the umask masks the mode given to open.
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .unwrap();
        path.to_str().unwrap().to_owned()
    }

    /// The key file lives outside the data directory. Keep its directory for the whole test.
    pub fn local(keys: &Directory) -> Vec<(String, String)> {
        vec![
            ("SOLID_SERVER_CRYPT_PROVIDER".into(), "local".into()),
            (KEK.into(), kek(keys, "kek", &[0x37; 32], 0o600)),
        ]
    }

    async fn encrypted_restarts(mode: Mode) {
        let keys = Directory::new();
        let open = |data: &std::path::Path| FsBlobStore::open(data.join("blobs")).unwrap();
        let f = Fixture::on_plane(mode, local(&keys), open).await;
        restarts(&f, &open(&f.data()), true).await;
    }

    #[tokio::test]
    async fn encrypted_filesystem_restarts_solid() {
        bounded(encrypted_restarts(Mode::Solid)).await;
    }

    #[tokio::test]
    async fn encrypted_filesystem_restarts_lws() {
        bounded(encrypted_restarts(Mode::Lws)).await;
    }

    /// Each unusable key stops the boot with its reason and without a panic, serves nothing,
    /// and leaves the directory usable with the right key.
    async fn unusable_keys_refuse_the_boot(mode: Mode) {
        let keys = Directory::new();
        let open = |data: &std::path::Path| FsBlobStore::open(data.join("blobs")).unwrap();
        let f = Fixture::on_plane(mode, local(&keys), open).await;
        let server = f.boot().await;
        f.put("/kept.bin", payload(3, 4097), BINARY).await;
        let kept = f.snapshot("/kept.bin").await;
        server.stop();
        let marker = std::fs::read(f.data().join("format.json")).unwrap();
        let before = stored(&open(&f.data())).await;

        let absent = keys.0.join("absent").to_str().unwrap().to_owned();
        for (key, reason) in [
            (kek(&keys, "wrong", &[0x38; 32], 0o600), "wrong KEK"),
            (kek(&keys, "short", &[0x37; 31], 0o600), KEK),
            (kek(&keys, "shared", &[0x37; 32], 0o644), KEK),
            (absent, KEK),
        ] {
            let output = f.start_with(&[(KEK, &key)]).finish();
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert_eq!(output.status.code(), Some(1), "{key}: {stderr}");
            assert!(stderr.contains(reason), "{key}: {stderr}");
            assert!(!stderr.contains("panicked"), "{key}: {stderr}");
            assert!(!stderr.contains(&key), "key path in the log: {stderr}");
        }
        assert_eq!(std::fs::read(f.data().join("format.json")).unwrap(), marker);
        assert_eq!(stored(&open(&f.data())).await, before);
        let server = f.boot().await;
        assert_eq!(f.snapshot("/kept.bin").await, kept);
        server.stop();
    }

    #[tokio::test]
    async fn unusable_keys_refuse_the_boot_solid() {
        bounded(unusable_keys_refuse_the_boot(Mode::Solid)).await;
    }

    #[tokio::test]
    async fn unusable_keys_refuse_the_boot_lws() {
        bounded(unusable_keys_refuse_the_boot(Mode::Lws)).await;
    }
}

#[cfg(feature = "blob-object")]
mod object {
    use super::common::process::Directory;
    use super::*;
    use sparq_lws_core::store::blob_object::{ObjectBlobAdapter, ObjectBlobStore};
    use std::collections::BTreeMap;

    async fn object_restarts(
        mode: Mode,
        url: &str,
        options: BTreeMap<String, String>,
        crypt: Vec<(String, String)>,
    ) {
        let blobs = ObjectBlobAdapter(ObjectBlobStore::from_url(url, &options).unwrap());
        let encrypted = !crypt.is_empty();
        let mut settings = crypt;
        settings.push(("SOLID_SERVER_BLOB_URL".into(), url.into()));
        settings.push((
            "SOLID_SERVER_BLOB_OPTIONS".into(),
            serde_json::to_string(&options).unwrap(),
        ));
        let f = Fixture::on_plane(mode, settings, |_| blobs.clone()).await;
        restarts(&f, &blobs, encrypted).await;
        assert!(
            !f.data().join("blobs").exists(),
            "no body may fall back to the data directory"
        );
    }

    async fn local_directory(mode: Mode, crypt: Vec<(String, String)>) {
        let objects = Directory::new();
        let url = url::Url::from_directory_path(&objects.0).unwrap();
        object_restarts(mode, url.as_str(), BTreeMap::new(), crypt).await;
    }

    #[tokio::test]
    async fn object_directory_restarts_solid() {
        bounded(local_directory(Mode::Solid, Vec::new())).await;
    }

    #[tokio::test]
    async fn object_directory_restarts_lws() {
        bounded(local_directory(Mode::Lws, Vec::new())).await;
    }

    #[cfg(feature = "crypt")]
    #[tokio::test]
    async fn encrypted_object_directory_restarts_lws() {
        let keys = Directory::new();
        bounded(local_directory(Mode::Lws, super::crypt::local(&keys))).await;
    }

    /// Each run gets its own prefix below the dedicated test bucket.
    async fn minio(mode: Mode, crypt: Vec<(String, String)>) {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
        let run = Directory::new();
        let url = format!(
            "{}/{}",
            var("LWS_BLOB_TEST_URL").trim_end_matches('/'),
            run.0.file_name().unwrap().to_str().unwrap()
        );
        let options = [
            ("aws_endpoint", var("LWS_BLOB_TEST_ENDPOINT")),
            ("aws_access_key_id", var("LWS_BLOB_TEST_ACCESS_KEY")),
            ("aws_secret_access_key", var("LWS_BLOB_TEST_SECRET_KEY")),
            ("aws_region", "us-east-1".into()),
            ("aws_allow_http", "true".into()),
            ("aws_virtual_hosted_style_request", "false".into()),
            ("aws_conditional_put", "etag".into()),
        ]
        .map(|(name, value)| (name.to_owned(), value));
        object_restarts(mode, &url, options.into(), crypt).await;
    }

    #[tokio::test]
    #[ignore = "requires a dedicated MinIO bucket and the dependency's aws feature"]
    async fn minio_restarts_solid() {
        bounded(minio(Mode::Solid, Vec::new())).await;
    }

    #[tokio::test]
    #[ignore = "requires a dedicated MinIO bucket and the dependency's aws feature"]
    async fn minio_restarts_lws() {
        bounded(minio(Mode::Lws, Vec::new())).await;
    }

    #[cfg(feature = "crypt")]
    #[tokio::test]
    #[ignore = "requires a dedicated MinIO bucket and the dependency's aws feature"]
    async fn minio_encrypted_restarts_lws() {
        let keys = Directory::new();
        bounded(minio(Mode::Lws, super::crypt::local(&keys))).await;
    }
}
