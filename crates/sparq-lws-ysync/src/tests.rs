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
    listing: Arc<Mutex<Option<Vec<String>>>>,
    omit_once: Arc<Mutex<Option<String>>>,
    fail_read: Arc<AtomicBool>,
    reads: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    changes: Changes,
    lists: Arc<AtomicUsize>,
    accesses: Arc<AtomicUsize>,
    append_only: Arc<AtomicBool>,
    pause_access: Arc<AtomicBool>,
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
    fn insert_log(&self, name: &str, file: &LogFile) {
        self.files
            .lock()
            .unwrap()
            .insert(name.into(), file.encode());
    }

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
        if self.pause_access.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.released.notified().await;
        }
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
        if let Some(names) = self.listing.lock().unwrap().clone() {
            return Ok(names);
        }
        let omit = self.omit_once.lock().unwrap().take();
        let mut files: Vec<_> = self
            .files
            .lock()
            .unwrap()
            .keys()
            .filter(|name| Some(*name) != omit.as_ref())
            .cloned()
            .collect();
        if self.pause_list.swap(false, Ordering::SeqCst) {
            // Let tests place a disappearing member before or after another name.
            files.sort_unstable();
            self.list_entered.notify_one();
            self.list_released.notified().await;
        }
        Ok(files)
    }
    async fn read(&self, file: &str) -> Result<Vec<u8>, Fault> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_read.swap(false, Ordering::SeqCst) {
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
        if self.pause_create.load(Ordering::SeqCst) {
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
        issuer: None,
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
    try_join_writer(relay, id, subject).await.unwrap()
}

async fn try_join_writer(relay: &Relay<Memory>, id: u8, subject: &str) -> Result<Session, Fault> {
    let agent = Agent {
        subject: subject.into(),
        client: None,
        issuer: None,
        origin: None,
    };
    relay.ticket([id; 32], "room", agent).await.unwrap();
    relay.join([id; 32], "room").await
}

#[tokio::test(start_paused = true)]
async fn listed_read_failure_propagates_without_relisting() {
    let store = Memory::default();
    seed_snapshot(&store, 1, 10);
    store.fail_read.store(true, Ordering::SeqCst);
    let relay = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    assert_eq!(
        try_join_writer(&relay, 1, "writer").await.err(),
        Some(Fault::Store)
    );
    assert_eq!(store.lists.load(Ordering::SeqCst), 1);
    assert_eq!(store.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn missing_listed_read_stops_after_one_refresh() {
    let store = Memory::default();
    *store.listing.lock().unwrap() = Some(vec!["missing".into()]);
    let relay = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    assert_eq!(
        try_join_writer(&relay, 1, "writer").await.err(),
        Some(Fault::NotFound)
    );
    assert_eq!(store.lists.load(Ordering::SeqCst), 2);
    assert_eq!(store.reads.load(Ordering::SeqCst), 2);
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

async fn observe_update(peer: &mut Session, expected: &[u8]) {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let frame = peer.incoming.recv().await.unwrap().unwrap();
            if matches!(Message::decode_v1(&frame).unwrap(),
                Message::Sync(SyncMessage::Update(bytes)) if bytes == expected)
            {
                break;
            }
        }
    })
    .await
    .unwrap();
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

fn seed_snapshot(store: &Memory, characters: usize, millis: u64) -> Doc {
    let doc = Doc::with_client_id(9700);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), &"x".repeat(characters));
    store.insert_log(
        "seed",
        &LogFile {
            kind: LogKind::Snapshot,
            millis,
            nonce: 1,
            update: doc
                .transact()
                .encode_state_as_update_v1(&StateVector::default()),
        },
    );
    doc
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
    // A duplicate full update would leave too little room for the snapshot.
    let doc = seed_snapshot(&store, 97, 0);
    let relay = Relay::new(store.clone(), limits.clone(), store.changes.clone());
    let session = join_writer(&relay, 71, "writer").await;
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), "xxx");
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

async fn pause_next_listing(store: &Memory) {
    store.pause_list.store(true, Ordering::SeqCst);
    flush_tick().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        store.list_entered.notified(),
    )
    .await
    .unwrap();
}

// Let the first listing capture a name that disappears before its read.
async fn pause_for_removal(store: &Memory) {
    store
        .files
        .lock()
        .unwrap()
        .insert("gone".into(), Vec::new());
    pause_next_listing(store).await;
    assert!(store.files.lock().unwrap().remove("gone").is_some());
}

async fn reconcile_after_removal(store: &Memory) {
    let omitted = store.omit_once.lock().unwrap().clone();
    pause_for_removal(store).await;
    *store.omit_once.lock().unwrap() = omitted;
    store.list_released.notify_one();
    tokio::task::yield_now().await;
}

