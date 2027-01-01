//! Admission, authority and bounds of a relay, over a store whose rules a test changes.

use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex as Lock;
use yrs::sync::awareness::AwarenessUpdateEntry;
use yrs::sync::AwarenessUpdate;
use yrs::updates::decoder::Decode;
use yrs::{ClientID, Doc, ReadTxn, StateVector, Text, Transact};

const READ: Access = Access {
    read: true,
    write: false,
    delete: false,
};
const WRITE: Access = Access {
    read: true,
    write: true,
    delete: false,
};
const ALL: Access = Access {
    read: true,
    write: true,
    delete: true,
};
const NONE: Access = Access {
    read: false,
    write: false,
    delete: false,
};

/// Keeps what it is given, in the order of the names, and answers for every agent as told.
#[derive(Clone)]
struct Backend {
    access: Arc<Lock<Access>>,
    files: Arc<Lock<BTreeMap<String, Vec<u8>>>>,
    /// A file that can't be deleted.
    stuck: Arc<Lock<Option<String>>>,
    /// Listings asked for, and whether they fail.
    lists: Arc<Lock<(usize, bool)>>,
}

#[async_trait]
impl Authorizer for Backend {
    async fn access(&self, _: &str, _: &Agent) -> Result<Access, Fault> {
        Ok(*self.access.lock().unwrap())
    }
}

#[async_trait]
impl RoomStore for Backend {
    async fn list(&self, _: &str) -> Result<Vec<String>, Fault> {
        let mut lists = self.lists.lock().unwrap();
        lists.0 += 1;
        if lists.1 {
            return Err(Fault::Store);
        }
        Ok(self.names())
    }
    async fn read(&self, file: &str) -> Result<Vec<u8>, Fault> {
        let files = self.files.lock().unwrap();
        files.get(file).cloned().ok_or(Fault::NotFound)
    }
    async fn create(&self, _: &str, _: &Agent, file: &LogFile) -> Result<String, Fault> {
        Ok(self.add(file))
    }
    async fn delete(&self, _: &str, _: &Agent, file: &str) -> Result<(), Fault> {
        if self.stuck.lock().unwrap().as_deref() == Some(file) {
            return Err(Fault::Store);
        }
        let gone = self.files.lock().unwrap().remove(file);
        gone.map(drop).ok_or(Fault::NotFound)
    }
}

impl Backend {
    fn names(&self) -> Vec<String> {
        self.files.lock().unwrap().keys().cloned().collect()
    }

    /// Keep `file` under the name after the last.
    fn add(&self, file: &LogFile) -> String {
        let mut files = self.files.lock().unwrap();
        let last = files.keys().next_back().map_or(0, |n| n.parse().unwrap());
        let name = format!("{:02}", last + 1);
        files.insert(name.clone(), file.encode());
        name
    }

    /// The kinds and keys of what it keeps.
    fn keys(&self) -> Vec<(LogKind, u64, u32)> {
        let files = self.files.lock().unwrap();
        let files = files.values().map(|f| LogFile::decode(f).unwrap());
        files.map(|f| (f.kind, f.millis, f.nonce)).collect()
    }
}

fn relay(limits: Limits) -> (Backend, Relay<Backend>) {
    let backend = Backend {
        access: Arc::new(Lock::new(WRITE)),
        files: Default::default(),
        stuck: Default::default(),
        lists: Default::default(),
    };
    let relay = Relay::new(backend.clone(), limits, Changes::default());
    (backend, relay)
}

fn log(kind: LogKind, millis: u64, nonce: u32, update: Vec<u8>) -> LogFile {
    LogFile {
        kind,
        millis,
        nonce,
        update,
    }
}

fn agent(subject: &str) -> Agent {
    Agent {
        subject: subject.into(),
        ..Agent::default()
    }
}

async fn join(relay: &Relay<Backend>, id: u8, subject: &str) -> Session {
    let ticket = relay.ticket([id; 32], "room", agent(subject)).await;
    ticket.unwrap();
    relay.join([id; 32], "room").await.unwrap()
}

