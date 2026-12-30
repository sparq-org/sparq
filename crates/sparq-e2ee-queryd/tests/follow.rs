//! The replica behind the endpoint, over an in-memory broker.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::Epoch;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};
use sparq_e2ee_queryd::{Callers, Endpoint, Follower, Limits};
use sparq_e2ee_sync::{Client, Connection, Invitation, Store};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const NOW: u64 = 1_000;

struct World {
    broker: Arc<Mutex<Broker>>,
    dir: tempfile::TempDir,
    endpoint: Endpoint,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("invitations")).unwrap();
        World {
            broker: Arc::new(Mutex::new(Broker::new(BrokerConfig::default()).unwrap())),
            dir,
            endpoint: Endpoint::new(Callers::Anyone, Limits::default()),
        }
    }

    fn invitations(&self) -> PathBuf {
        self.dir.path().join("invitations")
    }

    fn open(&self) -> Result<Follower, String> {
        let store = self.dir.path().join("store");
        Follower::open(&self.invitations(), &store, self.endpoint.clone())
    }

    fn connect(&self) -> Connection<impl sparq_e2ee_ng::broker_protocol::BrokerTransport> {
        let link = MemoryTransport::connect(self.broker.clone(), || NOW).unwrap();
        Connection::open(link, Default::default()).unwrap()
    }

    fn sync<S: Store>(&self, client: &mut Client<S>) {
        assert!(client.sync(&mut self.connect(), NOW).unwrap().complete);
    }

    fn step(&self, follower: &mut Follower) -> bool {
        follower.step(&mut self.connect(), NOW).unwrap()
    }

    /// The status of an answer, and how many quads it counted.
    async fn count(&self) -> (StatusCode, usize) {
        let count = "/sparql?query=SELECT%20(COUNT(*)%20AS%20?n)%20%7B%20?s%20?p%20?o%20%7D";
        let request = Request::get(count).header("accept", "text/csv");
        let request = request.body(Body::empty()).unwrap();
        let response = self.endpoint.router().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await;
        let text = String::from_utf8(body.unwrap().to_vec()).unwrap();
        let n = text
            .trim()
            .rsplit_once("\r\n")
            .and_then(|(_, n)| n.parse().ok());
        (status, n.unwrap_or(0))
    }
}

#[tokio::test]
async fn it_answers_as_long_as_it_is_a_member() {
    let world = World::new();
    let keys = keys();
    let mut admin = member(&keys.admin().unwrap());
    let mut alice = member(&keys.writer("alice").unwrap());
    invite(
        &world.invitations(),
        "0",
        &keys.reader(Epoch::ZERO).unwrap(),
    );
    let mut follower = world.open().unwrap();

    // The broker knows nothing yet.
    assert!(!world.step(&mut follower));
    assert_eq!(world.count().await.0, StatusCode::SERVICE_UNAVAILABLE);
    for n in 1..=3 {
        update(
            &mut alice,
            &format!("INSERT DATA {{ <urn:a> <urn:p> {n} }}"),
        );
        world.sync(&mut alice);
        assert!(world.step(&mut follower));
        assert_eq!(world.count().await, (StatusCode::OK, n));
    }

    // An epoch without the server.
    world.sync(&mut admin);
    let second = keys.next_epoch(["alice"], VALIDITY).unwrap();
    second
        .begin(&mut admin, HistoryPolicy::HistoryRekeyed)
        .unwrap();
    world.sync(&mut admin);
    world.step(&mut follower);
    assert_eq!(world.count().await.0, StatusCode::SERVICE_UNAVAILABLE);

    // It is invited again, while it runs, first with something else by mistake.
    let dir = world.invitations();
    std::fs::write(dir.join("1"), "half of an invit").unwrap();
    invite(&dir, "writer", &second.writer("alice").unwrap());
    invite(&dir, "other", &common::keys().reader(Epoch::ZERO).unwrap());
    world.step(&mut follower);
    assert_eq!(world.count().await.0, StatusCode::SERVICE_UNAVAILABLE);
    let again = second.reader(Epoch(1)).unwrap();
    std::fs::write(dir.join("1"), again.encode()).unwrap();
    assert!(world.step(&mut follower));
    assert_eq!(world.count().await, (StatusCode::OK, 3));

    // A restart, with both invitations.
    for wrong in ["writer", "other"] {
        std::fs::remove_file(dir.join(wrong)).unwrap();
    }
    drop(follower);
    let mut follower = world.open().unwrap();
    assert!(world.step(&mut follower));
    assert_eq!(world.count().await, (StatusCode::OK, 3));
}

#[test]
fn it_only_takes_invitations_to_read() {
    let keys = keys();
    let refused = |name: &str, invitation: Invitation| {
        let world = World::new();
        invite(&world.invitations(), name, &invitation);
        let why = world.open().err().expect("opened");
        assert!(
            why.contains("only needs to read") && why.contains(name),
            "{why}"
        );
        let store = world.dir.path().join("store");
        assert!(!store.exists(), "it did not even begin");
    };
    refused("a-writer", keys.writer("alice").unwrap());
    refused("an-admin", keys.admin().unwrap());
    let mut admin_key = keys.reader(Epoch::ZERO).unwrap();
    admin_key.access.extend(keys.admin().unwrap().access.pop());
    refused("an-admin-key", admin_key);
    let both = [
        keys.reader(Epoch::ZERO).unwrap(),
        keys.writer("alice").unwrap(),
    ];
    refused("both", Invitation::join(both).unwrap());
}

#[test]
fn it_does_not_start_without_a_good_invitation() {
    let world = World::new();
    assert!(world.open().is_err(), "there is none");
    invite(
        &world.invitations(),
        ".hidden",
        &keys().reader(Epoch::ZERO).unwrap(),
    );
    std::fs::create_dir(world.invitations().join("directory")).unwrap();
    assert!(world.open().is_err(), "neither of these is one");
    invite(
        &world.invitations(),
        "good",
        &keys().reader(Epoch::ZERO).unwrap(),
    );
    assert!(world.open().is_ok());
    std::fs::write(world.invitations().join("cut"), [0xa5, 1]).unwrap();
    let why = world.open().err().expect("opened");
    assert!(why.contains("cut"), "{why}");
    std::fs::remove_file(world.invitations().join("cut")).unwrap();
    invite(
        &world.invitations(),
        "other",
        &keys().reader(Epoch::ZERO).unwrap(),
    );
    let why = world.open().err().expect("opened");
    assert!(why.contains("different branches"), "{why}");
}
