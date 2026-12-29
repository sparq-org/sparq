//! Two clients that exchange blocks through the broker over bad connections.

mod common;

use common::*;
use proptest::prelude::*;
use sparq_e2ee_ng::broker_protocol::*;
use sparq_e2ee_ng::envelope::open_block;
use sparq_e2ee_ng::ids::*;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::Path;

/// Deterministic choices for the network.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        // xorshift64
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
}

/// Loses, repeats and reorders frames in both directions.
struct Lossy<T> {
    inner: T,
    dice: Dice,
    held: VecDeque<Vec<u8>>,
}

impl<T: BrokerTransport> BrokerTransport for Lossy<T> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        for _ in 0..[0, 1, 1, 2][self.dice.roll(4) as usize] {
            self.inner.send(frame)?;
        }
        Ok(())
    }

    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        while let Some(f) = self.inner.recv()? {
            for _ in 0..[0, 1, 1, 2][self.dice.roll(4) as usize] {
                let at = self.dice.roll(self.held.len() as u64 + 1) as usize;
                self.held.insert(at, f.clone());
            }
        }
        Ok(self.held.pop_front())
    }
}

/// A member that keeps blocks and wants everything the topic has.
struct Member<'a> {
    repo: &'a Repo,
    link: Option<(Box<dyn BrokerTransport>, BrokerClient)>,
    blocks: BTreeMap<BlockId, OpaqueBlock>,
    heads: BTreeSet<CommitId>,
    /// Own commits, announced again on every connection until acknowledged.
    unsent: Vec<OpaqueBlock>,
}

impl<'a> Member<'a> {
    fn new(repo: &'a Repo) -> Self {
        Member {
            repo,
            link: None,
            blocks: BTreeMap::new(),
            heads: BTreeSet::new(),
            unsent: vec![],
        }
    }

    fn write(&mut self, text: &[u8]) {
        let b = self.repo.block(text);
        self.blocks.insert(b.id(), b.clone());
        self.heads.insert(b.commit_id());
        self.unsent.push(b);
    }

    /// Repeat a request until it is answered: every request may be repeated.
    fn ask(&mut self, make: impl Fn(&mut BrokerClient) -> (u64, Vec<u8>)) -> Response {
        for _ in 0..200 {
            let (link, client) = self.link.as_mut().expect("connected");
            let (id, frame) = make(client);
            link.send(&frame).unwrap();
            while let Some(f) = link.recv().unwrap() {
                match client.receive(&f).unwrap() {
                    Incoming::Reply {
                        request_id,
                        response,
                    } if request_id == id => return response,
                    // Announcements are hints: `sync` finds the same commits.
                    Incoming::Event { .. } | Incoming::Stale => {}
                    other => panic!("{other:?}"),
                }
            }
            client.abandon(id);
        }
        panic!("no answer in 200 attempts")
    }

    fn connect(&mut self, w: &World, seed: u64) {
        let inner = w.link().unwrap();
        let link = Lossy {
            inner,
            dice: Dice(seed | 1),
            held: VecDeque::new(),
        };
        self.link = Some((Box::new(link), BrokerClient::new(1 << 24)));
        assert!(matches!(
            self.ask(BrokerClient::hello),
            Response::HelloAck(_)
        ));
        let r = self.repo;
        let open = self.ask(|c| c.open_with_grant(r.grant(), &r.publisher).unwrap());
        assert_eq!(open, Response::Ok);
        let sub = r.subscribe(None);
        assert_eq!(self.ask(|c| c.request(&sub).unwrap()), Response::Ok);
    }

    fn sync(&mut self) {
        let r = self.repo;
        for b in std::mem::take(&mut self.unsent) {
            let say = Request::PublishEvent(r.announce(&b));
            let put = r.put(&[b]);
            assert!(matches!(
                self.ask(|c| c.request(&put).unwrap()),
                Response::Stored { .. }
            ));
            assert!(matches!(
                self.ask(|c| c.request(&say).unwrap()),
                Response::Published { .. }
            ));
        }
        let mut cursor = None;
        loop {
            let req = r.sync(cursor);
            let Response::SyncResp {
                events,
                block_ids,
                cursor: next,
                more,
                ..
            } = self.ask(|c| c.request(&req).unwrap())
            else {
                panic!()
            };
            self.heads.extend(events.iter().map(|e| e.commit));
            let mut want: Vec<BlockId> = block_ids
                .into_iter()
                .filter(|id| !self.blocks.contains_key(id))
                .collect();
            while !want.is_empty() {
                let get = r.get(&want);
                let Response::Blocks {
                    found,
                    missing,
                    deferred,
                } = self.ask(|c| c.request(&get).unwrap())
                else {
                    panic!()
                };
                assert!(missing.is_empty());
                self.blocks.extend(found.into_iter().map(|b| (b.id(), b)));
                want = deferred;
            }
            cursor = Some(next);
            if !more {
                return;
            }
        }
    }

    fn texts(&self) -> BTreeSet<Vec<u8>> {
        let (key, ctx) = (&self.repo.read, self.repo.context());
        let open = |b: &OpaqueBlock| open_block(key, &ctx, &b.envelope().unwrap()).unwrap();
        self.blocks.values().map(open).collect()
    }
}

/// Both write, disconnect, meet a restarted broker, and end up with the same.
fn converge(seed: u64, ours: u8, theirs: u8, journal: Option<&Path>) {
    // Small pages, so that paging is part of the test.
    let mut cfg = BrokerConfig::default();
    cfg.limits.max_ids_per_request = 4;
    cfg.limits.max_requests_per_window = 1 << 20;
    let start = || match journal {
        Some(path) => World::with(Broker::open(cfg.clone(), path).unwrap()),
        None => World::new(cfg.clone()),
    };
    let r = Repo::new();
    let (mut a, mut b) = (Member::new(&r), Member::new(&r));
    let w = start();
    a.connect(&w, seed.wrapping_mul(3));
    b.connect(&w, seed.wrapping_mul(5));
    for i in 0..ours {
        a.write(&[b'a', i]);
    }
    a.sync();
    b.sync();
    assert_eq!(b.texts(), a.texts());
    for i in 0..theirs {
        b.write(&[b'b', i]);
    }
    b.sync();
    // `a` is away while the broker restarts.
    (a.link, b.link) = (None, None);
    drop(w);
    let w = start();
    a.connect(&w, seed.wrapping_mul(7));
    a.write(b"offline");
    if journal.is_none() {
        // The broker forgot everything; the members still have it.
        b.connect(&w, seed.wrapping_mul(11));
        b.unsent = b.blocks.values().cloned().collect();
        b.sync();
    }
    a.sync();
    b.connect(&w, seed.wrapping_mul(13));
    b.sync();
    assert_eq!(a.texts(), b.texts());
    assert_eq!(a.texts().len(), usize::from(ours) + usize::from(theirs) + 1);
    assert_eq!(a.heads, b.heads);
    assert_eq!(a.heads.len(), a.blocks.len());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(6))]

    #[test]
    fn members_converge_over_lossy_links(seed in 1u64.., ours in 0u8..9, theirs in 0u8..9) {
        converge(seed, ours, theirs, None);
    }

    #[test]
    fn members_converge_when_the_broker_restarts_from_its_journal(
        seed in 1u64.., ours in 0u8..9, theirs in 0u8..9,
    ) {
        let dir = tempfile::tempdir().unwrap();
        converge(seed, ours, theirs, Some(&dir.path().join("j")));
    }
}
