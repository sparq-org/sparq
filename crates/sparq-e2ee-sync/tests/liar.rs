//! A broker that lies: it can hide data, but not change a result.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::{
    BrokerTransport, ErrorCode, OpaqueBlock, PublishEvent, Response, WireLimits,
};
use sparq_e2ee_ng::envelope::{BlockContext, ObjectKind};
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::{BlockId, CommitId, Epoch, LogId, ObjectId, Secret32, TopicId};
use sparq_e2ee_ng::object::seal_object;
use sparq_e2ee_ng::repo::{FrontierLabel, Inbox, RepoLimits};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};
use sparq_e2ee_sync::{
    Branch, Client, Connection, ConnectionLimits, Error, MemoryStore, Settings, Store, SyncReport,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// A writer that remembers what the dataset was at every frontier.
struct Honest {
    client: Client<MemoryStore>,
    states: BTreeMap<String, Vec<String>>,
}

fn name(label: Option<&FrontierLabel>) -> String {
    format!("{:?}", label.map(|l| (l.epoch, &l.frontier)))
}

impl Honest {
    fn new(world: &World) -> Self {
        let client = world.client(0);
        let states = BTreeMap::from([(name(client.frontier()), rows(&client))]);
        Honest { client, states }
    }

    fn edit(&mut self, i: u64) -> CommitId {
        let id = self
            .client
            .edit([quad(i, i)], [quad(i.wrapping_sub(3), i.wrapping_sub(3))]);
        let state = (name(self.client.frontier()), rows(&self.client));
        self.states.extend([state]);
        id.unwrap().unwrap()
    }

    fn check(&self, other: &Client<MemoryStore>) {
        let state = self.states.get(&name(other.frontier()));
        assert_eq!(state, Some(&rows(other)), "a state that never was");
    }
}

/// Lies at random about everything that it can lie about.
struct Liar {
    rng: Rng,
    key: SecretSigningKey,
    topic: TopicId,
    events: Vec<PublishEvent>,
    ids: Vec<BlockId>,
    blocks: Vec<OpaqueBlock>,
}

impl Liar {
    fn change<T: Clone>(rng: &mut Rng, list: &mut Vec<T>, seen: &mut Vec<T>, made_up: T) {
        seen.extend(list.iter().cloned());
        if rng.percent(20) {
            list.retain(|_| rng.percent(60));
        }
        if rng.percent(20) && !seen.is_empty() {
            list.push(seen[rng.below(seen.len() as u64) as usize].clone());
        }
        if rng.percent(20) {
            list.push(made_up);
        }
        for i in 1..list.len() {
            if rng.percent(20) {
                list.swap(i, rng.below(i as u64) as usize);
            }
        }
    }

    /// Withhold blocks, or send others or altered ones instead.
    fn blocks<Id>(
        &mut self,
        found: &mut Vec<OpaqueBlock>,
        id: impl Fn(&OpaqueBlock) -> Id,
    ) -> Vec<Id> {
        self.blocks.extend(found.iter().cloned());
        let mut missing = Vec::new();
        found.retain_mut(|block| {
            match self.rng.below(12) {
                0 => {
                    missing.push(id(block));
                    return false;
                }
                1 => {
                    let mut bytes = block.bytes().to_vec();
                    let at = bytes.len() - 1 - self.rng.below(64) as usize;
                    bytes[at] ^= 1;
                    let limits = WireLimits::default().parser_limits();
                    if let Ok(altered) = OpaqueBlock::from_bytes(&bytes, limits) {
                        *block = altered;
                    }
                }
                // This one, the client's end of the protocol notices.
                2 if self.rng.percent(10) => {
                    *block = self.blocks[self.rng.below(self.blocks.len() as u64) as usize].clone();
                }
                _ => {}
            }
            true
        });
        missing
    }

    fn lie(&mut self, response: &mut Response) {
        if !matches!(response, Response::HelloAck(_)) && self.rng.percent(3) {
            let codes = [
                ErrorCode::NotFound,
                ErrorCode::Retired,
                ErrorCode::RateLimited,
                ErrorCode::NotAdmitted,
            ];
            *response = Response::Error(codes[self.rng.below(4) as usize]);
        }
        match response {
            Response::SyncResp {
                events,
                block_ids,
                more,
                retired_by,
                ..
            } => {
                let (commit, block) = (CommitId::random(), BlockId::random());
                let made_up = PublishEvent::sign(&self.key, self.topic, Epoch::ZERO, commit, block);
                Self::change(&mut self.rng, events, &mut self.events, made_up);
                Self::change(&mut self.rng, block_ids, &mut self.ids, block);
                *more ^= self.rng.percent(5);
                if self.rng.percent(10) {
                    *retired_by = Some(commit);
                }
            }
            Response::Blocks { found, missing, .. } => {
                missing.extend(self.blocks(found, OpaqueBlock::id));
            }
            Response::Commits { found, missing, .. } => {
                missing.extend(self.blocks(found, OpaqueBlock::commit_id));
            }
            _ => {}
        }
    }
}

#[test]
fn whatever_the_broker_says_every_state_is_one_that_was() {
    let mut behind = 0;
    for seed in 0..20 {
        let world = World::new(2);
        let broker = broker();
        let mut honest = Honest::new(&world);
        let mut reader = world.client(1);
        let mut liar = Liar {
            rng: Rng::new(seed),
            key: SecretSigningKey::generate(),
            topic: world.topic(0),
            events: Vec::new(),
            ids: Vec::new(),
            blocks: Vec::new(),
        };
        for i in 0..12 {
            honest.edit(3 + i);
            sync(&mut honest.client, &broker);
            // Errors are fine here, since what the client has is not.
            let _ = sync_with(&mut reader, &broker, |response| liar.lie(response));
            honest.check(&reader);
            behind += u32::from(reader.frontier() != honest.client.frontier());
        }
        // Nothing of it sticks.
        let report = sync(&mut reader, &broker);
        assert!(
            report.complete && report.gaps.is_empty(),
            "seed {seed}: {report:?}"
        );
        assert_eq!(rows(&reader), rows(&honest.client), "seed {seed}");
        assert_eq!(reader.frontier(), honest.client.frontier());
    }
    assert!(behind > 0, "the broker did not lie");
}

#[test]
fn a_withheld_commit_is_reported_when_a_later_one_builds_on_it() {
    let world = World::new(2);
    let broker = broker();
    let mut honest = Honest::new(&world);
    let mut reader = world.client(1);
    honest.edit(3);
    let hidden = honest.edit(4);
    honest.edit(5);
    sync(&mut honest.client, &broker);

    let report = sync_with(&mut reader, &broker, hide(hidden)).unwrap();
    assert!(report.gaps.missing.contains(&hidden), "{report:?}");
    assert_eq!(report.accepted.len(), 1);
    honest.check(&reader);
    let answer = reader.query("ASK {}", &unlimited()).unwrap();
    assert!(answer.gaps.missing.contains(&hidden));

    // A commit that no other names yet is reported once its announcement is known.
    let newest = honest.edit(6);
    sync(&mut honest.client, &broker);
    let hide = |response: &mut Response| match response {
        Response::Blocks { found, missing, .. } => {
            missing.extend(found.drain(..).map(|b| b.id()));
        }
        Response::Commits { found, missing, .. } => {
            missing.extend(found.drain(..).map(|b| b.commit_id()));
        }
        _ => {}
    };
    let report = sync_with(&mut reader, &broker, hide).unwrap();
    assert!(report.gaps.missing.contains(&newest), "{report:?}");

    assert!(sync(&mut reader, &broker).gaps.is_empty());
    assert_eq!(rows(&reader), rows(&honest.client));
}

/// Only a transition signed by the admin ends an epoch. The broker's word stops
/// edits, which it could refuse anyway, and only while it says so.
#[test]
fn a_false_retirement_stops_edits_and_nothing_else() {
    let world = World::new(2);
    let broker = broker();
    let mut client = world.client(0);
    let mine = insert(&mut client, 1, 1);
    let retire = |response: &mut Response| {
        if let Response::SyncResp { retired_by, .. } = response {
            *retired_by = Some(CommitId::random());
        }
    };
    let report = sync_with(&mut client, &broker, retire).unwrap();
    assert!(report.gaps.epoch_closed);
    assert!(report.published.is_empty());
    assert!(matches!(
        client.edit([quad(2, 2)], []),
        Err(Error::EpochClosed)
    ));
    assert_eq!(rows(&client).len(), 1);
    assert_eq!(client.unpublished().len(), 1);

    let report = sync(&mut client, &broker);
    assert!(report.gaps.is_empty() && report.published.contains(&mine));
    insert(&mut client, 2, 2);
}

/// Announcements by strangers cost a request each, and nothing after that.
#[test]
fn what_only_the_broker_says_exists_is_not_missing() {
    let world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    let mut b = world.client(1);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let (stranger, topic) = (SecretSigningKey::generate(), world.topic(0));
    let invent = |response: &mut Response| {
        if let Response::SyncResp { events, .. } = response {
            let (commit, block) = (CommitId::random(), BlockId::random());
            events.push(PublishEvent::sign(
                &stranger,
                topic,
                Epoch::ZERO,
                commit,
                block,
            ));
        }
    };
    let report = sync_with(&mut b, &broker, invent).unwrap();
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&a), rows(&b));
}

