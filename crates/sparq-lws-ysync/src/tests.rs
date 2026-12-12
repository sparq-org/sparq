use super::*;
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use yrs::sync::{Message, SyncMessage};
use yrs::updates::{decoder::Decode, encoder::Encode};
use yrs::{Doc, ReadTxn, StateVector, Text, Transact};

fn restored_text(update: &[u8]) -> String {
    let doc = Doc::new();
    doc.transact_mut()
        .apply_update(yrs::Update::decode_v1(update).unwrap())
        .unwrap();
    let text = yrs::GetString::get_string(&doc.get_or_insert_text("text"), &doc.transact());
    text
}

#[derive(Clone, Default)]
struct Memory {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    fail: Arc<AtomicBool>,
    fail_list: Arc<AtomicBool>,
    omit_once: Arc<Mutex<Option<String>>>,
    fail_read: Arc<AtomicBool>,
    reads: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    changes: Changes,
    lists: Arc<AtomicUsize>,
    accesses: Arc<AtomicUsize>,
    append_only: Arc<AtomicBool>,
    pause_list: Arc<AtomicBool>,
    list_entered: Arc<tokio::sync::Notify>,
    list_released: Arc<tokio::sync::Notify>,
    committed: Arc<tokio::sync::Notify>,
    quiet_create: Arc<AtomicBool>,
    pause_create: Arc<AtomicBool>,
    fail_after_create: Arc<AtomicBool>,
    delete_fault: Arc<Mutex<Option<(LogKind, Fault)>>>,
    deletes: Arc<AtomicUsize>,
    entered: Arc<tokio::sync::Notify>,
    released: Arc<tokio::sync::Notify>,
}

impl Memory {
    fn omit_update_once(&self) -> String {
        let files = self.files.lock().unwrap();
        let (name, _) = files
            .iter()
            .find(|(_, body)| body.starts_with(b"JYU1"))
            .unwrap();
        *self.omit_once.lock().unwrap() = Some(name.clone());
        name.clone()
    }
}

#[async_trait]
impl Authorizer for Memory {
    async fn access(&self, _: &str, agent: &Agent) -> Result<Access, Fault> {
        self.accesses.fetch_add(1, Ordering::SeqCst);
        Ok(Access {
            read: true,
            write: true,
            delete: !self.append_only.load(Ordering::SeqCst) || agent.subject == "owner",
        })
    }
}
#[async_trait]
impl RoomStore for Memory {
    async fn list(&self, _: &str) -> Result<Vec<String>, Fault> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        if self.fail_list.load(Ordering::SeqCst) {
            return Err(Fault::Store);
        }
        let omit = self.omit_once.lock().unwrap().take();
        let files = self
            .files
            .lock()
            .unwrap()
            .keys()
            .filter(|name| Some(*name) != omit.as_ref())
            .cloned()
            .collect();
        if self.pause_list.swap(false, Ordering::SeqCst) {
            self.list_entered.notify_one();
            self.list_released.notified().await;
        }
        Ok(files)
    }
    async fn read(&self, file: &str) -> Result<Vec<u8>, Fault> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_read.load(Ordering::SeqCst) {
            return Err(Fault::Store);
        }
        self.files
            .lock()
            .unwrap()
            .get(file)
            .cloned()
            .ok_or(Fault::NotFound)
    }
    async fn create(&self, _: &str, agent: &Agent, file: &LogFile) -> Result<String, Fault> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) || agent.subject == "blocked" {
            return Err(Fault::Store);
        }
        if file.kind == LogKind::Update && self.pause_create.load(Ordering::SeqCst) {
            self.entered.notify_one();
            self.released.notified().await;
        }
        let name = format!("{}-{}-{call}", file.millis, file.nonce);
        self.files
            .lock()
            .unwrap()
            .insert(name.clone(), file.encode());
        if !self.quiet_create.load(Ordering::SeqCst) {
            self.changes.created("room", &name);
        }
        self.committed.notify_one();
        if self.fail_after_create.load(Ordering::SeqCst) {
            return Err(Fault::Store);
        }
        Ok(name)
    }
    async fn delete(&self, _: &str, _: &Agent, file: &str) -> Result<(), Fault> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        let mut files = self.files.lock().unwrap();
        let kind = LogFile::decode(files.get(file).ok_or(Fault::NotFound)?)?.kind;
        let mut fault = self.delete_fault.lock().unwrap();
        if let Some((expected, error)) = *fault {
            if kind == expected {
                *fault = None;
                if error == Fault::NotFound {
                    files.remove(file);
                }
                return Err(error);
            }
        }
        files.remove(file);
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn failed_flush_retries_and_keeps_pending_data() {
    let store = Memory::default();
    store.fail.store(true, Ordering::SeqCst);
    let relay = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    let agent = Agent {
        subject: "writer".into(),
        client: None,
        origin: None,
    };
    relay.ticket([1; 32], "room", agent).await.unwrap();
    let session = relay.join([1; 32], "room").await.unwrap();
    let doc = Doc::with_client_id(1);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), "retained");
    let update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    relay
        .handle(
            &session,
            &Message::Sync(SyncMessage::Update(update)).encode_v1(),
        )
        .await
        .unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(store.calls.load(Ordering::SeqCst) >= 1);
    assert!(store.files.lock().unwrap().is_empty());
    store.fail.store(false, Ordering::SeqCst);
    let calls = store.calls.load(Ordering::SeqCst);
    store.fail_list.store(true, Ordering::SeqCst);
    tokio::time::advance(std::time::Duration::from_secs(3)).await;
    tokio::task::yield_now().await;
    assert_eq!(
        store.calls.load(Ordering::SeqCst),
        calls,
        "failed reconciliation must not attempt another create"
    );
    assert!(store.files.lock().unwrap().is_empty());
    store.fail_list.store(false, Ordering::SeqCst);
    tokio::time::advance(std::time::Duration::from_secs(3)).await;
    tokio::task::yield_now().await;
    assert_eq!(store.files.lock().unwrap().len(), 1);
    relay.leave(&session).await;
}

