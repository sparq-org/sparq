//! A repository with its keys, and peers that talk to a broker in memory.

#![allow(dead_code)] // each test binary uses a part

pub mod net;

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sparq_e2ee_ng::broker_protocol::*;
use sparq_e2ee_ng::capability::Validity;
use sparq_e2ee_ng::envelope::{seal_block_random, BlockContext, ObjectKind};
use sparq_e2ee_ng::ids::*;
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};

pub const START: u64 = 1_000_000;
pub const ALWAYS: Validity = Validity {
    not_before: 0,
    not_after: u64::MAX,
};

/// The secrets and names that members of one branch share. The broker is never
/// given `repo`, `branch` or `read`.
pub struct Repo {
    pub admin: SecretSigningKey,
    pub publisher: SecretSigningKey,
    pub repo: RepoId,
    pub branch: BranchId,
    pub read: Secret32,
    pub topic: TopicId,
    pub epoch: Epoch,
}

impl Repo {
    pub fn new() -> Self {
        Repo {
            admin: SecretSigningKey::generate(),
            publisher: SecretSigningKey::generate(),
            repo: RepoId::random(),
            branch: BranchId::random(),
            read: Secret32::random(),
            topic: TopicId::random(),
            epoch: Epoch(3),
        }
    }

    pub fn grant_for(&self, key: &SecretSigningKey, validity: Validity) -> AdmissionGrant {
        let key = key.public();
        AdmissionGrant::sign(&self.admin, self.topic, self.epoch, Some(&key), validity).unwrap()
    }

    pub fn grant(&self) -> AdmissionGrant {
        self.grant_for(&self.publisher, ALWAYS)
    }

    pub fn admin_grant(&self) -> AdmissionGrant {
        AdmissionGrant::sign(&self.admin, self.topic, self.epoch, None, ALWAYS).unwrap()
    }

    pub fn context(&self) -> BlockContext {
        BlockContext {
            repo: self.repo,
            branch: self.branch,
            epoch: self.epoch,
            kind: ObjectKind::Operation,
        }
    }

    pub fn block(&self, plaintext: &[u8]) -> OpaqueBlock {
        let ctx = self.context();
        let object = ObjectId::random();
        let env = seal_block_random(&self.read, &ctx, &object, 0, 1, plaintext).unwrap();
        OpaqueBlock::from_envelope(&env).unwrap()
    }

    pub fn announce(&self, root: &OpaqueBlock) -> PublishEvent {
        let (commit, id) = (root.commit_id(), root.id());
        PublishEvent::sign(&self.publisher, self.topic, self.epoch, commit, id)
    }

    pub fn open(&self) -> Request {
        Request::OpenRepo {
            topic: self.topic,
            epoch: self.epoch,
            auth: None,
        }
    }
    pub fn put(&self, blocks: &[OpaqueBlock]) -> Request {
        Request::BlocksPut {
            topic: self.topic,
            blocks: blocks.to_vec(),
        }
    }
    pub fn get(&self, ids: &[BlockId]) -> Request {
        Request::BlocksGet {
            topic: self.topic,
            ids: ids.to_vec(),
        }
    }
    pub fn sync(&self, after: Option<Cursor>) -> Request {
        Request::TopicSyncReq {
            topic: self.topic,
            after,
        }
    }
    pub fn subscribe(&self, after: Option<Cursor>) -> Request {
        Request::TopicSub {
            topic: self.topic,
            after,
        }
    }
    pub fn pin(&self, pinned: bool) -> Request {
        Request::PinRepo {
            topic: self.topic,
            pinned,
        }
    }
    pub fn status(&self) -> Request {
        Request::RepoPinStatus { topic: self.topic }
    }

    /// The next epoch, with fresh topic and publisher, and the broker's advance.
    pub fn next_epoch(&self, release_old: bool) -> (Repo, EpochAdvance) {
        let next = Repo {
            admin: SecretSigningKey::from_seed(self.admin.to_seed()),
            publisher: SecretSigningKey::generate(),
            repo: self.repo,
            branch: self.branch,
            read: Secret32::random(),
            topic: TopicId::random(),
            epoch: self.epoch.next(),
        };
        let (old, new) = ((self.topic, self.epoch), (next.topic, next.epoch));
        let commit = CommitId::random();
        let a = EpochAdvance::sign(&self.admin, old, new, commit, release_old).unwrap();
        (next, a)
    }
}

/// A broker and the clock it is told.
#[derive(Clone)]
pub struct World {
    pub broker: Arc<Mutex<Broker>>,
    pub clock: Arc<AtomicU64>,
}