/// With next to no memory for what cannot be used yet, a client asks again.
#[test]
fn small_buffers_only_cost_requests() {
    let world = World::new(3);
    let broker = broker();
    let (mut a, mut b) = (world.client(0), world.client(1));
    for i in 0..30 {
        insert(&mut a, i, i);
        insert(&mut b, 100 + i, i);
        if i % 7 == 0 {
            sync(&mut a, &broker);
            sync(&mut b, &broker);
        }
    }
    sync(&mut a, &broker);
    sync(&mut b, &broker);
    sync(&mut a, &broker);
    let settings = Settings {
        max_inbox_bytes: 32 << 10,
        repo: RepoLimits {
            max_quarantined: 2,
            ..RepoLimits::default()
        },
        ..Settings::default()
    };
    let access = [world.reader(0)];
    let store = MemoryStore::default();
    let mut c = Client::open(store, world.branch(), &access, settings).unwrap();
    // The worst order: children first.
    let turn = |response: &mut Response| {
        if let Response::SyncResp {
            events, block_ids, ..
        } = response
        {
            events.reverse();
            block_ids.reverse();
        }
        if let Response::Blocks { found, .. } = response {
            found.reverse();
        }
    };
    let report = sync_with(&mut c, &broker, turn).unwrap();
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&c), rows(&a));
}

