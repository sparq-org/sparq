//! The offline command operates on a copy of an online image. No writer
//! connection or DPoP store is needed before the replica starts serving.
#![cfg(all(feature = "log-shipping", not(target_arch = "wasm32")))]

use sparq_lws_core::store::EmbeddedSparqClient;
use std::{fs, path::Path, process::Command};

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let item = entry.unwrap();
        let dest = to.join(item.file_name());
        if item.file_type().unwrap().is_dir() {
            copy_tree(&item.path(), &dest);
        } else {
            fs::copy(item.path(), dest).unwrap();
        }
    }
}

#[tokio::test]
async fn offline_bootstrap_installs_the_copied_position_once_and_refuses_restore() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("writer");
    let objects = root.path().join("objects");
    let image = root.path().join("copied-snapshot");
    let replica = root.path().join("replica");
    fs::create_dir(&data).unwrap();
    fs::create_dir(&objects).unwrap();
    let url = url::Url::from_directory_path(objects).unwrap();
    let marker = serde_json::json!({
        "schema":1, "index":{"major":1},
        "blobs":{"major":1, "backend":"object","url":url.as_str()}
    });
    fs::write(data.join("format.json"), marker.to_string()).unwrap();
    let writer = EmbeddedSparqClient::open_shipping_writer(&data, Default::default()).unwrap();
    let timestamp = writer.snapshot().await.unwrap();
    let position = writer.latest_shipping_image().unwrap().1;
    copy_tree(&data.join("snapshots").join(&timestamp), &image);
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_sparq-lws-core"));
        cmd.env_clear()
            .env("SOLID_SERVER_DATA_DIR", &replica)
            .env("SOLID_SERVER_BLOB_URL", url.as_str())
            .env("SOLID_SERVER_REPLICA_OF", "https://writer.example")
            .env("SOLID_SERVER_SHIP_TOKEN", "b".repeat(32));
        cmd
    };
    let bootstrap = || {
        command()
            .arg("bootstrap-replica")
            .arg(&image)
            .output()
            .unwrap()
    };
    let first = bootstrap();
    assert!(first.status.success(), "{first:?}");
    let second = bootstrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("new or empty"));
    let restore = command()
        .arg("restore-snapshot")
        .arg(&timestamp)
        .output()
        .unwrap();
    assert!(!restore.status.success());
    assert!(
        String::from_utf8_lossy(&restore.stderr).contains("replica"),
        "{restore:?}"
    );
    assert!(EmbeddedSparqClient::open_data_dir(&replica).is_err());
    assert!(EmbeddedSparqClient::open_shipping_writer(&replica, Default::default()).is_err());
    let client = EmbeddedSparqClient::open_replica(&replica).unwrap();
    assert_eq!(client.replica_history().await.unwrap().position(), position);
}