async fn join_writer(relay: &Relay<Memory>, id: u8, subject: &str) -> Session {
    let agent = Agent {
        subject: subject.into(),
        client: None,
        origin: None,
    };
    relay.ticket([id; 32], "room", agent).await.unwrap();
    relay.join([id; 32], "room").await.unwrap()
}

async fn synced_text(relay: &Relay<Memory>, peer: &mut Session) -> String {
    relay
        .handle(
            peer,
            &Message::Sync(SyncMessage::SyncStep1(StateVector::default())).encode_v1(),
        )
        .await
        .unwrap();
    while let Ok(frame) = peer.incoming.try_recv() {
        if let Message::Sync(SyncMessage::SyncStep2(bytes)) =
            Message::decode_v1(&frame.unwrap()).unwrap()
        {
            return restored_text(&bytes);
        }
    }
    panic!("expected the relay to reply with its document");
}

fn update_frame(doc: &Doc) -> Vec<u8> {
    let update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    Message::Sync(SyncMessage::Update(update)).encode_v1()
}

async fn flush_tick() {
    tokio::time::advance(std::time::Duration::from_millis(500)).await;
    tokio::task::yield_now().await;
}

fn assert_snapshot(store: &Memory, expected: &str) {
    let files = store.files.lock().unwrap();
    assert_eq!(files.len(), 1, "live compaction must finish");
    let snapshot = LogFile::decode(files.values().next().unwrap()).unwrap();
    assert_eq!(snapshot.kind, LogKind::Snapshot);
    assert_eq!(restored_text(&snapshot.update), expected);
}

async fn seeded_failed_create(quiet: bool) -> (Memory, Relay<Memory>, Session, Doc) {
    let store = Memory::default();
    store.fail_after_create.store(true, Ordering::SeqCst);
    store.quiet_create.store(quiet, Ordering::SeqCst);
    let limits = Limits {
        document_bytes: 128,
        compact_after: 1,
        ..Default::default()
    };
    let doc = Doc::with_client_id(9700);
    let text = doc.get_or_insert_text("text");
    text.push(&mut doc.transact_mut(), &"x".repeat(80));
    store.files.lock().unwrap().insert(
        "seed".into(),
        LogFile {
            kind: LogKind::Snapshot,
            millis: 0,
            nonce: 1,
            update: doc
                .transact()
                .encode_state_as_update_v1(&StateVector::default()),
        }
        .encode(),
    );
    let relay = Relay::new(store.clone(), limits.clone(), store.changes.clone());
    let session = join_writer(&relay, 71, "writer").await;
    text.push(&mut doc.transact_mut(), &"x".repeat(20));
    let update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    relay
        .handle(
            &session,
            &Message::Sync(SyncMessage::Update(update.clone())).encode_v1(),
        )
        .await
        .unwrap();
    flush_tick().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 1);
    let retained_bytes: usize = store.files.lock().unwrap().values().map(Vec::len).sum();
    assert_eq!(store.files.lock().unwrap().len(), 2);
    assert!(
        retained_bytes + update.len() + 16 > limits.document_bytes * 3 - 16,
        "another copy would exceed the ordinary flush budget"
    );
    (store, relay, session, doc)
}