#[test]
fn a_topic_that_somebody_else_took_is_reported() {
    let world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    let mine = insert(&mut a, 1, 1);
    // Whoever knows a topic that is not in use can be the first there.
    let other = World::new(1);
    let thief = SecretSigningKey::generate();
    let validity = world.publisher(0, 0).capability.grant.validity;
    let grant = sparq_e2ee_ng::broker_protocol::AdmissionGrant::sign(
        &other.admin,
        world.topic(0),
        Epoch::ZERO,
        Some(&thief.public()),
        validity,
    )
    .unwrap();
    let mut client = sparq_e2ee_ng::broker_protocol::BrokerClient::new(1 << 24);
    let mut stolen = link(&broker);
    let (_, hello) = client.hello();
    stolen.send(&hello).unwrap();
    client.receive(&stolen.recv().unwrap().unwrap()).unwrap();
    let (_, open) = client.open_with_grant(grant, &thief).unwrap();
    stolen.send(&open).unwrap();
    client.receive(&stolen.recv().unwrap().unwrap()).unwrap();

    let report = sync(&mut a, &broker);
    assert!(!report.complete && report.published.is_empty());
    assert!(report.refused.contains_key(&Epoch::ZERO), "{report:?}");
    assert!(a.unpublished().contains(&mine));
    assert_eq!(rows(&a).len(), 1);
}