/// A first update of exactly `size` bytes by client `id`.
fn sized(id: u64, size: usize) -> Vec<u8> {
    let update = |length| {
        let doc = Doc::with_client_id(id);
        doc.get_or_insert_text("t")
            .insert(&mut doc.transact_mut(), 0, &"x".repeat(length));
        let state = doc.transact();
        state.encode_state_as_update_v1(&StateVector::default())
    };
    let update = (1..size).map(update).find(|u| u.len() >= size).unwrap();
    assert_eq!(update.len(), size);
    update
}

fn frame(update: Vec<u8>) -> Vec<u8> {
    Message::Sync(SyncMessage::Update(update)).encode_v1()
}

fn presence(id: u64, clock: u32) -> Vec<u8> {
    let json = "{}".into();
    let clients = [(ClientID::new(id), AwarenessUpdateEntry { clock, json })];
    Message::Awareness(AwarenessUpdate {
        clients: clients.into(),
    })
    .encode_v1()
}

fn received(session: &mut Session) -> Vec<Message> {
    let frames = std::iter::from_fn(|| session.incoming.try_recv().ok());
    frames
        .map(|frame| Message::decode_v1(&frame.unwrap()).unwrap())
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_ticket_is_used_once_for_its_room_and_in_time() {
    let (backend, relay) = relay(Limits::default());
    let give = |id: u8| relay.ticket([id; 32], "room", agent("a"));
    for id in 1..=4 {
        give(id).await.unwrap();
    }
    assert_eq!(relay.join([9; 32], "room").await.err(), Some(Fault::Ticket));
    // A ticket shown for another room is used up.
    assert_eq!(
        relay.join([1; 32], "other").await.err(),
        Some(Fault::Ticket)
    );
    assert_eq!(relay.join([1; 32], "room").await.err(), Some(Fault::Ticket));
    assert!(relay.join([2; 32], "room").await.is_ok());
    assert_eq!(relay.join([2; 32], "room").await.err(), Some(Fault::Ticket));
    tokio::time::advance(Duration::from_secs(59)).await;
    assert!(relay.join([3; 32], "room").await.is_ok());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(relay.join([4; 32], "room").await.err(), Some(Fault::Ticket));

    // Who lost the right to read since gets no further.
    give(5).await.unwrap();
    *backend.access.lock().unwrap() = NONE;
    let refused = relay.join([5; 32], "room").await.err();
    assert_eq!(refused, Some(Fault::Forbidden));
    assert_eq!(give(6).await, Err(Fault::Forbidden));
}

#[tokio::test(start_paused = true)]
async fn tickets_are_bounded_for_each_person_and_in_all() {
    let limits = Limits {
        tickets_per_agent: 2,
        max_tickets: 3,
        ..Limits::default()
    };
    let (_, relay) = relay(limits);
    assert_eq!(relay.limits().max_tickets, 3);
    let give = |id: u8, subject: &str| relay.ticket([id; 32], "room", agent(subject));
    give(1, "a").await.unwrap();
    tokio::time::advance(Duration::from_secs(30)).await;
    give(2, "a").await.unwrap();
    assert_eq!(give(3, "a").await, Err(Fault::Capacity));
    give(4, "b").await.unwrap();
    assert_eq!(give(5, "c").await, Err(Fault::Capacity));
    // The first expires, and no other.
    tokio::time::advance(Duration::from_secs(30)).await;
    give(6, "a").await.unwrap();
    assert_eq!(give(7, "a").await, Err(Fault::Capacity));
    assert_eq!(give(8, "c").await, Err(Fault::Capacity));
}

#[tokio::test(start_paused = true)]
async fn a_browser_shows_the_origin_of_its_ticket() {
    let (_, relay) = relay(Limits::default());
    let from = |origin: Option<&str>| Agent {
        origin: origin.map(str::to_owned),
        ..agent("a")
    };
    let app = "https://app.example";
    relay
        .ticket([1; 32], "room", from(Some(app)))
        .await
        .unwrap();
    relay.ticket([2; 32], "room", from(None)).await.unwrap();
    let check = |id: u8, room: &'static str, origin| relay.check_origin([id; 32], room, origin);
    assert_eq!(check(1, "room", Some(app)).await, Ok(()));
    assert_eq!(check(1, "room", None).await, Ok(()));
    let other = Some("https://other.example");
    assert_eq!(check(1, "room", other).await, Err(Fault::Forbidden));
    assert_eq!(check(2, "room", other).await, Ok(()));
    assert_eq!(check(1, "other", Some(app)).await, Err(Fault::Ticket));
    assert_eq!(check(3, "room", Some(app)).await, Err(Fault::Ticket));
    // Looking doesn't use the ticket up, and time does.
    tokio::time::advance(Duration::from_secs(59)).await;
    assert_eq!(check(1, "room", Some(app)).await, Ok(()));
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(check(1, "room", Some(app)).await, Err(Fault::Ticket));
}

/// Both the ticket and the rules at the time of joining have to allow writing.
#[tokio::test(start_paused = true)]
async fn an_observer_stays_one() {
    for (then, now) in [(READ, WRITE), (WRITE, READ), (READ, READ)] {
        let (backend, relay) = relay(Limits::default());
        *backend.access.lock().unwrap() = then;
        relay.ticket([1; 32], "room", agent("a")).await.unwrap();
        *backend.access.lock().unwrap() = now;
        let session = relay.join([1; 32], "room").await.unwrap();
        assert!(session.room.lock().await.writers.is_empty());
        let update = frame(sized(7, 20));
        assert_eq!(relay.handle(&session, &update).await, Err(Fault::Forbidden));
        // Better rules don't make a writer of it either.
        *backend.access.lock().unwrap() = WRITE;
        relay.recheck(&session).await.unwrap();
        assert_eq!(relay.handle(&session, &update).await, Err(Fault::Forbidden));
        relay.handle(&session, &presence(1, 1)).await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn a_writer_follows_the_rules_while_connected() {
    let (backend, relay) = relay(Limits::default());
    let session = join(&relay, 1, "a").await;
    assert_eq!(session.room.lock().await.writers, [agent("a")]);
    let edit = |id| frame(sized(id, 20));
    relay.recheck(&session).await.unwrap();
    relay.handle(&session, &edit(1)).await.unwrap();
    *backend.access.lock().unwrap() = READ;
    relay.recheck(&session).await.unwrap();
    assert_eq!(
        relay.handle(&session, &edit(2)).await,
        Err(Fault::Forbidden)
    );
    *backend.access.lock().unwrap() = NONE;
    assert_eq!(relay.recheck(&session).await, Err(Fault::Forbidden));
}

#[tokio::test(start_paused = true)]
async fn the_others_are_told_who_comes_and_who_leaves() {
    let (_, relay) = relay(Limits::default());
    let mut a = join(&relay, 1, "a").await;
    let mut b = join(&relay, 2, "b").await;
    received(&mut a);
    received(&mut b);
    relay.handle(&a, &presence(1, 4)).await.unwrap();
    assert_eq!(received(&mut a), []);
    let here = Message::decode_v1(&presence(1, 4)).unwrap();
    assert_eq!(received(&mut b), [here]);
    relay.leave(&a).await;
    let told = received(&mut b);
    let [Message::Awareness(gone)] = &told[..] else {
        panic!("one message was due, not {told:?}")
    };
    let gone = &gone.clients[&ClientID::new(1)];
    assert_eq!((gone.clock, &*gone.json), (4, "null"));
    // The connection is gone, so nothing it sends counts any more.
    assert_eq!(
        relay.handle(&a, &presence(1, 5)).await,
        Err(Fault::Forbidden)
    );
    assert_eq!(a.room.lock().await.peers.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_message_as_large_as_a_limit_is_taken() {
    let size = 200;
    let limits = Limits {
        message_bytes: frame(sized(1, size)).len(),
        document_bytes: size,
        ..Limits::default()
    };
    let (_, relay) = relay(limits.clone());
    let session = join(&relay, 1, "a").await;
    for more in [1, 2] {
        let update = frame(sized(1, size + more));
        assert_eq!(update.len(), limits.message_bytes + more);
        assert_eq!(relay.handle(&session, &update).await, Err(Fault::TooLarge));
    }
    relay
        .handle(&session, &frame(sized(1, size)))
        .await
        .unwrap();
}

/// What waits for the store is bounded in all, over every author of a room.
#[tokio::test(start_paused = true)]
async fn waiting_updates_share_the_size_of_a_document() {
    let limits = Limits {
        document_bytes: 200,
        ..Limits::default()
    };
    let (_, relay) = relay(limits);
    let a = join(&relay, 1, "a").await;
    let b = join(&relay, 2, "b").await;
    // The room has them already, so that only what waits grows.
    let (first, second) = (sized(1, 100), sized(2, 101));
    let room = a.room.clone();
    let together = merge_updates_v1([&first, &second]).unwrap();
    assert!(together.len() <= 200);
    relay.handle(&a, &frame(first)).await.unwrap();
    assert_eq!(relay.handle(&b, &frame(second)).await, Err(Fault::Capacity));
    relay.handle(&b, &frame(sized(2, 100))).await.unwrap();
    let waiting: Vec<_> = {
        let room = room.lock().await;
        room.pending.values().map(|p| p.update.len()).collect()
    };
    assert_eq!(waiting, [100, 100]);
}

/// The answers to one frame are bounded like a document with a message around it.
#[tokio::test(start_paused = true)]
async fn the_answers_to_one_frame_are_bounded() {
    let question = Message::Sync(SyncMessage::SyncStep1(StateVector::default())).encode_v1();
    let answer = Message::Sync(SyncMessage::SyncStep2(sized(1, 90))).encode_v1();
    for (short, result) in [
        (0, Ok(())),
        (1, Err(Fault::Capacity)),
        (2, Err(Fault::Capacity)),
    ] {
        let limits = Limits {
            document_bytes: 100,
            message_bytes: 3 * answer.len() - 100 - short,
            ..Limits::default()
        };
        let (_, relay) = relay(limits);
        let mut session = join(&relay, 1, "a").await;
        relay.handle(&session, &frame(sized(1, 90))).await.unwrap();
        received(&mut session);
        let asked = relay.handle(&session, &question.repeat(3)).await;
        assert_eq!(asked, result);
        let answers = received(&mut session).len();
        assert_eq!(answers, if result.is_ok() { 3 } else { 2 });
    }
}

/// A log is read when each resource holds at most a document, and all of them at most four.
#[tokio::test(start_paused = true)]
async fn a_log_as_large_as_its_limits_is_read() {
    let limits = Limits {
        document_bytes: 200,
        ..Limits::default()
    };
    let file = |kind, millis, size| log(kind, millis, 0, sized(1, size));
    let old = |size| file(LogKind::Update, 0, size);
    let snapshot = || file(LogKind::Snapshot, 1, 100 - 16);
    let nearly = |last| vec![old(200), old(200), old(200), snapshot(), old(last)];
    let large = Some(Fault::TooLarge);
    for (files, result) in [
        (vec![old(200), snapshot()], None),
        (vec![old(201), snapshot()], large),
        (vec![old(202), snapshot()], large),
        (nearly(36), None),
        (nearly(37), large),
        (nearly(38), large),
    ] {
        let (backend, relay) = relay(limits.clone());
        for file in &files {
            backend.add(file);
        }
        relay.ticket([1; 32], "room", agent("a")).await.unwrap();
        let joined = relay.join([1; 32], "room").await;
        let sizes: Vec<_> = files.iter().map(|f| f.update.len()).collect();
        assert_eq!(joined.as_ref().err(), result.as_ref(), "{sizes:?}");
        if let Ok(session) = joined {
            relay.reload("room", &session.room).await.unwrap();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_update_needs_a_place_and_space_in_the_log() {
    let limits = Limits {
        document_bytes: 100,
        max_log_files: 2,
        ..Limits::default()
    };
    let (_, relay) = relay(limits.clone());
    let session = join(&relay, 1, "a").await;
    let mut room = session.room.lock().await;
    // Four documents, less the snapshot that compaction needs, and the envelope of the update.
    let most = 400 - 116 - 16;
    assert!(!room.blocked(&limits, &vec![0; most]));
    assert!(room.blocked(&limits, &vec![0; most + 1]));
    room.retained_bytes = 50;
    assert!(!room.blocked(&limits, &vec![0; most - 50]));
    assert!(room.blocked(&limits, &vec![0; most - 49]));
    room.retained_bytes = 0;
    for name in ["1", "2"] {
        assert!(!room.blocked(&limits, &[]));
        room.files.insert(
            name.into(),
            Retained {
                kind: LogKind::Update,
                key: (1, 1),
                bytes: 0,
            },
        );
    }
    assert!(room.blocked(&limits, &[]));
}

/// What an incoming update has to leave free: a create in flight, and what waits.
#[tokio::test(start_paused = true)]
async fn writes_in_flight_and_waiting_have_their_places() {
    let (_, relay) = relay(Limits::default());
    let a = join(&relay, 1, "a").await;
    let b = join(&relay, 2, "b").await;
    relay.handle(&a, &frame(sized(1, 30))).await.unwrap();
    let mut room = a.room.lock().await;
    let (alice, bob) = (agent("a"), agent("b"));
    let revision = room.pending[&alice].revision;
    // Its own waiting update is replaced, and that of another stays.
    assert_eq!(room.write_reservations(&alice), (0, 0));
    assert_eq!(room.write_reservations(&bob), (1, 46));
    // The update in flight is the one that waits.
    room.flushing = Some((alice.clone(), revision, 46));
    assert_eq!(room.write_reservations(&alice), (1, 46));
    assert_eq!(room.write_reservations(&bob), (1, 92));
    // It is an older one, or nothing of its author waits any more.
    room.flushing = Some((alice.clone(), revision + 1, 40));
    assert_eq!(room.write_reservations(&alice), (1, 40));
    assert_eq!(room.write_reservations(&bob), (2, 86));
    room.pending.clear();
    assert_eq!(room.write_reservations(&alice), (1, 40));
    assert_eq!(room.write_reservations(&bob), (1, 40));
    drop(room);
    relay.leave(&b).await;
}

#[tokio::test(start_paused = true)]
async fn the_writers_seen_last_are_remembered() {
    let (_, relay) = relay(Limits::default());
    let session = join(&relay, 1, "a").await;
    let mut room = session.room.lock().await;
    let revision = room.writers_revision;
    let subjects = |room: &Room| -> String {
        let writers = room.writers.iter();
        writers.map(|writer| &*writer.subject).collect()
    };
    for (subject, writers, changes) in [
        ("b", "ab", 1),
        ("c", "abc", 2),
        ("a", "bca", 2),
        ("c", "bac", 2),
        ("d", "acd", 3),
        ("b", "cdb", 4),
    ] {
        room.remember_writer(&agent(subject), 3);
        assert_eq!(subjects(&room), writers);
        assert_eq!(room.writers_revision, revision + changes);
    }
    room.remember_writer(&agent("e"), 0);
    assert_eq!(subjects(&room), "cdb");
}

#[test]
fn a_feed_ends_with_its_last_listener() {
    let changes = Changes::default();
    let topics = || {
        let topics = changes.0.lock().unwrap();
        let mut topics: Vec<_> = topics.keys().cloned().collect();
        topics.sort();
        topics
    };
    let mut a = changes.subscribe("a");
    let b = changes.subscribe("b");
    let mut again = changes.subscribe("a");
    assert_eq!(topics(), ["a", "b"]);
    drop(b);
    let _c = changes.subscribe("c");
    assert_eq!(topics(), ["a", "c"]);
    changes.created("a", "file");
    changes.created("b", "file");
    for feed in [&mut a, &mut again] {
        assert_eq!(feed.try_recv().unwrap(), "file");
        assert!(feed.try_recv().is_err());
    }
}

/// A file that another server wrote is held to the same bounds as one read at the start.
#[tokio::test(start_paused = true)]
async fn a_new_file_is_taken_within_the_limits() {
    let limits = Limits {
        document_bytes: 200,
        max_log_files: 3,
        ..Limits::default()
    };
    let (backend, relay) = relay(limits);
    let session = join(&relay, 1, "a").await;
    let room = &session.room;
    let ingest = async |size| {
        let name = backend.add(&log(LogKind::Update, 1, 1, sized(1, size)));
        let result = relay.ingest("room", room, &name).await;
        if result.is_err() {
            backend.files.lock().unwrap().remove(&name);
        }
        result
    };
    for size in [201, 202] {
        assert_eq!(ingest(size).await, Err(Fault::TooLarge));
    }
    assert_eq!(ingest(200).await, Ok(()));
    assert_eq!(room.lock().await.retained_bytes, 216);
    // Four documents in all.
    room.lock().await.retained_bytes = 800 - 100;
    for size in [85, 86] {
        assert_eq!(ingest(size).await, Err(Fault::TooLarge));
    }
    assert_eq!(ingest(84).await, Ok(()));
    assert_eq!(room.lock().await.retained_bytes, 800);
    // The same news again changes nothing.
    assert_eq!(relay.ingest("room", room, "01").await, Ok(()));
    assert_eq!(room.lock().await.retained_bytes, 800);
    room.lock().await.retained_bytes = 0;
    assert_eq!(ingest(30).await, Ok(()));
    assert_eq!(ingest(30).await, Err(Fault::Capacity));
    // What is no log resource is none of its business, whatever its size.
    let other = vec![b'x'; 1000];
    backend.files.lock().unwrap().insert("99".into(), other);
    assert_eq!(relay.ingest("room", room, "99").await, Ok(()));
    assert_eq!(room.lock().await.files.len(), 3);
}

/// A snapshot holds all that is older than it.
#[tokio::test(start_paused = true)]
async fn what_a_snapshot_covers_is_not_merged_again() {
    use LogKind::{Snapshot, Update};
    for (kind, millis, nonce, merged, cutoff) in [
        (Update, 4, 9, false, (5, 3)),
        (Update, 5, 0, true, (5, 3)),
        (Update, 6, 0, true, (5, 3)),
        (Snapshot, 4, 9, false, (5, 3)),
        (Snapshot, 5, 2, false, (5, 3)),
        (Snapshot, 5, 3, true, (5, 3)),
        (Snapshot, 5, 4, true, (5, 4)),
        (Snapshot, 6, 0, true, (6, 0)),
    ] {
        let (backend, relay) = relay(Limits::default());
        backend.add(&log(Snapshot, 5, 3, sized(1, 30)));
        let mut session = join(&relay, 1, "a").await;
        received(&mut session);
        let name = backend.add(&log(kind, millis, nonce, sized(2, 30)));
        relay.ingest("room", &session.room, &name).await.unwrap();
        let what = format!("{kind:?} {millis} {nonce}");
        assert_eq!(received(&mut session).len(), usize::from(merged), "{what}");
        let room = session.room.lock().await;
        assert_eq!(room.doc.state != sized(1, 30), merged, "{what}");
        assert_eq!(room.cutoff, Some(cutoff), "{what}");
        assert!(room.files.contains_key(&name), "{what}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_edit_as_large_as_the_space_left_is_taken() {
    let limits = Limits {
        document_bytes: 100,
        ..Limits::default()
    };
    let (_, relay) = relay(limits);
    let session = join(&relay, 1, "a").await;
    // Four documents, less a snapshot, less the edit, each with its envelope.
    let left = 400 - 116 - (30 + 16);
    session.room.lock().await.retained_bytes = left + 1;
    let edit = frame(sized(1, 30));
    assert_eq!(relay.handle(&session, &edit).await, Err(Fault::Capacity));
    session.room.lock().await.retained_bytes = left;
    assert_eq!(relay.handle(&session, &edit).await, Ok(()));
}

/// A copy that the listing shows, but that a snapshot has overtaken, has to be written again.
#[tokio::test(start_paused = true)]
async fn an_overtaken_copy_needs_a_place_for_the_next() {
    let (_, relay) = relay(Limits::default());
    let session = join(&relay, 1, "a").await;
    relay.handle(&session, &frame(sized(1, 30))).await.unwrap();
    let mut room = session.room.lock().await;
    let room = &mut *room;
    let batch = room.pending.get_mut(&agent("a")).unwrap();
    batch.attempts = Some(CreateAttempts {
        revision: batch.revision,
        nonce: 7,
        timestamps: vec![5],
        calls: 1,
        bytes: 46,
    });
    assert_eq!(room.write_reservations(&agent("b")), (1, 46));
    let retained = Retained {
        kind: LogKind::Update,
        key: (5, 7),
        bytes: 46,
    };
    room.files.insert("01".into(), retained);
    assert_eq!(room.write_reservations(&agent("b")), (0, 0));
    room.cutoff = Some((6, 0));
    assert_eq!(room.write_reservations(&agent("b")), (1, 46));
    assert_eq!(room.write_reservations(&agent("a")), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_is_written_when_the_log_has_space_for_it() {
    use LogKind::{Snapshot, Update};
    // Three copies of a document and its snapshot are four documents, with their envelopes.
    for (updates, max_log_files, result) in [
        (vec![184, 184, 184], 9, Ok(true)),
        (vec![184, 184, 184, 20], 9, Ok(false)),
        (vec![30, 20], 2, Ok(false)),
        (vec![30, 20], 3, Ok(true)),
    ] {
        let limits = Limits {
            document_bytes: 200,
            max_log_files,
            compact_after: 100,
            ..Limits::default()
        };
        let (backend, relay) = relay(limits);
        *backend.access.lock().unwrap() = ALL;
        for size in &updates {
            backend.add(&log(Update, 5, 1, sized(1, *size)));
        }
        let session = join(&relay, 1, "a").await;
        assert_eq!(relay.compact("room", &session.room).await, result);
        let room = session.room.lock().await;
        let (kept, bytes) = if result == Ok(true) {
            assert_eq!(backend.keys(), [(Snapshot, 5, 0)]);
            (0, room.doc.state.len() + 16)
        } else {
            (updates.len(), updates.iter().map(|size| size + 16).sum())
        };
        assert_eq!(backend.names().len(), kept.max(1));
        assert_eq!(room.update_files, kept);
        assert_eq!(room.retained_bytes, bytes);
        assert!(room.cleanup.is_none());
    }
}

/// The numbers within one millisecond can run out. The next one is free if no update has it.
#[tokio::test(start_paused = true)]
async fn a_snapshot_after_the_last_number_takes_the_next_millisecond() {
    use LogKind::{Snapshot, Update};
    for (after, result, kept) in [
        (6, Ok(false), vec![(Snapshot, 5, u32::MAX), (Update, 6, 1)]),
        (7, Ok(true), vec![(Snapshot, 6, 0)]),
    ] {
        let (backend, relay) = relay(Limits::default());
        *backend.access.lock().unwrap() = ALL;
        backend.add(&log(Snapshot, 5, u32::MAX, sized(1, 30)));
        backend.add(&log(Update, after, 1, sized(2, 30)));
        let session = join(&relay, 1, "a").await;
        assert_eq!(relay.compact("room", &session.room).await, result);
        assert_eq!(backend.keys(), kept);
    }
}

#[tokio::test(start_paused = true)]
async fn no_snapshot_is_written_while_an_update_waits() {
    let (backend, relay) = relay(Limits::default());
    *backend.access.lock().unwrap() = ALL;
    backend.add(&log(LogKind::Update, 5, 1, sized(1, 30)));
    let session = join(&relay, 1, "a").await;
    relay.handle(&session, &frame(sized(2, 30))).await.unwrap();
    assert_eq!(relay.compact("room", &session.room).await, Ok(false));
    assert_eq!(backend.keys(), [(LogKind::Update, 5, 1)]);
}

/// A cleanup that stops halfway goes on with what is left.
#[tokio::test(start_paused = true)]
async fn an_interrupted_cleanup_remembers_the_rest() {
    let (backend, relay) = relay(Limits::default());
    *backend.access.lock().unwrap() = ALL;
    let old = [
        backend.add(&log(LogKind::Snapshot, 5, 1, sized(1, 30))),
        backend.add(&log(LogKind::Update, 6, 1, sized(2, 30))),
    ];
    let session = join(&relay, 1, "a").await;
    let [_, update] = &old;
    *backend.stuck.lock().unwrap() = Some(update.clone());
    let result = relay.compact("room", &session.room).await;
    assert_eq!(result, Err(Fault::Store));
    {
        let room = session.room.lock().await;
        let cleanup = room.cleanup.as_ref().unwrap();
        assert_eq!(cleanup.folded, [(update.clone(), LogKind::Update)]);
        assert_eq!(room.update_files, 1);
    }
    *backend.stuck.lock().unwrap() = None;
    assert_eq!(relay.compact("room", &session.room).await, Ok(true));
    assert_eq!(backend.keys(), [(LogKind::Snapshot, 5, 2)]);
    assert_eq!(session.room.lock().await.update_files, 0);
}

/// Snapshots alone are no reason to write another, however large they are.
#[tokio::test(start_paused = true)]
async fn a_log_without_updates_is_left_alone() {
    let limits = Limits {
        document_bytes: 100,
        ..Limits::default()
    };
    let (backend, relay) = relay(limits);
    *backend.access.lock().unwrap() = ALL;
    backend.add(&log(LogKind::Snapshot, 5, 1, sized(1, 90)));
    backend.add(&log(LogKind::Snapshot, 5, 2, sized(1, 90)));
    let session = join(&relay, 1, "a").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(backend.names(), ["01", "02"]);
    relay.leave(&session).await;
}

#[tokio::test(start_paused = true)]
async fn an_empty_room_is_forgotten_after_a_minute() {
    let (_, relay) = relay(Limits::default());
    let session = join(&relay, 1, "a").await;
    let rooms = async || relay.0.rooms.lock().await.len();
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(rooms().await, 1);
    relay.leave(&session).await;
    tokio::time::sleep(Duration::from_secs(59)).await;
    assert_eq!(rooms().await, 1);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(rooms().await, 0);
}

/// A room that can't be read again asks less and less often, and is not forgotten meanwhile.
#[tokio::test(start_paused = true)]
async fn a_store_that_fails_is_asked_less_and_less() {
    let (backend, relay) = relay(Limits::default());
    let session = join(&relay, 1, "a").await;
    session.room.lock().await.needs_reload = true;
    relay.leave(&session).await;
    *backend.lists.lock().unwrap() = (0, true);
    let mut asked = Vec::new();
    for seconds in [4, 28, 60, 60] {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        asked.push(std::mem::take(&mut backend.lists.lock().unwrap().0));
    }
    // After 1/2, 1, 2, 4, 8, 16 and then every 30 seconds.
    assert!((3..=5).contains(&asked[0]), "{asked:?}");
    assert!((2..=3).contains(&asked[1]), "{asked:?}");
    assert_eq!(asked[2..], [2, 2], "{asked:?}");
    assert_eq!(relay.0.rooms.lock().await.len(), 1);
    *backend.lists.lock().unwrap() = (0, false);
    tokio::time::sleep(Duration::from_secs(31)).await;
    assert!(relay.0.rooms.lock().await.is_empty());
}

#[test]
fn numbers_differ_from_each_other() {
    let drawn: HashSet<_> = (0..8).map(|_| nonce().unwrap()).collect();
    assert!(drawn.len() > 4, "{drawn:?}");
}
