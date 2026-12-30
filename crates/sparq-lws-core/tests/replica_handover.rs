//! A planned handover with the real executable: the server ends by itself, and both commands run
//! on its files. `src/handover_tests.rs` covers running replicas inside one process. Here they
//! need a real Redis, which only the ignored test uses:
//!
//! ```sh
//! PSS_IT_REDIS_URL=redis://127.0.0.1:6379 cargo test -p sparq-lws-core \
//!   --features log-shipping --test replica_handover -- --ignored
//! ```
#![cfg(all(unix, feature = "log-shipping", feature = "blob-fs"))]

mod common;
#[path = "common/durable.rs"]
#[allow(dead_code)]
mod durable;

use common::process::Directory;
use durable::{local_endpoint, success, Fixture, Mode};
use reqwest::StatusCode;
use serde_json::{json, Value};
use sparq_lws_core::{
    lws::jose::EcKey,
    store::{
        blob_object::{ObjectBlobAdapter, ObjectBlobStore},
        EmbeddedSparqClient,
    },
};
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    process::{Command, Output},
};

const FEED: &str = "the-token-of-the-feed-0123456789abcdef";
const DRAINER: &str = "the-token-of-the-drain-0123456789abcdef";
const SNAPSHOT: &str = "the-token-of-the-snapshots";
const WRITER: [(&str, &str); 3] = [
    ("SOLID_SERVER_SHIP_TOKEN", FEED),
    ("SOLID_SERVER_DRAIN_TOKEN", DRAINER),
    ("SOLID_SERVER_SNAPSHOT_TOKEN", SNAPSHOT),
];

/// Run one command on a stopped server's files.
fn run(f: &Fixture, extra: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sparq-lws-core"));
    command
        .env_clear()
        .env("SOLID_SERVER_BASE_URL", &f.base)
        .env("SOLID_SERVER_DATA_DIR", f.data())
        .env("SOLID_SERVER_SHIP_TOKEN", FEED);
    for (key, value) in &f.settings {
        command.env(key, value);
    }
    for (key, value) in extra {
        command.env(key, value);
    }
    command.args(args).output().unwrap()
}

async fn operator(f: &Fixture, path: &str, token: &str, ask: Value) -> Value {
    let request = f.client.post(format!("{}{path}", f.endpoint));
    let response = request.bearer_auth(token).json(&ask).send().await.unwrap();
    success(response, path).await.json().await.unwrap()
}

/// A stopped writer's host, with its bodies in `objects`.
async fn storage(objects: &Directory) -> Fixture {
    let url = url::Url::from_directory_path(&objects.0).unwrap();
    let settings = vec![("SOLID_SERVER_BLOB_URL".to_owned(), url.to_string())];
    Fixture::on_plane(Mode::Solid, settings, |_| {
        let store = ObjectBlobStore::from_url(url.as_str(), &BTreeMap::<String, String>::new());
        ObjectBlobAdapter(store.unwrap())
    })
    .await
}

/// Another host for the same storage under the same public address.
fn host(f: &Fixture) -> Fixture {
    Fixture {
        directory: Directory::new(),
        base: f.base.clone(),
        endpoint: local_endpoint(),
        mode: f.mode,
        client: f.client.clone(),
        key: EcKey::generate_thumbprinted(),
        settings: f.settings.clone(),
    }
}

fn following<'a>(writer: &'a Fixture, name: &'a str) -> [(&'a str, &'a str); 4] {
    [
        ("SOLID_SERVER_REPLICA_OF", &writer.endpoint),
        ("SOLID_SERVER_REPLICA_NAME", name),
        ("SOLID_SERVER_SHIP_TOKEN", FEED),
        // Together with the replica's wait, below the writer's reclaim delay.
        ("SOLID_SERVER_REQUEST_TIMEOUT_SECS", "30"),
    ]
}

/// Install a new snapshot of the running `writer` on each of `hosts`.
async fn bootstrap(writer: &Fixture, hosts: &[&Fixture]) {
    let snapshot = operator(writer, "/admin/snapshot", SNAPSHOT, Value::Null).await;
    let image = writer.data().join("snapshots");
    let image = image.join(snapshot["timestamp"].as_str().unwrap());
    let args = ["bootstrap-replica", image.to_str().unwrap()];
    for host in hosts {
        let installed = run(host, &following(writer, "any"), &args);
        assert!(installed.status.success(), "{installed:?}");
    }
}