#[test]
fn a_client_goes_on_after_a_pause() {
    static CLOCK: Mutex<u64> = Mutex::new(NOW);
    let world = World::new(2);
    let mut config = BrokerConfig::default();
    config.limits.max_requests_per_window = 20;
    let broker = Arc::new(Mutex::new(Broker::new(config).unwrap()));
    let now = (|| *CLOCK.lock().unwrap()) as fn() -> u64;
    let connect = |requests| {
        let link = MemoryTransport::connect(broker.clone(), now).unwrap();
        let limits = ConnectionLimits {
            max_requests_per_sync: requests,
            ..ConnectionLimits::default()
        };
        Connection::open(link, limits).unwrap()
    };
    let mut a = world.client(0);
    for i in 0..40 {
        insert(&mut a, i, i);
    }
    // The broker's limit.
    let mut connection = connect(1000);
    let mut calls = 0;
    loop {
        let report = a.sync(&mut connection, NOW).unwrap();
        calls += 1;
        if report.complete {
            break;
        }
        assert_eq!(report.refused[&Epoch::ZERO], ErrorCode::RateLimited);
        *CLOCK.lock().unwrap() += config_window();
        assert!(calls < 50);
    }
    assert!(calls > 1 && a.unpublished().is_empty());

    // The client's own.
    let mut b = world.client(1);
    let mut connection = connect(7);
    let mut calls = 0;
    while !b.sync(&mut connection, NOW).unwrap().complete {
        calls += 1;
        *CLOCK.lock().unwrap() += config_window();
        assert!(calls < 50);
    }
    assert_eq!(rows(&a), rows(&b));
}

fn config_window() -> u64 {
    WireLimits::default().rate_window_secs
}

#[test]
fn access_ends_with_its_validity() {
    let world = World::new(1);
    let broker = broker();
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    let late = world.publisher(0, 0).capability.grant.validity.not_after + 1;
    let report = a.sync(&mut connect(&broker), late).unwrap();
    assert!(!report.complete && report.published.is_empty());
    assert_eq!(report.refused[&Epoch::ZERO], ErrorCode::NotAdmitted);
    // What is here stays readable, since nobody can take that back.
    assert_eq!(rows(&a).len(), 1);
}

/// The parent is known by its digest, which is enough to ask for it.
#[test]
fn a_commit_that_is_not_listed_is_asked_for() {
    let world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    let hidden = insert(&mut a, 1, 1);
    let newest = insert(&mut a, 2, 2);
    sync(&mut a, &broker);
    let mut b = world.client(1);
    let hide = |response: &mut Response| {
        if let Response::SyncResp {
            events, block_ids, ..
        } = response
        {
            assert!(events.iter().any(|e| e.commit == hidden));
            events.retain(|e| e.commit == newest);
            block_ids.clear();
        }
    };
    let report = sync_with(&mut b, &broker, hide).unwrap();
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&b), rows(&a));
}

