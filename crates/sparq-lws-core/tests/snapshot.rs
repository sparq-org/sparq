//! Exercise the offline command as an operator would, without starting a listener.
#![cfg(all(
    feature = "embedded-sparq",
    feature = "blob-fs",
    not(target_arch = "wasm32")
))]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use bytes::Bytes;
use sparq_lws_core::store::{blob_fs::FsBlobStore, CompositeStore, EmbeddedSparqClient, Store};

const DOC: &str = "https://pod.example/item";
const FORMAT: &str = r#"{"schema":1,"index":{"major":1},"blobs":{"major":1}}"#;

fn open(data: &Path) -> (EmbeddedSparqClient, impl Store) {
    let client = EmbeddedSparqClient::open_data_dir(data).unwrap();
    let blobs = FsBlobStore::open(data.join("blobs")).unwrap();
    let store = CompositeStore::new(client.clone(), blobs);
    (client, store)
}

fn restore(data: &Path, id: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sparq-lws-core"))
        .env_clear()
        .env("SOLID_SERVER_DATA_DIR", data)
        .env("SOLID_SERVER_BIND", "invalid")
        .args(["restore-snapshot", id])
        .output()
        .unwrap()
}

#[tokio::test]
async fn offline_restore_takes_the_writer_lock_and_leaves_a_reusable_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    fs::write(data.join("format.json"), FORMAT).unwrap();
    let (index, store) = open(data);
    store
        .write(DOC, Bytes::from_static(b"before"), "text/plain")
        .await
        .unwrap();
    let old = store.meta(DOC).await.unwrap().unwrap();
    let id = index.snapshot().await.unwrap();
    store
        .write(DOC, Bytes::from_static(b"new"), "text/plain")
        .await
        .unwrap();
    let busy = restore(data, &id);
    assert!(!busy.status.success());
    assert!(
        String::from_utf8_lossy(&busy.stderr).contains("WouldBlock"),
        "{busy:?}"
    );
    assert_eq!(store.read(DOC).await.unwrap().body, b"new"[..]);
    drop((store, index));

    for _ in 0..2 {
        let output = restore(data, &id);
        assert!(output.status.success(), "{output:?}");
        let (_index, store) = open(data);
        let restored = store.read(DOC).await.unwrap();
        assert_eq!(restored.meta, old);
        assert_eq!(restored.body, b"before"[..]);
        store
            .write(DOC, Bytes::from_static(b"after"), "text/plain")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn offline_restore_rejects_invalid_images_before_replacing_the_index() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    fs::write(data.join("format.json"), FORMAT).unwrap();
    let (index, store) = open(data);
    let old = store
        .write(DOC, Bytes::from_static(b"old"), "text/plain")
        .await
        .unwrap();
    let id = index.snapshot().await.unwrap();
    store
        .write(DOC, Bytes::from_static(b"live"), "text/plain")
        .await
        .unwrap();
    let new = store.meta(DOC).await.unwrap().unwrap();
    drop((store, index));
    let snapshot = data.join("snapshots").join(&id);
    let refuses = |name: &str, expected: &str| {
        let output = restore(data, name);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{output:?}"
        );
    };
    refuses(&format!("../snapshots/{id}"), "decimal");
    fs::write(snapshot.join("format.json"), "{}").unwrap();
    refuses(&id, "format.json");
    fs::write(snapshot.join("format.json"), FORMAT).unwrap();
    // A different valid index must not be accepted against the old manifest.
    let (index, store) = open(data);
    let other = index.snapshot().await.unwrap();
    drop((index, store));
    let other_index = data.join("snapshots").join(other).join("index");
    fs::rename(snapshot.join("index"), snapshot.join("original")).unwrap();
    fs::rename(&other_index, snapshot.join("index")).unwrap();
    refuses(&id, "do not match");
    fs::rename(snapshot.join("index"), other_index).unwrap();
    fs::rename(snapshot.join("original"), snapshot.join("index")).unwrap();
    let suffix = old.blob_key.strip_prefix("b1-").unwrap();
    let path = data
        .join("blobs/objects")
        .join(&suffix[..2])
        .join(&suffix[2..4])
        .join(&old.blob_key);
    fs::rename(&path, data.join("saved")).unwrap();
    refuses(&id, "missing blob");
    fs::create_dir(&path).unwrap();
    refuses(&id, "regular file");
    let (_index, store) = open(data);
    let live = store.read(DOC).await.unwrap();
    assert_eq!(live.meta, new);
    assert_eq!(live.body, b"live"[..]);
}