/// A compaction puts another directory in its place.
fn inode(f: &Fixture) -> u64 {
    std::fs::metadata(f.data().join("index")).unwrap().ino()
}

#[tokio::test]
async fn the_server_ends_and_the_commands_move_the_writer() {
    let objects = Directory::new();
    let a = storage(&objects).await;
    let b = host(&a);
    let replica = following(&a, "b");

    let writer = a.boot_with(&WRITER).await;
    a.put("/item.txt", "first".into(), "text/plain").await;
    bootstrap(&a, &[&b]).await;
    a.put("/item.txt", "moved".into(), "text/plain").await;

    // Follow in the replica's name: apply what is new, then ask from there.
    let mut graph = sparq_core::Graph::open_replica(&b.data().join("index")).unwrap();
    let position = loop {
        let position = graph.shipping_history().unwrap().position().to_string();
        let (timeline, after) = position.split_once('.').unwrap();
        let asked = a
            .client
            .post(format!("{}/admin/ship", a.endpoint))
            .bearer_auth(FEED)
            .header("x-sparq-replica", "b")
            .json(&json!({"timeline": timeline, "after": after.parse::<u64>().unwrap()}));
        let reply = asked.send().await.unwrap();
        if reply.status() == StatusCode::NO_CONTENT {
            break position;
        }
        let entries = success(reply, "feed").await.bytes().await.unwrap();
        graph.apply_shipped(&entries).unwrap();
    };
    drop(graph);
    let before = inode(&a);
    let done = operator(&a, "/admin/handover", DRAINER, json!({"wait_for": ["b"]})).await;
    let token = done["token"].as_str().unwrap();
    assert!(token.starts_with(&format!("{position}.")), "{done}");
    let output = writer.finish();
    let log = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(0), "{log}");
    assert!(log.contains(&format!("Token: {token}")), "{log}");
    // Nothing is compacted for whoever goes on: only the marker has changed.
    assert_eq!(inode(&a), before);
    let index = EmbeddedSparqClient::open_replica(&a.data()).unwrap();
    let kept = index.replica_history().await.unwrap().position();
    assert_eq!(kept.to_string(), position);
    drop(index);

    // The old directory answers with the same token, and is no writer any more.
    let again = run(&a, &[], &["handover-token"]);
    assert!(
        again.status.success() && again.stderr.is_empty(),
        "{again:?}"
    );
    assert_eq!(again.stdout, format!("{token}\n").into_bytes());
    let refused = a.start_with(&WRITER).finish();
    assert_eq!(refused.status.code(), Some(1));

    let other = token.replacen(&position, &format!("{position}1"), 1);
    for args in [
        &["promote"][..],
        &["promote", "--at"],
        &["promote", "--at", ""],
        &["promote", "--at", &other],
        &["handover-token"],
    ] {
        let refused = run(&b, &replica, args);
        assert_eq!(refused.status.code(), Some(1), "{args:?}: {refused:?}");
        assert!(refused.stdout.is_empty());
    }
    let promoted = run(&b, &replica, &["promote", "--at", token]);
    assert!(promoted.status.success(), "{promoted:?}");
    let writer = b.boot_with(&WRITER).await;
    assert_eq!(b.snapshot("/item.txt").await.body, b"moved");
    b.put("/item.txt", "changed".into(), "text/plain").await;
    assert_eq!(b.snapshot("/item.txt").await.body, b"changed");
    // The token is used up, although the old directory is still at its position.
    let refused = run(&a, &[], &["promote", "--at", token]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    writer.stop();
}