/// A broker that forgets a topic starts another log for it.
#[test]
fn a_topic_is_filled_again_when_its_log_is_new() {
    let world = World::new(1);
    let broker = broker();
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    let (new_log, uploads) = (Cell::new(None), Cell::new(0));
    let link = Lying {
        link: link(&broker),
        lie: |response: &mut Response| match (response, new_log.get()) {
            (Response::Stored { .. }, _) => uploads.set(uploads.get() + 1),
            (
                Response::SyncResp {
                    events,
                    block_ids,
                    cursor,
                    ..
                },
                Some(log),
            ) => {
                cursor.log = log;
                events.clear();
                block_ids.clear();
            }
            _ => {}
        },
    };
    let mut connection = Connection::open(link, ConnectionLimits::default()).unwrap();
    for (log, uploaded) in [(None, 1), (None, 1), (Some(LogId::random()), 2)] {
        new_log.set(log);
        assert!(a.sync(&mut connection, NOW).unwrap().complete);
        assert_eq!(uploads.get(), uploaded);
    }
}

/// Two copies of a store make the same edit. That is one change in two commits, and
/// it is applied once.
#[test]
fn an_edit_that_two_copies_make_counts_once() {
    let world = World::new(3);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.open(disk.clone(), 0);
    let first = insert(&mut a, 1, 1);
    let mut copy = world.open(disk.copy(), 0);
    assert_ne!(insert(&mut a, 2, 2), insert(&mut copy, 2, 2));
    insert(&mut copy, 3, 3);
    let disks = [Disk::default(), Disk::default()];
    let [mut b, mut c] = [1, 2].map(|i: usize| world.open(disks[i - 1].clone(), i));
    sync(&mut a, &broker);
    sync(&mut b, &broker);
    // Now each of the two has a child.
    insert(&mut b, 4, 4);
    sync(&mut b, &broker);
    sync(&mut copy, &broker);
    sync(&mut b, &broker);
    // Here, the first commit comes last.
    sync_with(&mut c, &broker, hide(first)).unwrap();
    assert!(rows(&c).is_empty());
    sync(&mut c, &broker);
    assert_eq!(rows(&copy).len(), 4);
    for client in [&b, &c] {
        assert_eq!(rows(client), rows(&copy));
    }
    // It is all there after a restart as well.
    drop((b, c));
    for (i, disk) in disks.into_iter().enumerate() {
        let client = world.open(disk, i + 1);
        assert_eq!(rows(&client), rows(&copy));
        assert!(client.gaps().is_empty(), "{:?}", client.gaps());
    }
}

#[test]
fn a_broker_keeps_what_a_member_published() {
    let world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let later = NOW + BrokerConfig::default().unpinned_ttl_secs + 1;
    broker.lock().unwrap().collect_garbage(later).unwrap();
    let mut b = world.client(1);
    sync(&mut b, &broker);
    assert_eq!(rows(&b).len(), 1);
}

/// Fills a client with announcements that a stranger signed, and then hangs up or tells
/// the truth.
fn flood(topic: TopicId, epoch: Epoch, hang_up: bool) -> impl FnMut(&mut Response) {
    let stranger = SecretSigningKey::generate();
    let page = 1 << 10;
    let mut left = 1 << 16;
    move |response| match response {
        Response::SyncResp { .. } if left == 0 && hang_up => {
            *response = Response::Error(ErrorCode::Protocol);
        }
        Response::SyncResp { .. } if left == 0 => {}
        Response::SyncResp {
            events,
            block_ids,
            more,
            cursor,
            ..
        } => {
            left -= page;
            block_ids.clear();
            let invent = |_| {
                let (commit, block) = (CommitId::random(), BlockId::random());
                PublishEvent::sign(&stranger, topic, epoch, commit, block)
            };
            *events = (0..page).map(invent).collect();
            (*more, cursor.seq) = (true, 64 - (left / page) as u64);
        }
        _ => {}
    }
}