#[tokio::test(start_paused = true)]
async fn committed_failed_batch_reconciles_before_compaction() {
    for quiet in [false, true] {
        let (store, relay, session, doc) = seeded_failed_create(quiet).await;
        let text = doc.get_or_insert_text("text");
        // A new revision would have to flush alongside the committed update,
        // even when no notification has revealed that update yet.
        text.push(&mut doc.transact_mut(), "!");
        let frame = update_frame(&doc);
        assert_eq!(relay.handle(&session, &frame).await, Err(Fault::Capacity));
        store.fail_after_create.store(false, Ordering::SeqCst);
        flush_tick().await;
        assert_eq!(
            store.calls.load(Ordering::SeqCst),
            2,
            "one update and one snapshot"
        );
        assert_snapshot(&store, &"x".repeat(100));
        relay.handle(&session, &frame).await.unwrap();
        flush_tick().await;
        assert_snapshot(&store, &format!("{}!", "x".repeat(100)));
    }
}

#[tokio::test(start_paused = true)]
async fn failed_retry_still_recognizes_the_first_commit() {
    let (store, _relay, _session, _doc) = seeded_failed_create(true).await;
    store.fail_after_create.store(false, Ordering::SeqCst);
    store.omit_update_once();
    store.fail.store(true, Ordering::SeqCst);
    // Envelope timestamps use the wall clock, independent of paused Tokio time.
    std::thread::sleep(std::time::Duration::from_millis(2));
    flush_tick().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 2, "the retry must fit");
    assert_eq!(store.files.lock().unwrap().len(), 2);

    store.fail.store(false, Ordering::SeqCst);
    flush_tick().await;
    assert_eq!(store.lists.load(Ordering::SeqCst), 2, "retry must back off");
    flush_tick().await;
    assert_snapshot(&store, &"x".repeat(100));
    assert_eq!(store.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn failed_create_reconciles_after_stale_listing_at_capacity() {
    let store = Memory::default();
    store.fail_after_create.store(true, Ordering::SeqCst);
    store.quiet_create.store(true, Ordering::SeqCst);
    let limits = Limits {
        document_bytes: 128,
        compact_after: 1,
        ..Default::default()
    };
    let relay = Relay::new(store.clone(), limits.clone(), store.changes.clone());
    let session = join_writer(&relay, 76, "writer").await;
    let doc = Doc::with_client_id(9760);
    let text = "x".repeat(96);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), &text);
    relay.handle(&session, &update_frame(&doc)).await.unwrap();
    flush_tick().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 1);
    store.fail_after_create.store(false, Ordering::SeqCst);

    // The first listing only sees two external appends with different keys.
    // Together they leave room for a snapshot, but no ordinary retry.
    let name = store.omit_update_once();
    {
        let mut files = store.files.lock().unwrap();
        let body = &files[&name];
        assert!(3 * body.len() > limits.document_bytes * 3 - 16);
        assert!(4 * body.len() <= limits.document_bytes * 4);
        let original = LogFile::decode(body).unwrap();
        let mut external = original.clone();
        external.nonce ^= 1;
        files.insert("other-suffix".into(), external.encode());
        external = original;
        external.millis ^= 1;
        files.insert("other-time".into(), external.encode());
    }
    flush_tick().await;
    assert_eq!(store.lists.load(Ordering::SeqCst), 2);
    assert_eq!(store.calls.load(Ordering::SeqCst), 1);

    flush_tick().await;
    assert_eq!(
        store.lists.load(Ordering::SeqCst),
        2,
        "respect retry backoff"
    );
    flush_tick().await;
    assert_eq!(
        store.calls.load(Ordering::SeqCst),
        2,
        "only the snapshot should be created"
    );
    assert_snapshot(&store, &text);
}

fn two_slot_room(quiet: bool) -> (Memory, Relay<Memory>) {
    let store = Memory::default();
    store.fail_after_create.store(true, Ordering::SeqCst);
    store.quiet_create.store(quiet, Ordering::SeqCst);
    let limits = Limits {
        max_log_files: 2,
        ..Default::default()
    };
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    (store, relay)
}

fn assert_two_updates(store: &Memory, expected: &str) {
    let files = store.files.lock().unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(store.calls.load(Ordering::SeqCst), 2);
    let logs = files
        .values()
        .map(|body| {
            let file = LogFile::decode(body).unwrap();
            assert_eq!(file.kind, LogKind::Update);
            file
        })
        .collect();
    let restored = load(logs, Limits::default().document_bytes).unwrap();
    assert_eq!(restored_text(&restored), expected);
}

