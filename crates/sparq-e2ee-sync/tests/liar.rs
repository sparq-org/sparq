//! A broker that lies: it can hide data, but not change a result.

mod common;

use common::*;
use sparq_e2ee_ng::broker_protocol::{
    BrokerTransport, ErrorCode, OpaqueBlock, PublishEvent, Response, WireLimits,
};
use sparq_e2ee_ng::ids::{BlockId, CommitId, Epoch, LogId, TopicId};
use sparq_e2ee_ng::repo::{FrontierLabel, RepoLimits};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};
use sparq_e2ee_sync::{
    Client, Connection, ConnectionLimits, Error, MemoryStore, Settings, Store, SyncReport,
};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

/// Passes on what `lie` makes of each answer.
struct Lying<T, F> {
    link: T,
    lie: F,
}

impl<T: BrokerTransport, F: FnMut(&mut Response)> BrokerTransport for Lying<T, F> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.link.send(frame)
    }

    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        let Some(frame) = self.link.recv()? else {
            return Ok(None);
        };
        let limits = WireLimits::default().parser_limits();
        let (id, mut response) = Response::decode(&frame, limits).unwrap();
        (self.lie)(&mut response);
        Ok(Some(response.encode(id)))
    }
}

fn sync_with<S: Store>(
    client: &mut Client<S>,
    broker: &SharedBroker,
    lie: impl FnMut(&mut Response),
) -> Result<SyncReport, Error> {
    let link = Lying {
        link: link(broker),
        lie,
    };
    let limits = ConnectionLimits {
        max_requests_per_sync: 500,
        ..ConnectionLimits::default()
    };
    client.sync(&mut Connection::open(link, limits)?, NOW)
}

/// Deny that a commit exists.
fn hide(commit: CommitId) -> impl FnMut(&mut Response) {
    move |response| match response {
        Response::SyncResp { events, .. } => events.retain(|e| e.commit != commit),
        Response::Blocks { found, missing, .. } => {
            let (gone, rest) = std::mem::take(found)
                .into_iter()
                .partition(|b| b.commit_id() == commit);
            *found = rest;
            missing.extend(gone.iter().map(OpaqueBlock::id));
        }
        Response::Commits { found, missing, .. } => {
            found.retain(|b| b.commit_id() != commit);
            if !missing.contains(&commit) {
                missing.push(commit);
            }
        }
        _ => {}
    }
}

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

/// Two copies of a store make the same edit. It is one commit with two ids, and
/// later commits can name either.
#[test]
fn a_commit_that_was_sealed_twice_counts_once() {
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
    assert_eq!(rows(&copy).len(), 3);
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