#[test]
fn a_flood_of_invented_announcements_hides_nothing_from_an_honest_broker() {
    let mut world = World::new(3);
    let broker = broker();
    let mut a = world.client(0);
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let mut member = world.client(1);
    let lie = flood(world.topic(0), Epoch(0), true);
    assert!(!sync_with(&mut member, &broker, lie).unwrap().complete);
    let report = sync(&mut member, &broker);
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&member), rows(&a));

    let keys = world.add_epoch(1);
    let policy = HistoryPolicy::HistoryRekeyed;
    world.begin(&mut a, keys, &[0, 2], policy).unwrap();
    sync(&mut a, &broker);
    let (access, store) = ([world.publisher(keys, 2)], MemoryStore::default());
    let branch = Branch {
        first: None,
        ..world.branch()
    };
    let mut joiner = Client::open(store, branch, &access, Settings::default()).unwrap();
    let lie = flood(world.topic(keys), Epoch(1), true);
    assert!(!sync_with(&mut joiner, &broker, lie).unwrap().complete);
    let report = sync(&mut joiner, &broker);
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&joiner), rows(&a));
}

/// Without room for what a broker announces a client says so, and looks at it again.
#[test]
fn an_announcement_that_finds_no_room_is_not_passed_over() {
    let world = World::new(2);
    let broker = broker();
    let (mut a, mut b) = (world.client(0), world.client(1));
    // More log entries than the flood claims to be.
    for i in 0..40 {
        insert(&mut a, i, i);
    }
    sync(&mut a, &broker);
    let (link, lie) = (link(&broker), flood(world.topic(0), Epoch(0), false));
    let mut connection =
        Connection::open(Lying { link, lie }, ConnectionLimits::default()).unwrap();
    let report = b.sync(&mut connection, NOW).unwrap();
    assert!(!report.complete, "{report:?}");
    let report = b.sync(&mut connection, NOW).unwrap();
    assert!(report.complete && report.gaps.is_empty(), "{report:?}");
    assert_eq!(rows(&b), rows(&a));
}

/// A commit of which the broker withholds a block holds up nothing else.
#[test]
fn a_commit_that_never_completes_is_reported_and_holds_up_nothing_else() {
    let world = World::new(3);
    let broker = broker();
    let (mut a, mut b) = (world.client(0), world.client(1));
    // Large enough for several blocks.
    let large = a.edit((0..2000).map(|i| quad(i, i)), []).unwrap().unwrap();
    sync(&mut a, &broker);
    let mut blocks = Vec::new();
    sync_with(&mut world.client(2), &broker, collect(&mut blocks)).unwrap();
    let withheld = blocks.iter().max_by_key(|b| b.bytes().len()).unwrap().id();

    // These do not build on it.
    for i in 0..30 {
        insert(&mut b, 5000 + i, i);
    }
    sync(&mut b, &broker);
    let settings = Settings {
        max_inbox_bytes: 1 << 20,
        ..Settings::default()
    };
    let (access, store) = ([world.reader(0)], MemoryStore::default());
    let mut c = Client::open(store, world.branch(), &access, settings).unwrap();
    let mut refusals = 0;
    let mut withhold = |response: &mut Response| {
        if let Response::Blocks { found, missing, .. } = response {
            let before = found.len();
            found.retain(|b| b.id() != withheld);
            if found.len() < before {
                missing.push(withheld);
                refusals += 1;
            }
        }
    };
    for _ in 0..2 {
        let report = sync_with(&mut c, &broker, &mut withhold).unwrap();
        assert_eq!(rows(&c).len(), 30);
        assert_eq!(report.gaps.missing, BTreeSet::from([large]));
    }
    assert!((2..12).contains(&refusals), "{refusals}");
    assert!(sync(&mut c, &broker).gaps.is_empty());
    assert_eq!(rows(&c).len(), 2030);
}