#[tokio::test(start_paused = true)]
async fn failed_create_reserves_one_slot_until_reconciled() {
    for (quiet, omit) in [(false, false), (true, false), (false, true)] {
        let (store, relay) = two_slot_room(quiet);
        let writer = join_writer(&relay, 77, "writer").await;
        let other = join_writer(&relay, 78, "other").await;
        let doc = Doc::with_client_id(9770);
        let text = doc.get_or_insert_text("text");
        text.push(&mut doc.transact_mut(), "first");
        relay.handle(&writer, &update_frame(&doc)).await.unwrap();
        flush_tick().await;
        assert_eq!(store.calls.load(Ordering::SeqCst), 1);
        store.fail_after_create.store(false, Ordering::SeqCst);
        tokio::task::yield_now().await;
        if omit {
            assert_eq!(
                store.reads.load(Ordering::SeqCst),
                1,
                "notification ingested"
            );
            store.omit_update_once();
        }
        let first = doc.transact().state_vector();
        text.push(&mut doc.transact_mut(), "-other");
        let delta = doc.transact().encode_state_as_update_v1(&first);
        relay
            .handle(
                &other,
                &Message::Sync(SyncMessage::Update(delta)).encode_v1(),
            )
            .await
            .unwrap();
        flush_tick().await;
        assert_eq!(store.lists.load(Ordering::SeqCst), 2);
        assert_two_updates(&store, "first-other");
        let restart = Relay::new(store.clone(), relay.limits().clone(), store.changes.clone());
        let mut peer = join_writer(&restart, 79, "reader").await;
        assert_eq!(synced_text(&restart, &mut peer).await, "first-other");
    }
}

#[tokio::test(start_paused = true)]
async fn omitted_update_requires_a_conclusive_read_before_retry() {
    let (store, relay) = two_slot_room(false);
    let writer = join_writer(&relay, 80, "writer").await;
    let doc = Doc::with_client_id(9780);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), "kept");
    relay.handle(&writer, &update_frame(&doc)).await.unwrap();
    flush_tick().await;
    tokio::task::yield_now().await;
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
    store.fail_after_create.store(false, Ordering::SeqCst);
    let name = store.omit_update_once();
    store.fail_read.store(true, Ordering::SeqCst);
    flush_tick().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 1, "read failed");
    assert_eq!(store.reads.load(Ordering::SeqCst), 2);

    store.fail_read.store(false, Ordering::SeqCst);
    store.files.lock().unwrap().remove(&name);
    store.quiet_create.store(true, Ordering::SeqCst);
    flush_tick().await;
    assert_eq!(
        store.lists.load(Ordering::SeqCst),
        2,
        "read failure must back off"
    );
    flush_tick().await;
    assert_eq!(store.reads.load(Ordering::SeqCst), 3);
    assert_eq!(store.calls.load(Ordering::SeqCst), 2, "confirmed absent");
    let files = store.files.lock().unwrap();
    assert_eq!(files.len(), 1);
    let update = LogFile::decode(files.values().next().unwrap()).unwrap();
    assert_eq!(restored_text(&update.update), "kept");
}

#[tokio::test(start_paused = true)]
async fn failed_create_reconciliation_keeps_newer_edits() {
    for quiet in [false, true] {
        let (store, relay) = two_slot_room(quiet);
        store.pause_create.store(true, Ordering::SeqCst);
        let session = join_writer(&relay, 74, "writer").await;
        let doc = Doc::with_client_id(9750);
        let text = doc.get_or_insert_text("text");
        text.push(&mut doc.transact_mut(), "first");
        relay.handle(&session, &update_frame(&doc)).await.unwrap();
        store.entered.notified().await;
        text.push(&mut doc.transact_mut(), "-later");
        relay.handle(&session, &update_frame(&doc)).await.unwrap();
        store.pause_create.store(false, Ordering::SeqCst);
        store.released.notify_one();
        store.committed.notified().await;
        store.fail_after_create.store(false, Ordering::SeqCst);
        tokio::task::yield_now().await;
        // The first revision and its replacement need both slots. Further edits
        // by this writer can still coalesce into the replacement.
        text.push(&mut doc.transact_mut(), "-again");
        relay.handle(&session, &update_frame(&doc)).await.unwrap();
        let other = join_writer(&relay, 75, "other").await;
        text.push(&mut doc.transact_mut(), "-extra");
        assert_eq!(
            relay.handle(&other, &update_frame(&doc)).await,
            Err(Fault::Capacity)
        );
        flush_tick().await;
        assert_two_updates(&store, "first-later-again");
    }
}