#[tokio::test(start_paused = true)]
async fn refresh_recognizes_silent_commit_seen_only_in_first_listing() {
    let (store, _relay, _session, _) = seeded_failed_create(true).await;
    store.fail_after_create.store(false, Ordering::SeqCst);
    pause_for_removal(&store).await;
    store.omit_update_once();
    store.list_released.notify_one();
    tokio::task::yield_now().await;
    assert_snapshot(&store, &"x".repeat(100));
    assert_eq!(store.calls.load(Ordering::SeqCst), 2, "no duplicate update");
}

async fn join_during_refresh(new_files: usize) -> Result<String, Fault> {
    let store = Memory::default();
    seed_snapshot(&store, 5, 10);
    let limits = Limits {
        max_log_files: 2,
        ..Default::default()
    };
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    let (joined, ()) = tokio::join!(try_join_writer(&relay, 1, "writer"), async {
        // "gone" sorts before "seed", so the first pass never reads the snapshot.
        pause_for_removal(&store).await;
        *store.omit_once.lock().unwrap() = Some("seed".into());
        for i in 0..new_files {
            store.insert_log(
                &format!("z-new-{i}"),
                &LogFile {
                    kind: LogKind::Snapshot,
                    millis: 10,
                    nonce: 1,
                    update: vec![0, 0],
                },
            );
        }
        store.list_released.notify_one();
    });
    assert_eq!(store.lists.load(Ordering::SeqCst), 2);
    let mut peer = joined?;
    Ok(synced_text(&relay, &mut peer).await)
}

#[tokio::test(start_paused = true)]
async fn initial_refresh_rechecks_snapshot_seen_only_in_first_listing() {
    assert_eq!(join_during_refresh(0).await.unwrap(), "xxxxx");
    // "seed" sorts before "z-new-0" but follows the refreshed listing and wins the tie.
    assert_eq!(join_during_refresh(1).await.unwrap(), "xxxxx");
}

#[tokio::test(start_paused = true)]
async fn initial_refresh_limits_the_combined_retained_log() {
    assert_eq!(join_during_refresh(2).await, Err(Fault::Capacity));
}

#[tokio::test(start_paused = true)]
async fn failed_create_reconciles_on_refresh_including_omitted_known_files() {
    for quiet in [false, true] {
        let (store, _relay, _session, _) = seeded_failed_create(quiet).await;
        store.fail_after_create.store(false, Ordering::SeqCst);
        // A silent commit needs the refreshed listing. A notified one can be
        // recovered by name even when the refreshed listing omits it.
        if !quiet {
            store.omit_update_once();
        }
        reconcile_after_removal(&store).await;
        assert_eq!(store.calls.load(Ordering::SeqCst), 2);
        assert_snapshot(&store, &"x".repeat(100));
    }
}

#[tokio::test(start_paused = true)]
async fn failed_retry_still_recognizes_the_first_commit() {
    use std::time::Duration;
    let (store, _relay, _session, _doc) = seeded_failed_create(true).await;
    store.fail_after_create.store(false, Ordering::SeqCst);
    let first = store.omit_update_once();
    store.fail.store(true, Ordering::SeqCst);
    flush_tick().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 2, "the retry must fit");
    assert_eq!(store.files.lock().unwrap().len(), 2);
    flush_tick().await;
    assert_eq!(store.lists.load(Ordering::SeqCst), 2, "retry must back off");

    // Force more distinct retry timestamps than the history holds, including
    // repeated attempts at the same timestamp. The first commit stays hidden.
    let original = LogFile::decode(&store.files.lock().unwrap()[&first]).unwrap();
    let mut calls = 2;
    for millis in u64::MAX - 17..=u64::MAX {
        let name = format!("external-{millis}");
        let external = LogFile {
            kind: LogKind::Update,
            millis,
            nonce: original.nonce ^ 1,
            update: vec![0, 0],
        };
        store.insert_log(&name, &external);
        for _ in 0..2 {
            *store.omit_once.lock().unwrap() = Some(first.clone());
            tokio::time::advance(Duration::from_secs(31)).await;
            tokio::task::yield_now().await;
            calls += 1;
            assert_eq!(store.calls.load(Ordering::SeqCst), calls);
        }
        store.files.lock().unwrap().remove(&name);
    }
    store.fail.store(false, Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::task::yield_now().await;
    assert_snapshot(&store, &"x".repeat(100));
    assert_eq!(store.calls.load(Ordering::SeqCst), calls + 1);
}

async fn failed_local_create(store: &Memory, limits: Limits) -> (Relay<Memory>, Session, Doc) {
    store.fail.store(true, Ordering::SeqCst);
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    let writer = join_writer(&relay, 1, "writer").await;
    let local = Doc::with_client_id(1);
    local
        .get_or_insert_text("text")
        .push(&mut local.transact_mut(), "local");
    relay.handle(&writer, &update_frame(&local)).await.unwrap();
    flush_tick().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 1);
    assert!(store.files.lock().unwrap().is_empty());
    store.fail.store(false, Ordering::SeqCst);
    (relay, writer, local)
}