#[tokio::test]
async fn the_older_of_two_writers_ends_and_stays_away() {
    let objects = Directory::new();
    let a = storage(&objects).await;
    let b = host(&a);
    let mut settings = WRITER.to_vec();
    // Overwritten bytes are deleted after this, and the writer looks who owns them.
    settings.push(("SOLID_SERVER_RECLAIM_DELAY_SECS", "1"));
    let writer = a.boot_with(&settings).await;
    a.put("/item.txt", "one".into(), "text/plain").await;
    writer.stop();
    // Somebody starts a copy of the directory, and means it.
    let copied = Command::new("cp")
        .arg("-r")
        .arg(a.data().join("."))
        .arg(b.data())
        .status();
    assert!(copied.unwrap().success());
    let older = a.boot_with(&settings).await;
    let refused = b.start_with(&settings).finish();
    assert_eq!(refused.status.code(), Some(1));
    std::fs::remove_file(b.data().join("owner")).unwrap();
    let newer = b.boot_with(&settings).await;

    a.put("/item.txt", "two".into(), "text/plain").await;
    let ended = older.finish();
    let log = String::from_utf8(ended.stderr).unwrap();
    assert_eq!(ended.status.code(), Some(1), "{log}");
    assert!(log.contains("another writer has claimed"), "{log}");
    // Its bytes are still there for the newer one.
    assert_eq!(b.snapshot("/item.txt").await.body, b"one");
    b.put("/item.txt", "three".into(), "text/plain").await;

    let refused = a.start_with(&settings).finish();
    let log = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(refused.status.code(), Some(1), "{log}");
    assert!(log.contains("out of date"), "{log}");
    let refused = run(&a, &[], &["forget-snapshot", "1"]);
    let log = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(refused.status.code(), Some(1), "{log}");
    assert!(log.contains("out of date"), "{log}");
    assert_eq!(b.snapshot("/item.txt").await.body, b"three");
    newer.stop();
}

#[tokio::test]
#[ignore = "needs a live Redis (set PSS_IT_REDIS_URL); run with --ignored"]
async fn serving_replicas_follow_the_writer_to_another_host_and_back() {
    let redis = std::env::var("PSS_IT_REDIS_URL").expect("set PSS_IT_REDIS_URL");
    let objects = Directory::new();
    let mut a = storage(&objects).await;
    let shared = ("SOLID_SERVER_REPLAY_REDIS_URL".to_owned(), redis);
    a.settings.push(shared);
    let (b, c) = (host(&a), host(&a));
    let mut on_a = a.boot_with(&WRITER).await;
    a.put("/item.txt", "0".into(), "text/plain").await;
    bootstrap(&a, &[&b]).await;
    // `c` has an empty directory and loads the same snapshot by itself.
    let mut on_b = b.boot_with(&following(&a, "b")).await;
    let mut on_c = c.boot_with(&following(&a, "c")).await;

    let mut count = 0;
    for round in 0..2 {
        let (old, new, name) = if round == 0 {
            (&a, &b, "b")
        } else {
            (&b, &a, "a")
        };
        // A client that writes until it is refused.
        let writes = async {
            loop {
                let request = old.write_request("/item.txt", false);
                let request = request.header("Content-Type", "text/plain");
                let reply = request.body((count + 1).to_string()).send().await.unwrap();
                if reply.status() == StatusCode::SERVICE_UNAVAILABLE {
                    return count;
                }
                assert!(reply.status().is_success(), "{}", reply.status());
                count += 1;
            }
        };
        let ask = json!({"wait_for": [name, "c"], "time_limit_secs": 10});
        let handover = async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            operator(old, "/admin/handover", DRAINER, ask).await
        };
        let (last, done) = tokio::join!(writes, handover);
        assert!(last > 0);
        assert_eq!(done["missing"], json!([]));
        let token = done["token"].as_str().unwrap();
        let (writer, replica) = if round == 0 {
            (on_a, on_b)
        } else {
            (on_b, on_a)
        };
        assert_eq!(writer.finish().status.code(), Some(0));
        replica.stop();
        on_c.stop();
        let promoted = run(new, &following(old, name), &["promote", "--at", token]);
        assert!(promoted.status.success(), "{promoted:?}");
        let writer = new.boot_with(&WRITER).await;
        let old_name = if round == 0 { "a" } else { "b" };
        let replica = old.boot_with(&following(new, old_name)).await;
        on_c = c.boot_with(&following(new, "c")).await;
        for host in [&a, &b, &c] {
            // No confirmed write is lost, and no refused one is there.
            let item = host.snapshot("/item.txt").await;
            assert_eq!(item.body, last.to_string().into_bytes());
        }
        count = last + 1;
        new.put("/item.txt", count.to_string().into(), "text/plain")
            .await;
        for host in [&a, &b, &c] {
            let item = host.snapshot("/item.txt").await;
            assert_eq!(item.body, count.to_string().into_bytes());
        }
        (on_a, on_b) = if round == 0 {
            (replica, writer)
        } else {
            (writer, replica)
        };
    }
    on_a.stop();
    on_b.stop();
    on_c.stop();
}