#[tokio::test(start_paused = true)]
async fn missing_folded_file_does_not_delay_compaction() {
    for kind in [LogKind::Snapshot, LogKind::Update] {
        let store = Memory::default();
        *store.delete_fault.lock().unwrap() = Some((kind, Fault::NotFound));
        let update = vec![0, 0];
        for (name, kind) in [
            ("snapshot", LogKind::Snapshot),
            ("update", LogKind::Update),
            ("another-update", LogKind::Update),
        ] {
            store.files.lock().unwrap().insert(
                name.into(),
                LogFile {
                    kind,
                    millis: 10,
                    nonce: 1,
                    update: update.clone(),
                }
                .encode(),
            );
        }
        let relay = Relay::new(
            store.clone(),
            Limits {
                compact_after: 1,
                ..Default::default()
            },
            store.changes.clone(),
        );
        relay
            .ticket(
                [72; 32],
                "room",
                Agent {
                    subject: "writer".into(),
                    client: None,
                    origin: None,
                },
            )
            .await
            .unwrap();
        let _session = relay.join([72; 32], "room").await.unwrap();
        tokio::time::advance(std::time::Duration::from_millis(500)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            store.deletes.load(Ordering::SeqCst),
            3,
            "finish in the first cycle"
        );
        assert!(store.delete_fault.lock().unwrap().is_none());
        let files = store.files.lock().unwrap();
        assert_eq!(files.len(), 1);
        let snapshot = LogFile::decode(files.values().next().unwrap()).unwrap();
        assert_eq!(snapshot.kind, LogKind::Snapshot);
        assert_eq!(snapshot.update, update);
    }
}