#[tokio::test(start_paused = true)]
async fn retry_survives_snapshot_missing_from_paused_listing() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let store = Memory::default();
    let (relay, mut writer, _) = failed_local_create(&store, Limits::default()).await;
    store.pause_list.store(true, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(2), store.list_entered.notified())
        .await
        .unwrap();
    // The listing has captured its names. Advance the wall clock independently
    // of the paused scheduler and defer notification until the retry commits.
    std::thread::sleep(Duration::from_millis(2));
    let external = Doc::with_client_id(2);
    external
        .get_or_insert_text("text")
        .push(&mut external.transact_mut(), "external");
    let snapshot = LogFile {
        kind: LogKind::Snapshot,
        millis: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64,
        nonce: 1,
        update: external
            .transact()
            .encode_state_as_update_v1(&StateVector::default()),
    };
    store.insert_log("external", &snapshot);
    store.list_released.notify_one();
    tokio::time::timeout(Duration::from_secs(2), store.committed.notified())
        .await
        .unwrap();
    assert_eq!(store.calls.load(Ordering::SeqCst), 2);
    store.changes.created("room", "external");
    observe_update(&mut writer, &snapshot.update).await;
    assert_eq!(synced_text(&relay, &mut writer).await, "localexternal");

    let restart = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    let mut reader = join_writer(&restart, 2, "reader").await;
    assert_eq!(synced_text(&restart, &mut reader).await, "localexternal");
}

#[tokio::test(start_paused = true)]
async fn stale_attempt_cannot_release_space_reserved_for_a_quiet_retry() {
    let store = Memory::default();
    store.fail_after_create.store(true, Ordering::SeqCst);
    store.quiet_create.store(true, Ordering::SeqCst);
    let limits = Limits {
        max_log_files: 4,
        ..Default::default()
    };
    let (relay, writer, doc) = failed_local_create(&store, limits).await;
    // The retry must respect a newer update header even without a snapshot.
    let header = LogFile {
        kind: LogKind::Update,
        millis: u64::MAX - 1,
        nonce: 1,
        update: vec![0, 0],
    };
    store.insert_log("external", &header);
    flush_tick().await;
    {
        let mut files = store.files.lock().unwrap();
        let (_, body) = files.iter().find(|(name, _)| *name != "external").unwrap();
        assert_eq!(LogFile::decode(body).unwrap().millis, header.millis);
        let snapshot = LogFile {
            kind: LogKind::Snapshot,
            millis: u64::MAX,
            ..header
        };
        files.insert("snapshot".into(), snapshot.encode());
    }
    // The previous attempt is now too old. The next one fills the last slot
    // but has not yet appeared in a listing or notification.
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 3);
    assert_eq!(store.files.lock().unwrap().len(), 4);
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), "more");
    assert_eq!(
        relay.handle(&writer, &update_frame(&doc)).await,
        Err(Fault::Capacity)
    );
}

#[tokio::test(start_paused = true)]
async fn failed_create_reconciles_after_stale_listing_at_capacity() {
    reconcile_at_capacity(false).await;
}

#[tokio::test(start_paused = true)]
async fn failed_create_reconciles_after_stale_refresh_at_capacity() {
    reconcile_at_capacity(true).await;
}

async fn reconcile_at_capacity(refresh: bool) {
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
    if refresh {
        reconcile_after_removal(&store).await;
    } else {
        flush_tick().await;
    }
    let lists = if refresh { 3 } else { 2 };
    assert_eq!(store.lists.load(Ordering::SeqCst), lists);
    assert_eq!(store.calls.load(Ordering::SeqCst), 1);

    flush_tick().await;
    assert_eq!(
        store.lists.load(Ordering::SeqCst),
        lists,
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

async fn hide_first_create(store: &Memory, relay: &Relay<Memory>, doc: &Doc) -> (Session, Session) {
    let writer = join_writer(relay, 1, "writer").await;
    let other = join_writer(relay, 2, "other").await;
    let text = doc.get_or_insert_text("text");
    text.push(&mut doc.transact_mut(), "xx");
    relay.handle(&writer, &update_frame(doc)).await.unwrap();
    flush_tick().await;
    if !store.fail.load(Ordering::SeqCst) {
        store.omit_update_once();
    }
    (writer, other)
}

fn append_delta(doc: &Doc, suffix: &str) -> Vec<u8> {
    let before = doc.transact().state_vector();
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), suffix);
    let delta = doc.transact().encode_state_as_update_v1(&before);
    Message::Sync(SyncMessage::Update(delta)).encode_v1()
}

async fn check_hidden_copy_reservation(store: &Memory, relay: &Relay<Memory>, doc: &Doc) {
    let (_, other) = hide_first_create(store, relay, doc).await;
    // Only the retry is announced. Both creates wrote a distinct resource.
    let listed = store.files.lock().unwrap().len() - 1;
    let reads = store.reads.load(Ordering::SeqCst);
    store.quiet_create.store(false, Ordering::SeqCst);
    flush_tick().await;
    tokio::task::yield_now().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 2);
    assert_eq!(store.lists.load(Ordering::SeqCst), 2);
    assert_eq!(
        store.reads.load(Ordering::SeqCst),
        reads + listed + 1,
        "the relay must have read the retry notification"
    );
    store.fail_after_create.store(false, Ordering::SeqCst);

    assert_eq!(
        relay.handle(&other, &append_delta(doc, "!")).await,
        Err(Fault::Capacity)
    );
    flush_tick().await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 2, "still backing off");
    flush_tick().await;
}