impl World {
    pub fn new(cfg: BrokerConfig) -> Self {
        World::with(Broker::new(cfg).unwrap())
    }
    pub fn with(broker: Broker) -> Self {
        World {
            broker: Arc::new(Mutex::new(broker)),
            clock: Arc::new(AtomicU64::new(START)),
        }
    }
    pub fn wait(&self, secs: u64) {
        self.clock.fetch_add(secs, Ordering::Relaxed);
    }
    pub fn now(&self) -> u64 {
        self.clock.load(Ordering::Relaxed)
    }
    pub fn link(&self) -> io::Result<MemoryTransport<impl FnMut() -> u64>> {
        let clock = Arc::clone(&self.clock);
        MemoryTransport::connect(Arc::clone(&self.broker), move || {
            clock.load(Ordering::Relaxed)
        })
    }
    /// A negotiated connection.
    pub fn peer(&self) -> Peer {
        Peer::new(Box::new(self.link().unwrap()))
    }
    pub fn publisher(&self, r: &Repo) -> Peer {
        let mut p = self.peer();
        p.open(r.grant(), &r.publisher).unwrap();
        p
    }
    pub fn reader(&self, r: &Repo) -> Peer {
        let mut p = self.peer();
        p.ok(r.open());
        p
    }
}

pub struct Peer {
    pub link: Box<dyn BrokerTransport>,
    pub client: BrokerClient,
    pub pushes: VecDeque<Incoming>,
}

impl Peer {
    pub fn new(link: Box<dyn BrokerTransport>) -> Self {
        let mut p = Peer {
            link,
            client: BrokerClient::new(u32::MAX.into()),
            pushes: VecDeque::new(),
        };
        let hello = p.client.hello();
        assert!(matches!(p.exchange(hello), Ok(Response::HelloAck(_))));
        p
    }

    fn exchange(&mut self, (id, frame): (u64, Vec<u8>)) -> Result<Response, ErrorCode> {
        self.link.send(&frame).unwrap();
        loop {
            let frame = self.link.recv().unwrap().expect("an answer");
            match self.client.receive(&frame).unwrap() {
                Incoming::Reply {
                    request_id,
                    response,
                } if request_id == id => {
                    return match response {
                        Response::Error(e) => Err(e),
                        r => Ok(r),
                    }
                }
                other => self.pushes.push_back(other),
            }
        }
    }

    pub fn call(&mut self, req: Request) -> Result<Response, ErrorCode> {
        let out = self.client.request(&req).unwrap();
        self.exchange(out)
    }

    pub fn open(
        &mut self,
        g: AdmissionGrant,
        key: &SecretSigningKey,
    ) -> Result<Response, ErrorCode> {
        let out = self.client.open_with_grant(g, key).unwrap();
        self.exchange(out)
    }

    pub fn ok(&mut self, req: Request) {
        assert_eq!(self.call(req), Ok(Response::Ok));
    }

    /// Unrequested messages that arrive now.
    pub fn pushes(&mut self) -> Vec<Incoming> {
        while let Some(f) = self.link.recv().unwrap() {
            let i = self.client.receive(&f).unwrap();
            self.pushes.push_back(i);
        }
        self.pushes.drain(..).collect()
    }

    /// Upload `root` and announce it as a commit.
    pub fn publish(&mut self, r: &Repo, root: &OpaqueBlock) -> Cursor {
        self.call(r.put(std::slice::from_ref(root))).unwrap();
        match self.call(Request::PublishEvent(r.announce(root))) {
            Ok(Response::Published { cursor, .. }) => cursor,
            other => panic!("{other:?}"),
        }
    }

    pub fn fetch(&mut self, r: &Repo, ids: &[BlockId]) -> Vec<OpaqueBlock> {
        match self.call(r.get(ids)) {
            Ok(Response::Blocks { found, .. }) => found,
            other => panic!("{other:?}"),
        }
    }

    pub fn page(&mut self, r: &Repo, after: Option<Cursor>) -> Page {
        match self.call(r.sync(after)) {
            Ok(Response::SyncResp {
                events,
                block_ids,
                cursor,
                more,
                retired_by,
            }) => Page {
                events,
                block_ids,
                cursor,
                more,
                retired_by,
            },
            other => panic!("{other:?}"),
        }
    }
}

pub struct Page {
    pub events: Vec<PublishEvent>,
    pub block_ids: Vec<BlockId>,
    pub cursor: Cursor,
    pub more: bool,
    pub retired_by: Option<CommitId>,
}

pub fn announced(pushes: &[Incoming]) -> Vec<CommitId> {
    pushes
        .iter()
        .filter_map(|i| match i {
            Incoming::Event { announcement, .. } => Some(announcement.commit),
            _ => None,
        })
        .collect()
}