#[tokio::test(start_paused = true)]
async fn folded_snapshot_delete_fault_keeps_updates() {
    for error in [Fault::Store, Fault::Forbidden] {
        let store = Memory::default();
        *store.delete_fault.lock().unwrap() = Some((LogKind::Snapshot, error));
        for (name, kind) in [("snapshot", LogKind::Snapshot), ("update", LogKind::Update)] {
            store.files.lock().unwrap().insert(
                name.into(),
                LogFile {
                    kind,
                    millis: 10,
                    nonce: 1,
                    update: vec![0, 0],
                }
                .encode(),
            );
        }
        let relay = Relay::new(
            store.clone(),
            Limits {
                compact_after: 1,
                ..Default::default()
            },
            store.changes.clone(),
        );
        relay
            .ticket(
                [73; 32],
                "room",
                Agent {
                    subject: "writer".into(),
                    client: None,
                    origin: None,
                },
            )
            .await
            .unwrap();
        let _session = relay.join([73; 32], "room").await.unwrap();
        tokio::time::advance(std::time::Duration::from_millis(500)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(store.deletes.load(Ordering::SeqCst), 1);
        let files = store.files.lock().unwrap();
        assert!(files.contains_key("snapshot") && files.contains_key("update"));
        assert_eq!(files.len(), 3);
    }
}

#[tokio::test(start_paused = true)]
async fn failed_snapshot_confirmation_preserves_folded_files() {
    for kind in [LogKind::Update, LogKind::Snapshot] {
        let store = Memory::default();
        let doc = Doc::with_client_id(8);
        doc.get_or_insert_text("text")
            .push(&mut doc.transact_mut(), "durable");
        let file = LogFile {
            kind,
            millis: 10,
            nonce: 1,
            update: doc
                .transact()
                .encode_state_as_update_v1(&StateVector::default()),
        };
        store
            .files
            .lock()
            .unwrap()
            .insert("original".into(), file.encode());
        let relay = Relay::new(
            store.clone(),
            Limits {
                compact_after: 1,
                ..Default::default()
            },
            store.changes.clone(),
        );
        relay
            .ticket(
                [2; 32],
                "room",
                Agent {
                    subject: "writer".into(),
                    client: None,
                    origin: None,
                },
            )
            .await
            .unwrap();
        let session = relay.join([2; 32], "room").await.unwrap();
        relay.leave(&session).await;
        store.fail.store(true, Ordering::SeqCst);
        tokio::time::advance(std::time::Duration::from_secs(61)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            store.calls.load(Ordering::SeqCst) > 0,
            kind == LogKind::Update,
            "only update resources count toward the compaction threshold"
        );
        let files = store.files.lock().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files["original"],
            file.encode(),
            "unconfirmed snapshot cannot delete the source"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn one_authors_retry_does_not_delay_other_authors() {
    let store = Memory::default();
    let relay = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    for (id, subject) in [(1, "blocked"), (2, "writer")] {
        relay
            .ticket(
                [id; 32],
                "room",
                Agent {
                    subject: subject.into(),
                    client: None,
                    origin: None,
                },
            )
            .await
            .unwrap();
        let session = relay.join([id; 32], "room").await.unwrap();
        let doc = Doc::with_client_id(id as u64);
        doc.get_or_insert_text("text")
            .push(&mut doc.transact_mut(), subject);
        let update = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        relay
            .handle(
                &session,
                &Message::Sync(SyncMessage::Update(update)).encode_v1(),
            )
            .await
            .unwrap();
        if subject == "blocked" {
            tokio::task::yield_now().await;
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }
    }
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(500)).await;
    tokio::task::yield_now().await;
    assert_eq!(store.files.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn flush_repersists_after_snapshot_during_create() {
    repersist_after_snapshot(false).await;
}

#[tokio::test]
async fn failed_flush_repersists_after_snapshot_during_create() {
    repersist_after_snapshot(true).await;
}

async fn repersist_after_snapshot(failed: bool) {
    use std::time::Duration;
    let store = Memory::default();
    store.pause_create.store(true, Ordering::SeqCst);
    store.fail_after_create.store(failed, Ordering::SeqCst);
    let relay = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    let agent = Agent {
        subject: "writer".into(),
        client: None,
        origin: None,
    };
    relay.ticket([31; 32], "room", agent.clone()).await.unwrap();
    let mut session = relay.join([31; 32], "room").await.unwrap();
    let doc = Doc::with_client_id(9100);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), "batch");
    let update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    relay
        .handle(
            &session,
            &Message::Sync(SyncMessage::Update(update)).encode_v1(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), store.entered.notified())
        .await
        .unwrap();
    let snapshot_doc = Doc::with_client_id(9101);
    snapshot_doc
        .get_or_insert_text("text")
        .push(&mut snapshot_doc.transact_mut(), "snapshot");
    let snapshot = LogFile {
        kind: LogKind::Snapshot,
        millis: u64::MAX - 1,
        nonce: 7,
        update: snapshot_doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default()),
    };
    store
        .files
        .lock()
        .unwrap()
        .insert("external-snapshot".into(), snapshot.encode());
    store.changes.created("room", "external-snapshot");
    // Observe the snapshot through the live relay before releasing the in-flight create.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let frame = session.incoming.recv().await.unwrap().unwrap();
            if let Message::Sync(SyncMessage::Update(bytes)) = Message::decode_v1(&frame).unwrap() {
                if bytes == snapshot.update {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    store.pause_create.store(false, Ordering::SeqCst);
    store.released.notify_one();
    store.committed.notified().await;
    store.fail_after_create.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let files: Vec<_> = store
                .files
                .lock()
                .unwrap()
                .values()
                .map(|b| LogFile::decode(b).unwrap())
                .collect();
            if files
                .iter()
                .any(|f| f.kind == LogKind::Update && f.millis >= snapshot.millis)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("batch must be persisted after the new cutoff");
    assert_eq!(
        store.calls.load(Ordering::SeqCst),
        2,
        "the first retry must already be replayable"
    );
    relay.leave(&session).await;
    drop(session);
    drop(relay);
    let restart = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    restart.ticket([32; 32], "room", agent).await.unwrap();
    let mut peer = restart.join([32; 32], "room").await.unwrap();
    let text = synced_text(&restart, &mut peer).await;
    assert!(text.contains("batch") && text.contains("snapshot"));
}

#[tokio::test(start_paused = true)]
async fn retry_reserves_retained_log_bytes() {
    let store = Memory::default();
    store.fail_after_create.store(true, Ordering::SeqCst);
    let limits = Limits {
        document_bytes: 256,
        compact_after: 100,
        ..Default::default()
    };
    let relay = Relay::new(store.clone(), limits.clone(), store.changes.clone());
    let agent = Agent {
        subject: "writer".into(),
        client: None,
        origin: None,
    };
    relay.ticket([41; 32], "room", agent.clone()).await.unwrap();
    let session = relay.join([41; 32], "room").await.unwrap();
    let doc = Doc::with_client_id(9200);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), &"x".repeat(160));
    let update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    relay
        .handle(
            &session,
            &Message::Sync(SyncMessage::Update(update)).encode_v1(),
        )
        .await
        .unwrap();
    for _ in 0..10 {
        tokio::time::advance(std::time::Duration::from_secs(31)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }
    assert_eq!(store.calls.load(Ordering::SeqCst), 1);
    let bytes: usize = store.files.lock().unwrap().values().map(Vec::len).sum();
    assert!(
        bytes <= limits.document_bytes * 4 - (limits.document_bytes + 16),
        "retries must leave room for one maximum-size snapshot"
    );
    let restart = Relay::new(store.clone(), limits, store.changes.clone());
    restart.ticket([42; 32], "room", agent).await.unwrap();
    let _peer = restart
        .join([42; 32], "room")
        .await
        .expect("retained retries must reload");
}

#[tokio::test(start_paused = true)]
async fn compaction_checks_authority_and_backs_off_until_writer_set_changes() {
    use std::time::Duration;
    let store = Memory::default();
    store.append_only.store(true, Ordering::SeqCst);
    let doc = Doc::with_client_id(9300);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), "retained");
    let update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    store.files.lock().unwrap().insert(
        "original".into(),
        LogFile {
            kind: LogKind::Update,
            millis: 10,
            nonce: 0,
            update: update.clone(),
        }
        .encode(),
    );
    let relay = Relay::new(
        store.clone(),
        Limits {
            compact_after: 1,
            ..Default::default()
        },
        store.changes.clone(),
    );
    let writer = Agent {
        subject: "writer".into(),
        client: None,
        origin: None,
    };
    relay.ticket([51; 32], "room", writer).await.unwrap();
    let _writer = relay.join([51; 32], "room").await.unwrap();
    for _ in 0..64 {
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
    }
    assert_eq!(
        store.lists.load(Ordering::SeqCst),
        1,
        "ineligible writers must not reload the log"
    );
    assert!(
        store.accesses.load(Ordering::SeqCst) <= 10,
        "unsuccessful attempts must back off"
    );
    assert!(store.files.lock().unwrap().contains_key("original"));
    relay
        .ticket(
            [52; 32],
            "room",
            Agent {
                subject: "owner".into(),
                client: None,
                origin: None,
            },
        )
        .await
        .unwrap();
    let _owner = relay.join([52; 32], "room").await.unwrap();
    for _ in 0..2 {
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
    }
    let files = store.files.lock().unwrap();
    assert_eq!(files.len(), 1);
    let snapshot = LogFile::decode(files.values().next().unwrap()).unwrap();
    assert_eq!(
        snapshot.kind,
        LogKind::Snapshot,
        "a newly remembered owner resets the retry deadline"
    );
    assert_eq!(snapshot.update, update);
}

