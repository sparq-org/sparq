#![cfg(not(target_arch = "wasm32"))]

use std::sync::Arc;

use bytes::Bytes;
use futures_util::TryStreamExt;
use object_store::{local::LocalFileSystem, path::Path, ObjectStoreExt};
use sparq_lws_blob_object::{Error, ObjectBlobStore};

const KEY: &str = "b1-0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn key_lists_are_stored_once_beside_the_blobs_and_removed_alone() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(LocalFileSystem::new_with_prefix(dir.path()).unwrap());
    let store = ObjectBlobStore::new(raw.clone(), "tenant/blobs").unwrap();
    assert!(store.key_list_ids().await.unwrap().is_empty());
    assert_eq!(store.key_list("12").await, Err(Error::NotFound));

    let list = Bytes::from_static(b"list");
    store.put(KEY, Bytes::from_static(b"body")).await.unwrap();
    store.put_key_list("12", list.clone()).await.unwrap();
    // A retry whose first answer was lost succeeds. Other bytes never replace a list.
    store.put_key_list("12", list.clone()).await.unwrap();
    assert_eq!(
        store.put_key_list("12", Bytes::from_static(b"other")).await,
        Err(Error::AlreadyExists)
    );
    store.put_key_list("7", Bytes::new()).await.unwrap();
    assert_eq!(store.key_list("12").await.unwrap(), list);
    let path = Path::from("tenant/blobs/pins/12");
    assert_eq!(raw.get(&path).await.unwrap().bytes().await.unwrap(), list);

    for foreign in [
        "tenant/blobs/pins/x",
        "tenant/blobs/pins/12a",
        "tenant/blobs/pins/3/4",
        "tenant/blobs/5",
        "tenant/blobs-other/pins/6",
    ] {
        raw.put(&Path::from(foreign), Bytes::new().into())
            .await
            .unwrap();
    }
    let mut ids = store.key_list_ids().await.unwrap();
    ids.sort_unstable();
    assert_eq!(ids, ["12", "7"]);
    // The orphan sweep deletes what this listing yields.
    let blobs: Vec<_> = store.list().try_collect().await.unwrap();
    assert_eq!(blobs.len(), 1);
    assert_eq!(blobs[0].key, KEY);

    store.delete_key_list("12").await.unwrap();
    store.delete_key_list("12").await.unwrap();
    assert_eq!(store.key_list_ids().await.unwrap(), ["7"]);
    assert_eq!(store.get(KEY).await.unwrap(), "body");
}

#[tokio::test]
async fn key_list_ids_are_decimal() {
    let dir = tempfile::tempdir().unwrap();
    let store = ObjectBlobStore::new(
        Arc::new(LocalFileSystem::new_with_prefix(dir.path()).unwrap()),
        "blobs",
    )
    .unwrap();
    for id in ["", "-1", "1.5", "../1", "1/2", " 1", "١", KEY] {
        let refused = Err(Error::InvalidKey);
        assert_eq!(store.put_key_list(id, Bytes::new()).await, refused, "{id}");
        assert_eq!(store.key_list(id).await, Err(Error::InvalidKey));
        assert_eq!(store.delete_key_list(id).await, Err(Error::InvalidKey));
    }
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
}