#[tokio::test(start_paused = true)]
async fn quiet_retry_reserves_both_slots_during_and_after_create() {
    let (store, relay) = two_slot_room(true);
    let doc = Doc::with_client_id(1);
    let (_, other) = hide_first_create(&store, &relay, &doc).await;
    let frame = append_delta(&doc, "!");
    store.pause_create.store(true, Ordering::SeqCst);
    tokio::time::timeout(std::time::Duration::from_secs(2), store.entered.notified())
        .await
        .expect("retry must reach storage");
    assert_eq!(relay.handle(&other, &frame).await, Err(Fault::Capacity));
    store.released.notify_one();
    tokio::task::yield_now().await;
    assert_two_updates(&store, "xx");
    assert_eq!(relay.handle(&other, &frame).await, Err(Fault::Capacity));
}

#[tokio::test(start_paused = true)]
async fn successful_retry_keeps_hidden_slot_until_refresh() {
    for committed in [true, false] {
        let (store, relay) = two_slot_room(true);
        let doc = Doc::with_client_id(1);
        // The same empty listing can mean the first call left no file.
        store.fail.store(!committed, Ordering::SeqCst);
        let (_, other) = hide_first_create(&store, &relay, &doc).await;
        store.fail.store(false, Ordering::SeqCst);
        store.fail_after_create.store(false, Ordering::SeqCst);
        flush_tick().await;
        let frame = append_delta(&doc, "!");
        assert_eq!(relay.handle(&other, &frame).await, Err(Fault::Capacity));
        flush_tick().await;
        assert_eq!(store.lists.load(Ordering::SeqCst), 3);
        if committed {
            assert_two_updates(&store, "xx");
        } else {
            relay.handle(&other, &frame).await.unwrap();
            flush_tick().await;
            assert_eq!(store.files.lock().unwrap().len(), 2);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn newer_revision_keeps_hidden_slot_until_refresh() {
    let (store, relay) = two_slot_room(true);
    let doc = Doc::with_client_id(1);
    let (writer, other) = hide_first_create(&store, &relay, &doc).await;
    relay
        .handle(&writer, &append_delta(&doc, "!"))
        .await
        .unwrap();
    store.quiet_create.store(false, Ordering::SeqCst);
    flush_tick().await;
    tokio::task::yield_now().await;
    assert_two_updates(&store, "xx!");
    assert_eq!(
        relay.handle(&other, &append_delta(&doc, "!")).await,
        Err(Fault::Capacity)
    );
}

#[tokio::test(start_paused = true)]
async fn stale_file_and_hidden_retry_each_use_one_slot() {
    let store = Memory::default();
    store.quiet_create.store(true, Ordering::SeqCst);
    store.fail_after_create.store(true, Ordering::SeqCst);
    let limits = Limits {
        max_log_files: 5,
        ..Default::default()
    };
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    let writer = join_writer(&relay, 1, "writer").await;
    let other = join_writer(&relay, 2, "other").await;
    let doc = Doc::with_client_id(1);
    relay
        .handle(&writer, &append_delta(&doc, "x"))
        .await
        .unwrap();
    flush_tick().await;

    // Both refreshes see the stale first file and its replacement snapshot.
    // The retry is hidden and only the next copy sends a notification.
    seed_snapshot(&store, 0, u64::MAX);
    let listed = store.files.lock().unwrap().keys().cloned().collect();
    *store.listing.lock().unwrap() = Some(listed);
    flush_tick().await;
    store.quiet_create.store(false, Ordering::SeqCst);
    flush_tick().await;
    flush_tick().await;
    tokio::task::yield_now().await;
    assert_eq!(store.files.lock().unwrap().len(), 4);
    relay
        .handle(&other, &append_delta(&doc, "y"))
        .await
        .unwrap();
    assert_eq!(
        relay.handle(&writer, &append_delta(&doc, "z")).await,
        Err(Fault::Capacity)
    );
}

#[tokio::test(start_paused = true)]
async fn retry_notification_keeps_hidden_file_slot_reserved_for_restart() {
    let (store, relay) = two_slot_room(true);
    check_hidden_copy_reservation(&store, &relay, &Doc::with_client_id(1)).await;
    assert_two_updates(&store, "xx");
    let restart = Relay::new(store.clone(), relay.limits().clone(), store.changes.clone());
    let mut reader = join_writer(&restart, 3, "reader").await;
    assert_eq!(synced_text(&restart, &mut reader).await, "xx");
}

#[tokio::test(start_paused = true)]
async fn retry_notification_keeps_hidden_bytes_reserved_for_compaction() {
    let store = Memory::default();
    store.fail_after_create.store(true, Ordering::SeqCst);
    store.quiet_create.store(true, Ordering::SeqCst);
    // Pin both creates to the same envelope key, even if the wall clock advances.
    let doc = seed_snapshot(&store, 94, u64::MAX);
    let limits = Limits {
        document_bytes: 128,
        compact_after: 1,
        ..Default::default()
    };
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    check_hidden_copy_reservation(&store, &relay, &doc).await;
    assert_snapshot(&store, &"x".repeat(96));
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
        relay
            .handle(&other, &append_delta(&doc, "-other"))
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

async fn join_compacting_room(store: &Memory) -> (Relay<Memory>, Session) {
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
        issuer: None,
        origin: None,
    };
    relay.ticket([72; 32], "room", writer).await.unwrap();
    let session = relay.join([72; 32], "room").await.unwrap();
    (relay, session)
}

fn only_snapshot(store: &Memory) -> LogFile {
    let files = store.files.lock().unwrap();
    assert_eq!(files.len(), 1, "expected a single compacted log file");
    let snapshot = LogFile::decode(files.values().next().unwrap()).unwrap();
    assert_eq!(snapshot.kind, LogKind::Snapshot);
    snapshot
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
        let (_relay, _session) = join_compacting_room(&store).await;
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
        assert_eq!(only_snapshot(&store).update, update);
    }
}

#[tokio::test(start_paused = true)]
async fn missing_last_folded_update_allows_compaction_on_the_next_tick() {
    use std::time::Duration;
    let store = Memory::default();
    let doc = Doc::with_client_id(9751);
    let text = doc.get_or_insert_text("text");
    text.push(&mut doc.transact_mut(), "first");
    let original = LogFile {
        kind: LogKind::Update,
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
        .insert("original".into(), original.encode());

    // Remove the only folded file between the compactor's read and its delete.
    store.pause_create.store(true, Ordering::SeqCst);
    let (relay, session) = join_compacting_room(&store).await;
    tokio::time::timeout(Duration::from_secs(2), store.entered.notified())
        .await
        .expect("snapshot creation must start");
    assert!(store.files.lock().unwrap().remove("original").is_some());
    store.pause_create.store(false, Ordering::SeqCst);
    store.released.notify_one();
    tokio::time::timeout(Duration::from_secs(2), store.committed.notified())
        .await
        .expect("snapshot creation must finish");
    assert_eq!(restored_text(&only_snapshot(&store).update), "first");

    // A new writer would reset the backoff and mask a failed deletion.
    let before = doc.transact().state_vector();
    text.push(&mut doc.transact_mut(), "-next");
    let delta = doc.transact().encode_state_as_update_v1(&before);
    relay
        .handle(
            &session,
            &Message::Sync(SyncMessage::Update(delta)).encode_v1(),
        )
        .await
        .unwrap();
    // Past the next flush tick, but before the first retry would be due.
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert_eq!(restored_text(&only_snapshot(&store).update), "first-next");
    assert_eq!(store.deletes.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn compaction_refreshes_listing_when_a_folded_member_disappears() {
    compact_with_replaced_snapshot(true).await;
}

#[tokio::test(start_paused = true)]
async fn compaction_skips_peer_snapshot_and_compacts_next_edit_promptly() {
    compact_with_replaced_snapshot(false).await;
}

async fn compact_with_replaced_snapshot(update_remains: bool) {
    let store = Memory::default();
    let doc = Doc::with_client_id(9);
    let text = doc.get_or_insert_text("text");
    text.push(&mut doc.transact_mut(), "folded");
    let update = LogFile {
        kind: LogKind::Update,
        millis: 10,
        nonce: 0,
        update: doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default()),
    };
    store.insert_log("update", &update);
    store.insert_log(
        "old-snapshot",
        &LogFile {
            kind: LogKind::Snapshot,
            millis: 10,
            nonce: 1,
            update: vec![0, 0],
        },
    );
    let (relay, mut session) = join_compacting_room(&store).await;
    pause_next_listing(&store).await;
    text.push(&mut doc.transact_mut(), "-concurrent");
    {
        let mut files = store.files.lock().unwrap();
        files.insert(
            "replacement".into(),
            LogFile {
                kind: LogKind::Snapshot,
                millis: 10,
                nonce: 2,
                update: doc
                    .transact()
                    .encode_state_as_update_v1(&StateVector::default()),
            }
            .encode(),
        );
        assert!(files.remove("old-snapshot").is_some());
        if !update_remains {
            assert!(files.remove("update").is_some());
        }
    }
    store.list_released.notify_one();
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let observed = std::iter::from_fn(|| session.incoming.try_recv().ok()).find_map(|frame| {
        match Message::decode_v1(&frame.unwrap()).unwrap() {
            Message::Sync(SyncMessage::Update(update)) => Some(restored_text(&update)),
            _ => None,
        }
    });
    assert_eq!(observed.as_deref(), Some("folded-concurrent"));
    assert_eq!(
        store.calls.load(Ordering::SeqCst),
        usize::from(update_remains),
        "compact this cycle if updates remain"
    );
    assert_eq!(
        store.deletes.load(Ordering::SeqCst),
        2 * usize::from(update_remains)
    );
    assert_snapshot(&store, "folded-concurrent");

    if !update_remains {
        // Reuse the same writer to leave the compaction retry deadline unchanged.
        relay
            .handle(&session, &append_delta(&doc, "-next"))
            .await
            .unwrap();
        flush_tick().await;
        assert_eq!(
            store.calls.load(Ordering::SeqCst),
            2,
            "the next tick must flush the edit and compact it"
        );
        assert_snapshot(&store, "folded-concurrent-next");
    }
}

#[tokio::test(start_paused = true)]
async fn compaction_consolidates_snapshots_when_the_last_update_disappears() {
    let store = Memory::default();
    let doc = seed_snapshot(&store, 95, 10);
    let snapshot = LogFile::decode(&store.read("seed").await.unwrap()).unwrap();
    for nonce in [2, 3] {
        store.insert_log(
            &format!("snapshot-{nonce}"),
            &LogFile {
                nonce,
                ..snapshot.clone()
            },
        );
    }
    store.insert_log(
        "update",
        &LogFile {
            kind: LogKind::Update,
            millis: 10,
            nonce: 4,
            update: vec![0, 0],
        },
    );
    // The snapshots fit replay but leave too little room for an ordinary write.
    let relay = Relay::new(
        store.clone(),
        Limits {
            document_bytes: 128,
            compact_after: 1,
            ..Default::default()
        },
        store.changes.clone(),
    );
    let session = join_writer(&relay, 78, "writer").await;
    assert!(store.files.lock().unwrap().remove("update").is_some());
    flush_tick().await;
    relay
        .handle(&session, &append_delta(&doc, "y"))
        .await
        .expect("consolidation must free enough space to admit the next edit");
    assert_eq!(store.deletes.load(Ordering::SeqCst), 3);
    assert_snapshot(&store, &"x".repeat(95));
}

#[tokio::test(start_paused = true)]
async fn compaction_preserves_a_missing_update_over_an_old_snapshot_on_restart() {
    compact_with_old_snapshot(false).await;
}

#[tokio::test(start_paused = true)]
async fn compaction_preserves_a_missing_deletion_over_an_old_snapshot_on_restart() {
    compact_with_old_snapshot(true).await;
}

async fn compact_with_old_snapshot(delete: bool) {
    let store = Memory::default();
    let doc = seed_snapshot(&store, 1, 10);
    let text = doc.get_or_insert_text("text");
    let before = doc.transact().state_vector();
    let expected = if delete {
        text.remove_range(&mut doc.transact_mut(), 0, 1);
        // A state vector alone cannot tell that the snapshot needs this deletion.
        assert_eq!(doc.transact().state_vector(), before);
        ""
    } else {
        text.push(&mut doc.transact_mut(), "-later");
        "x-later"
    };
    store.insert_log(
        "update",
        &LogFile {
            kind: LogKind::Update,
            millis: 11,
            nonce: 0,
            update: doc.transact().encode_state_as_update_v1(&before),
        },
    );
    let (relay, mut writer) = join_compacting_room(&store).await;
    assert!(store.files.lock().unwrap().remove("update").is_some());
    flush_tick().await;
    assert_eq!(synced_text(&relay, &mut writer).await, expected);

    let restart = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    let mut reader = join_writer(&restart, 2, "reader").await;
    assert_eq!(synced_text(&restart, &mut reader).await, expected);
    assert_snapshot(&store, expected);
}

#[tokio::test(start_paused = true)]
async fn snapshot_must_still_cover_edits_after_the_authority_recheck() {
    use std::time::Duration;

    let store = Memory::default();
    let doc = seed_snapshot(&store, 1, 10);
    let mut update = LogFile {
        kind: LogKind::Update,
        millis: 11,
        nonce: 0,
        update: vec![0, 0],
    };
    store.insert_log("folded", &update);
    let (_relay, mut peer) = join_compacting_room(&store).await;
    assert!(store.files.lock().unwrap().remove("folded").is_some());
    pause_next_listing(&store).await;
    store.pause_access.store(true, Ordering::SeqCst);
    store.list_released.notify_one();
    tokio::time::timeout(Duration::from_secs(1), store.entered.notified())
        .await
        .unwrap();

    // The snapshot covered the room at reload. While authority is checked,
    // ingest a new edit and refresh after its resource disappears.
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), "-late");
    update.update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    store.insert_log("late", &update);
    store.changes.created("room", "late");
    observe_update(&mut peer, &update.update).await;
    assert!(store.files.lock().unwrap().remove("late").is_some());
    store.changes.created("room", "missing");
    tokio::task::yield_now().await;
    assert_eq!(store.lists.load(Ordering::SeqCst), 3);
    store.released.notify_one();
    tokio::task::yield_now().await;
    assert_snapshot(&store, "x-late");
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
        let (_relay, _session) = join_compacting_room(&store).await;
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
                    issuer: None,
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
async fn tied_snapshots_after_failed_compaction_follow_listing_order() {
    let store = Memory::default();
    store.quiet_create.store(true, Ordering::SeqCst);
    store.fail_after_create.store(true, Ordering::SeqCst);
    let doc = Doc::with_client_id(1);
    let text = doc.get_or_insert_text("text");
    text.push(&mut doc.transact_mut(), "A");
    let seed = LogFile {
        kind: LogKind::Snapshot,
        millis: 100,
        nonce: 1,
        update: vec![0, 0],
    };
    let update = LogFile {
        kind: LogKind::Update,
        millis: 101,
        nonce: 0,
        update: doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default()),
    };
    store.insert_log("seed", &seed);
    store.insert_log("initial", &update);
    let limits = Limits {
        compact_after: 1,
        ..Default::default()
    };
    let relay = Relay::new(store.clone(), limits.clone(), store.changes.clone());
    let writer = join_writer(&relay, 1, "writer").await;
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        store.committed.notified(),
    )
    .await
    .unwrap();
    assert_eq!(store.deletes.load(Ordering::SeqCst), 0);
    // The unconfirmed snapshot is invisible to the second compaction. Both
    // snapshots advance the same seed key and only the second includes B.
    *store.omit_once.lock().unwrap() = Some("100-2-0".into());
    store.fail_after_create.store(false, Ordering::SeqCst);
    text.push(&mut doc.transact_mut(), "B");
    relay.handle(&writer, &update_frame(&doc)).await.unwrap();
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    tokio::task::yield_now().await;

    let mut names = store.list("room").await.unwrap();
    assert_eq!(names.len(), 2);
    names.sort(); // The fixture appends the create call number to identical keys.
    for text in ["AB", "A"] {
        *store.listing.lock().unwrap() = Some(names.clone());
        let mut ordered = Vec::new();
        for name in store.list("room").await.unwrap() {
            let file = LogFile::decode(&store.read(&name).await.unwrap()).unwrap();
            assert_eq!(
                (file.kind, file.millis, file.nonce),
                (LogKind::Snapshot, 100, 2)
            );
            ordered.push(file);
        }
        let expected = restored_text(&load(ordered, limits.document_bytes).unwrap());
        assert_eq!(expected, text);
        // Reopen with independent hash seeds, with and without a duplicate.
        let mut repeated = names.clone();
        repeated.push(names[0].clone());
        for i in 0..16 {
            let listing = if i % 2 == 0 { &names } else { &repeated };
            *store.listing.lock().unwrap() = Some(listing.clone());
            let before = store.reads.load(Ordering::SeqCst);
            let restart = Relay::new(store.clone(), limits.clone(), store.changes.clone());
            let mut reader = join_writer(&restart, 2, "reader").await;
            assert_eq!(synced_text(&restart, &mut reader).await, expected);
            assert_eq!(store.reads.load(Ordering::SeqCst) - before, 2);
        }
        names.reverse();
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
                    issuer: None,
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
        issuer: None,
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
    store.insert_log("external-snapshot", &snapshot);
    store.changes.created("room", "external-snapshot");
    // Observe the snapshot through the live relay before releasing the in-flight create.
    observe_update(&mut session, &snapshot.update).await;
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
        issuer: None,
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
        issuer: None,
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
                issuer: None,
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
                issuer: None,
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
                issuer: None,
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
    observe_update(&mut owner, &outside).await;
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
                issuer: None,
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
                issuer: None,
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
                issuer: None,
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

const SETTLE: std::time::Duration = std::time::Duration::from_secs(30);

fn updates(store: &Memory) -> usize {
    let files = store.files.lock().unwrap();
    files.values().filter(|f| f.starts_with(b"JYU1")).count()
}

async fn edit(relay: &Relay<Memory>, session: &Session, text: &str) {
    let doc = Doc::new();
    doc.get_or_insert_text("text")
        .push(&mut doc.transact_mut(), text);
    relay.handle(session, &update_frame(&doc)).await.unwrap();
}

/// A log file that another writer adds to the room.
async fn foreign_file(store: &Memory, name: &str) {
    store.insert_log(
        name,
        &LogFile {
            kind: LogKind::Update,
            millis: 1,
            nonce: 1,
            update: vec![0, 0],
        },
    );
    store.changes.created("room", name);
    tokio::task::yield_now().await;
}

#[tokio::test(start_paused = true)]
async fn settle_stores_queued_updates_and_stops_compaction() {
    let store = Memory::default();
    let limits = Limits {
        compact_after: 1,
        ..Limits::default()
    };
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    assert!(relay.settle(SETTLE).await.is_empty(), "no rooms");

    let relay = Relay::new(store.clone(), relay.limits().clone(), store.changes.clone());
    let session = join_writer(&relay, 1, "writer").await;
    // Back the first attempt off far enough that only settling retries it promptly.
    store.fail.store(true, Ordering::SeqCst);
    edit(&relay, &session, "kept").await;
    tokio::time::sleep(std::time::Duration::from_secs(20)).await;
    store.fail.store(false, Ordering::SeqCst);
    relay.leave(&session).await;
    assert_eq!(updates(&store), 0);
    let started = tokio::time::Instant::now();
    assert!(relay.settle(SETTLE).await.is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(updates(&store), 1);
    let calls = store.calls.load(Ordering::SeqCst);
    tokio::time::sleep(std::time::Duration::from_secs(50)).await;
    assert_eq!(store.calls.load(Ordering::SeqCst), calls, "no compaction");
    assert_eq!(updates(&store), 1);
}

#[tokio::test(start_paused = true)]
async fn settle_reports_rooms_the_store_keeps_refusing() {
    let store = Memory::default();
    store.fail.store(true, Ordering::SeqCst);
    let relay = Relay::new(store.clone(), Limits::default(), store.changes.clone());
    let session = join_writer(&relay, 1, "writer").await;
    edit(&relay, &session, "lost").await;
    let started = tokio::time::Instant::now();
    assert_eq!(relay.settle(SETTLE).await, ["room"]);
    assert!(started.elapsed() >= SETTLE);
}

#[tokio::test(start_paused = true)]
async fn settle_does_not_wait_for_an_update_without_log_space() {
    let store = Memory::default();
    let limits = Limits {
        max_log_files: 2,
        ..Limits::default()
    };
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    let session = join_writer(&relay, 1, "writer").await;
    tokio::task::yield_now().await;
    edit(&relay, &session, "blocked").await;
    foreign_file(&store, "a").await;
    foreign_file(&store, "b").await;
    let started = tokio::time::Instant::now();
    assert_eq!(relay.settle(SETTLE).await, ["room"]);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn interrupted_cleanup_makes_space_for_a_queued_update_while_settling() {
    let store = Memory::default();
    *store.delete_fault.lock().unwrap() = Some((LogKind::Update, Fault::Store));
    let limits = Limits {
        max_log_files: 3,
        compact_after: 1,
        ..Limits::default()
    };
    let relay = Relay::new(store.clone(), limits, store.changes.clone());
    let session = join_writer(&relay, 1, "writer").await;
    edit(&relay, &session, "first").await;
    // The update, its snapshot, and the delete that fails.
    while store.deletes.load(Ordering::SeqCst) == 0 {
        flush_tick().await;
    }
    assert_eq!(store.files.lock().unwrap().len(), 2);
    let calls = store.calls.load(Ordering::SeqCst);
    edit(&relay, &session, "second").await;
    foreign_file(&store, "a").await;
    assert_eq!(store.calls.load(Ordering::SeqCst), calls, "still queued");
    assert!(relay.settle(SETTLE).await.is_empty());
    assert_eq!(store.calls.load(Ordering::SeqCst), calls + 1);
}

#[tokio::test(start_paused = true)]
async fn settle_waits_for_a_compaction_in_progress() {
    // Paused while refreshing the log, before its snapshot, and while writing the snapshot.
    for refreshing in [true, false] {
        let store = Memory::default();
        let limits = Limits {
            compact_after: 1,
            ..Limits::default()
        };
        let relay = Relay::new(store.clone(), limits, store.changes.clone());
        let session = join_writer(&relay, 1, "writer").await;
        store.pause_list.store(true, Ordering::SeqCst);
        edit(&relay, &session, "kept").await;
        store.list_entered.notified().await;
        let released = if refreshing {
            &store.list_released
        } else {
            store.pause_create.store(true, Ordering::SeqCst);
            store.list_released.notify_one();
            store.entered.notified().await;
            &store.released
        };
        let settle = relay.settle(SETTLE);
        tokio::pin!(settle);
        for _ in 0..3 {
            assert!(poll_once(&mut settle).await.is_none(), "{refreshing}");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        store.pause_create.store(false, Ordering::SeqCst);
        released.notify_one();
        assert!(settle.await.is_empty());
        // A snapshot under way is confirmed. Nothing is written or deleted after settling.
        let files = store.files.lock().unwrap().len();
        assert_eq!(files, if refreshing { 1 } else { 2 });
        tokio::time::sleep(std::time::Duration::from_secs(50)).await;
        assert_eq!(store.files.lock().unwrap().len(), files);
        assert_eq!(store.deletes.load(Ordering::SeqCst), 0);
    }
}

async fn poll_once<F: std::future::Future + Unpin>(future: &mut F) -> Option<F::Output> {
    std::future::poll_fn(|cx| {
        std::task::Poll::Ready(match std::pin::Pin::new(&mut *future).poll(cx) {
            std::task::Poll::Ready(output) => Some(output),
            std::task::Poll::Pending => None,
        })
    })
    .await
}