async fn concurrent_reload_reservation(by_bytes: bool) {
    use std::time::Duration;
    let store = Memory::default();
    let limits = Limits {
        compact_after: 1,
        max_log_files: if by_bytes { 100 } else { 3 },
        document_bytes: if by_bytes { 256 } else { 1024 },
        ..Default::default()
    };
    let base = Doc::with_client_id(9400);
    base.get_or_insert_text("text")
        .push(&mut base.transact_mut(), &"x".repeat(175));
    let initial = base
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    for nonce in 0..1 {
        store.files.lock().unwrap().insert(
            format!("seed-{nonce}"),
            LogFile {
                kind: LogKind::Update,
                millis: 10,
                nonce,
                update: initial.clone(),
            }
            .encode(),
        );
    }
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    relay
        .ticket(
            [61; 32],
            "room",
            Agent {
                subject: "owner".into(),
                client: None,
                origin: None,
            },
        )
        .await
        .unwrap();
    let mut owner = relay.join([61; 32], "room").await.unwrap();
    relay
        .ticket(
            [62; 32],
            "room",
            Agent {
                subject: "writer".into(),
                client: None,
                origin: None,
            },
        )
        .await
        .unwrap();
    let writer = relay.join([62; 32], "room").await.unwrap();
    store.pause_list.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(2), store.list_entered.notified())
        .await
        .unwrap();
    let editing = Doc::with_client_id(9401);
    editing
        .transact_mut()
        .apply_update(yrs::Update::decode_v1(&initial).unwrap())
        .unwrap();
    editing
        .get_or_insert_text("text")
        .push(&mut editing.transact_mut(), "a");
    let update = editing
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    relay
        .handle(
            &owner,
            &Message::Sync(SyncMessage::Update(update)).encode_v1(),
        )
        .await
        .unwrap();
    base.get_or_insert_text("text")
        .push(&mut base.transact_mut(), "b");
    let outside = base
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    store.files.lock().unwrap().insert(
        "concurrent".into(),
        LogFile {
            kind: LogKind::Update,
            millis: 20,
            nonce: 0,
            update: outside.clone(),
        }
        .encode(),
    );
    store.changes.created("room", "concurrent");
    // The live update confirms ingest has recorded the committed append during reload.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let frame = owner.incoming.recv().await.unwrap().unwrap();
            if matches!(Message::decode_v1(&frame).unwrap(), Message::Sync(SyncMessage::Update(bytes)) if bytes == outside) { break; }
        }
    }).await.unwrap();
    store.pause_create.store(true, Ordering::SeqCst);
    store.list_released.notify_one();
    // The next flush proves reload has finished; hold it while testing the reservation.
    tokio::time::timeout(Duration::from_secs(2), store.entered.notified())
        .await
        .unwrap();
    let probe = Doc::with_client_id(9402);
    probe
        .get_or_insert_text("text")
        .push(&mut probe.transact_mut(), "p");
    let update = probe
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    assert_eq!(
        relay
            .handle(
                &writer,
                &Message::Sync(SyncMessage::Update(update)).encode_v1()
            )
            .await,
        Err(Fault::Capacity),
        "reload must retain the concurrent append's reservation"
    );
    store.pause_create.store(false, Ordering::SeqCst);
    store.released.notify_one();
}