/// The same while a new member fetches the snapshot it starts from, with little room.
#[test]
fn a_commit_that_never_completes_does_not_push_out_the_snapshot() {
    let mut world = World::new(3);
    let broker = broker();
    let mut a = world.client(0);
    a.edit((0..2000).map(|i| quad(i, i)), []).unwrap();
    sync(&mut a, &broker);
    let keys = world.add_epoch(1);
    let policy = HistoryPolicy::HistoryRekeyed;
    world.begin(&mut a, keys, &[0, 1, 2], policy).unwrap();
    sync(&mut a, &broker);
    let join = |member, max_inbox_bytes| {
        let branch = Branch {
            first: None,
            ..world.branch()
        };
        let settings = Settings {
            max_inbox_bytes,
            ..Settings::default()
        };
        let (access, store) = ([world.publisher(keys, member)], MemoryStore::default());
        Client::open(store, branch, &access, settings).unwrap()
    };

    let (mut b, mut snapshot, mut later) = (join(1, 1 << 27), Vec::new(), Vec::new());
    sync_with(&mut b, &broker, collect(&mut snapshot)).unwrap();
    let edit = a.edit((5000..6500).map(|i| quad(i, i)), []);
    let large = edit.unwrap().unwrap();
    sync(&mut a, &broker);
    sync_with(&mut b, &broker, collect(&mut later)).unwrap();
    // The snapshot finds room, but not beside most of the edit.
    let room = snapshot.iter().map(|b| b.bytes().len()).sum::<usize>() * 3 / 2;

    let known: BTreeSet<BlockId> = snapshot.iter().map(OpaqueBlock::id).collect();
    let new = later.iter().filter(|b| !known.contains(&b.id()));
    let withheld = new.max_by_key(|b| b.bytes().len()).unwrap().id();
    let withhold = |response: &mut Response| {
        if let Response::Blocks { found, missing, .. } = response {
            let before = found.len();
            found.retain(|b| b.id() != withheld);
            missing.extend((found.len() < before).then_some(withheld));
        }
    };
    let mut c = join(2, room);
    let report = sync_with(&mut c, &broker, withhold).unwrap();
    assert_eq!(rows(&c).len(), 2000);
    assert_eq!(report.gaps.missing, BTreeSet::from([large]));
}

/// Commits that found no room to wait for a parent are missing, too.
#[test]
fn commits_without_room_are_reported() {
    let world = World::new(2);
    let broker = broker();
    let mut a = world.client(0);
    let commits: Vec<CommitId> = (0..6).map(|i| insert(&mut a, i, i)).collect();
    sync(&mut a, &broker);
    let settings = Settings {
        repo: RepoLimits {
            max_quarantined: 2,
            ..RepoLimits::default()
        },
        ..Settings::default()
    };
    let (access, store) = ([world.reader(0)], MemoryStore::default());
    let mut b = Client::open(store, world.branch(), &access, settings).unwrap();
    let report = sync_with(&mut b, &broker, hide(commits[0])).unwrap();
    // The two that wait are here.
    assert_eq!(report.gaps.missing.len(), 4, "{report:?}");
    assert!(report.gaps.missing.contains(&commits[0]));
    assert!(sync(&mut b, &broker).gaps.is_empty());
    assert_eq!(rows(&b), rows(&a));
}

/// Collects the blocks that a broker serves.
fn collect(blocks: &mut Vec<OpaqueBlock>) -> impl FnMut(&mut Response) + '_ {
    |response| {
        if let Response::Blocks { found, .. } = response {
            blocks.extend(found.iter().cloned());
        }
    }
}