#[tokio::test(start_paused = true)]
async fn reload_retains_concurrent_append_file_count() {
    concurrent_reload_reservation(false).await;
}
#[tokio::test(start_paused = true)]
async fn reload_retains_concurrent_append_bytes() {
    concurrent_reload_reservation(true).await;
}

#[tokio::test(start_paused = true)]
async fn reload_retains_concurrent_flush_compaction_count() {
    use std::time::Duration;
    let store = Memory::default();
    // Flush must retain its confirmed file even without a self-create notification.
    store.quiet_create.store(true, Ordering::SeqCst);
    store.append_only.store(true, Ordering::SeqCst);
    let base = Doc::with_client_id(9450);
    base.get_or_insert_text("text")
        .push(&mut base.transact_mut(), "base");
    let initial = base
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    for nonce in 0..2 {
        store.files.lock().unwrap().insert(
            format!("seed-{nonce}"),
            LogFile {
                kind: LogKind::Update,
                millis: 10,
                nonce,
                update: initial.clone(),
            }
            .encode(),
        );
    }
    let relay = Relay::new(
        store.clone(),
        Limits {
            compact_after: 3,
            ..Default::default()
        },
        store.changes.clone(),
    );
    relay
        .ticket(
            [71; 32],
            "room",
            Agent {
                subject: "writer".into(),
                client: None,
                origin: None,
            },
        )
        .await
        .unwrap();
    let writer = relay.join([71; 32], "room").await.unwrap();
    store.pause_list.store(true, Ordering::SeqCst);
    // Overflow the bounded change feed to request reconciliation below the compaction threshold.
    for _ in 0..129 {
        store.changes.created("room", "seed-0");
    }
    tokio::time::timeout(Duration::from_secs(2), store.list_entered.notified())
        .await
        .unwrap();
    let local = Doc::with_client_id(9451);
    local
        .get_or_insert_text("text")
        .push(&mut local.transact_mut(), "live");
    let update = local
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    relay
        .handle(
            &writer,
            &Message::Sync(SyncMessage::Update(update)).encode_v1(),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), store.committed.notified())
        .await
        .unwrap();
    assert_eq!(store.files.lock().unwrap().len(), 3);
    store.list_released.notify_one();
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    relay
        .ticket(
            [72; 32],
            "room",
            Agent {
                subject: "owner".into(),
                client: None,
                origin: None,
            },
        )
        .await
        .unwrap();
    let _owner = relay.join([72; 32], "room").await.unwrap();
    for _ in 0..2 {
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }
    let files = store.files.lock().unwrap();
    assert_eq!(
        files.len(),
        1,
        "the concurrent flush must count toward live compaction"
    );
    let snapshot = LogFile::decode(files.values().next().unwrap()).unwrap();
    assert_eq!(snapshot.kind, LogKind::Snapshot);
    let restored = Doc::new();
    restored
        .transact_mut()
        .apply_update(yrs::Update::decode_v1(&snapshot.update).unwrap())
        .unwrap();
    let text =
        yrs::GetString::get_string(&restored.get_or_insert_text("text"), &restored.transact());
    assert!(text.contains("base") && text.contains("live"));
}

#[tokio::test(start_paused = true)]
async fn compaction_rechecks_authority_after_reload() {
    use std::time::Duration;
    let store = Memory::default();
    store.files.lock().unwrap().insert(
        "original".into(),
        LogFile {
            kind: LogKind::Update,
            millis: 10,
            nonce: 0,
            update: vec![0, 0],
        }
        .encode(),
    );
    let relay = Relay::new(
        store.clone(),
        Limits {
            compact_after: 1,
            ..Default::default()
        },
        store.changes.clone(),
    );
    relay
        .ticket(
            [81; 32],
            "room",
            Agent {
                subject: "writer".into(),
                client: None,
                origin: None,
            },
        )
        .await
        .unwrap();
    let writer = relay.join([81; 32], "room").await.unwrap();
    store.pause_list.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(2), store.list_entered.notified())
        .await
        .unwrap();
    store.append_only.store(true, Ordering::SeqCst);
    store.list_released.notify_one();
    for _ in 0..2 {
        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
    }
    assert_eq!(
        store.calls.load(Ordering::SeqCst),
        0,
        "the refreshed authority must precede snapshot creation"
    );
    assert!(store.files.lock().unwrap().contains_key("original"));
    let doc = Doc::with_client_id(9600);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), "still writable");
    let update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    relay
        .handle(
            &writer,
            &Message::Sync(SyncMessage::Update(update)).encode_v1(),
        )
        .await
        .unwrap();
}