/// Has a broker offer copies of a commit that somebody who can read it sealed again.
fn sync_with_copies<S: Store>(
    client: &mut Client<S>,
    broker: &SharedBroker,
    world: &World,
    (keys, epoch): (usize, Epoch),
    id: CommitId,
    blocks: &[OpaqueBlock],
) -> SyncReport {
    let (k_read, trust) = (Secret32(world.k_read(keys)), world.trust);
    let context = BlockContext {
        repo: trust.repo,
        branch: trust.branch,
        epoch,
        kind: ObjectKind::Commit,
    };
    let mut inbox = Inbox::new(trust.repo, trust.branch, 1 << 26);
    inbox.add_read_secret(epoch, k_read.clone());
    inbox.want(id);
    for block in blocks {
        inbox.add_block(block.bytes()).unwrap();
    }
    let (_, opened) = inbox.take_ready().remove(0);
    let commit = opened.commit().unwrap().encode();
    let copies: Vec<OpaqueBlock> = (0..50)
        .flat_map(|_| {
            seal_object(&k_read, &context, &ObjectId::random(), &commit)
                .unwrap()
                .blocks
        })
        .map(|block| OpaqueBlock::from_envelope(&block).unwrap())
        .collect();
    let stranger = SecretSigningKey::generate();
    let topic = world.topic(keys);
    let mut served = 0;
    let offer = |response: &mut Response| match response {
        Response::SyncResp { events, .. } if events.iter().any(|e| e.topic == topic) => events
            .extend(copies.iter().map(|root| {
                let (commit, block) = (root.commit_id(), root.id());
                PublishEvent::sign(&stranger, topic, epoch, commit, block)
            })),
        Response::Commits { found, missing, .. } => {
            let copy = |id: &CommitId| copies.iter().find(|b| b.commit_id() == *id);
            found.extend(missing.iter().filter_map(copy).cloned());
            missing.retain(|id| copy(id).is_none());
            served += found.len();
        }
        Response::Blocks { found, missing, .. } => {
            let copy = |id: &BlockId| copies.iter().find(|b| b.id() == *id);
            found.extend(missing.iter().filter_map(copy).cloned());
            missing.retain(|id| copy(id).is_none());
        }
        _ => {}
    };
    let report = sync_with(client, broker, offer).unwrap();
    assert!(served >= 50, "{served}");
    report
}

/// Whoever can read a commit can seal it again. A client stores such a copy only if a
/// commit builds on it, so nobody can fill its disk that way.
#[test]
fn copies_of_a_commit_are_not_stored() {
    let world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let mut a = world.client(0);
    let id = insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    let mut b = world.open(disk.clone(), 1);
    let mut blocks = Vec::new();
    sync_with(&mut b, &broker, collect(&mut blocks)).unwrap();
    let records = disk.names();
    let report = sync_with_copies(&mut b, &broker, &world, (0, Epoch(0)), id, &blocks);
    assert!(report.gaps.is_empty(), "{report:?}");
    assert_eq!(disk.names(), records);
    assert_eq!(rows(&b).len(), 1);
}

/// A member that began at a later epoch cannot place a transition that lost, so it does
/// not recognise the copies as such.
#[test]
fn copies_of_a_losing_transition_are_not_stored() {
    let mut world = World::new(2);
    let (broker, disk) = (broker(), Disk::default());
    let (mut a, mut twin) = (world.client(0), world.client(0));
    insert(&mut a, 1, 1);
    sync(&mut a, &broker);
    sync(&mut twin, &broker);
    let keys = [world.add_epoch(1), world.add_epoch(1)];
    let policy = HistoryPolicy::HistoryRekeyed;
    let one = world.begin(&mut a, keys[0], &[0, 1], policy).unwrap();
    world.begin(&mut twin, keys[1], &[0, 1], policy).unwrap();
    sync(&mut a, &broker);
    sync(&mut twin, &broker);

    let access = keys.map(|keys| world.publisher(keys, 1));
    let branch = Branch {
        first: None,
        ..world.branch()
    };
    let mut b = Client::open(disk.clone(), branch, &access, Settings::default()).unwrap();
    let mut blocks = Vec::new();
    sync_with(&mut b, &broker, collect(&mut blocks)).unwrap();
    let lost = b.conflicting_transitions().into_iter().next().unwrap();
    let keys = keys[usize::from(lost != one)];
    let records = disk.names();
    sync_with_copies(&mut b, &broker, &world, (keys, Epoch(1)), lost, &blocks);
    assert_eq!(disk.names(), records);
}
