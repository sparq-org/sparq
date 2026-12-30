//! A branch, its members, a broker, and links and stores that fail.
#![allow(dead_code)] // each test file uses a part of this

use oxrdf::{GraphName, Literal, NamedNode, Quad};
use sparq_e2ee_ng::broker_protocol::{BrokerTransport, OpaqueBlock, Response, WireLimits};
use sparq_e2ee_ng::capability::{base_grant, PublicGrant, Validity};
use sparq_e2ee_ng::epoch::HistoryPolicy;
use sparq_e2ee_ng::ids::{BranchId, CommitId, Epoch, RepoId, Secret32, TopicId};
use sparq_e2ee_ng::repo::{BranchTrust, EpochAuthority, FrontierLabel};
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng_broker::{Broker, BrokerConfig, MemoryTransport};
use sparq_e2ee_sync::{
    Access, Branch, Client, Connection, ConnectionLimits, Error, LostWrite, MemoryStore, Settings,
    Store, SyncReport,
};
use sparq_engine::QueryBudget;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::io;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub const NOW: u64 = 1_000;
const VALIDITY: Validity = Validity {
    not_before: 0,
    not_after: 1_000_000,
};

/// The keys of one epoch.
struct Keys {
    epoch: Epoch,
    topic: TopicId,
    k_read: Secret32,
}

/// What the admin of a branch knows.
pub struct World {
    pub admin: SecretSigningKey,
    pub trust: BranchTrust,
    epochs: Vec<Keys>,
    /// One key per member. Who may use it is up to each epoch.
    pub members: Vec<SecretSigningKey>,
    pub first: BTreeSet<usize>,
}

impl World {
    /// A branch whose `members` may all publish in epoch 0. Member 0 is the admin.
    pub fn new(members: usize) -> Self {
        let admin = SecretSigningKey::generate();
        let trust = BranchTrust {
            repo: RepoId::random(),
            branch: BranchId::random(),
            admin: admin.public(),
        };
        let mut world = World {
            admin,
            trust,
            epochs: Vec::new(),
            members: (0..members).map(|_| SecretSigningKey::generate()).collect(),
            first: (0..members).collect(),
        };
        world.add_epoch(0);
        world
    }

    /// Make up keys for an epoch, and return their index.
    pub fn add_epoch(&mut self, epoch: u64) -> usize {
        self.epochs.push(Keys {
            epoch: Epoch(epoch),
            topic: TopicId::random(),
            k_read: Secret32::random(),
        });
        self.epochs.len() - 1
    }

    /// Give up the keys that were made up last, for an epoch that never began.
    pub fn drop_last_epoch(&mut self) {
        self.epochs.pop();
    }

    fn grant(&self, keys: usize) -> PublicGrant {
        let keys = &self.epochs[keys];
        base_grant(
            self.trust.repo,
            self.trust.branch,
            keys.epoch,
            keys.topic,
            VALIDITY,
            vec![],
        )
    }

    pub fn reader(&self, keys: usize) -> Access {
        let k_read = self.epochs[keys].k_read.clone();
        Access::issue(&self.admin, self.grant(keys), k_read, None).unwrap()
    }

    pub fn publisher(&self, keys: usize, member: usize) -> Access {
        let k_read = self.epochs[keys].k_read.clone();
        let key = &self.members[member];
        Access::issue(&self.admin, self.grant(keys), k_read, Some(key)).unwrap()
    }

    pub fn administration(&self, keys: usize) -> Access {
        Access::admin(&self.admin, self.grant(keys)).unwrap()
    }

    pub fn k_read(&self, keys: usize) -> [u8; 32] {
        *self.epochs[keys].k_read.expose()
    }

    pub fn topic(&self, keys: usize) -> TopicId {
        self.epochs[keys].topic
    }

    pub fn branch(&self) -> Branch {
        let grants: Vec<PublicGrant> = self
            .first
            .iter()
            .map(|m| self.publisher(0, *m).capability.grant.clone())
            .collect();
        let topic = self.epochs[0].topic;
        let first = EpochAuthority::from_grants(&self.trust, Epoch::ZERO, topic, &grants).unwrap();
        Branch {
            trust: self.trust,
            first: Some(first),
        }
    }

    pub fn publisher_keys(&self, members: &[usize]) -> Vec<[u8; 32]> {
        members
            .iter()
            .map(|m| self.members[*m].public().to_bytes())
            .collect()
    }

    /// Open the replica of a member that may publish in epoch 0.
    pub fn open<S: Store>(&self, store: S, member: usize) -> Client<S> {
        let mut access = vec![self.publisher(0, member)];
        if member == 0 {
            access.push(self.administration(0));
        }
        Client::open(store, self.branch(), &access, Settings::default()).unwrap()
    }

    /// The replica of a member that may publish in epoch 0.
    pub fn client(&self, member: usize) -> Client<MemoryStore> {
        self.open(MemoryStore::default(), member)
    }

    /// Let the admin's client begin the epoch of `keys` with these publishers.
    pub fn begin<S: Store>(
        &self,
        client: &mut Client<S>,
        keys: usize,
        publishers: &[usize],
        policy: HistoryPolicy,
    ) -> Result<CommitId, Error> {
        let publishers = self.publisher_keys(publishers);
        client.begin_epoch(&self.publisher(keys, 0), publishers, policy)
    }
}

// ----- broker --------------------------------------------------------------

pub type SharedBroker = Arc<Mutex<Broker>>;
pub type Link = MemoryTransport<fn() -> u64>;

pub fn broker() -> SharedBroker {
    Arc::new(Mutex::new(Broker::new(BrokerConfig::default()).unwrap()))
}

pub fn link(broker: &SharedBroker) -> Link {
    MemoryTransport::connect(broker.clone(), (|| NOW) as fn() -> u64).unwrap()
}

pub fn connect(broker: &SharedBroker) -> Connection<Link> {
    Connection::open(link(broker), ConnectionLimits::default()).unwrap()
}

/// Sync over a new, reliable connection.
pub fn sync<S: Store>(client: &mut Client<S>, broker: &SharedBroker) -> SyncReport {
    honest(client.sync(&mut connect(broker), NOW).unwrap())
}

/// No admin in these tests puts anything wrong into a snapshot.
fn honest(report: SyncReport) -> SyncReport {
    assert!(report.wrong_snapshots.is_empty(), "{report:?}");
    report
}

/// A small generator, so that a failing seed can be run again.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    pub fn percent(&mut self, p: u64) -> bool {
        self.below(100) < p
    }
}

/// Loses, repeats and reorders frames in both directions, and breaks at times.
pub struct Unreliable<T> {
    link: T,
    rng: Rng,
    waiting: Vec<Vec<u8>>,
    break_percent: u64,
    broken: bool,
}

impl<T> Unreliable<T> {
    pub fn new(link: T, seed: u64, break_percent: u64) -> Self {
        Unreliable {
            link,
            rng: Rng::new(seed),
            waiting: Vec::new(),
            break_percent,
            broken: false,
        }
    }
}

impl<T: BrokerTransport> BrokerTransport for Unreliable<T> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.broken |= self.rng.percent(self.break_percent);
        if self.broken {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if !self.rng.percent(10) {
            self.link.send(frame)?;
        }
        if self.rng.percent(10) {
            self.link.send(frame)?;
        }
        Ok(())
    }

    fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        while let Some(frame) = self.link.recv()? {
            if self.rng.percent(10) {
                continue;
            }
            if self.rng.percent(10) {
                self.waiting.push(frame.clone());
            }
            self.waiting.push(frame);
        }
        if self.waiting.is_empty() || self.rng.percent(10) {
            return Ok(None);
        }
        let next = self.rng.below(self.waiting.len() as u64) as usize;
        Ok(Some(self.waiting.swap_remove(next)))
    }
}

/// Sync over unreliable connections until one gets through.
pub fn sync_unreliably<S: Store>(
    client: &mut Client<S>,
    broker: &SharedBroker,
    rng: &mut Rng,
) -> SyncReport {
    for _ in 0..200 {
        let link = Unreliable::new(link(broker), rng.below(u64::MAX), 1);
        let Ok(mut connection) = Connection::open(link, ConnectionLimits::default()) else {
            continue;
        };
        match client.sync(&mut connection, NOW) {
            Ok(report) if report.complete => return honest(report),
            Ok(report) => panic!("incomplete: {report:?}"),
            Err(Error::Transport(_)) => {}
            Err(e) => panic!("{e}"),
        }
    }
    panic!("no connection got through")
}

// ----- a broker that lies ------------------------------------------------

/// Passes on what `lie` makes of each answer.
pub struct Lying<T, F> {
    pub link: T,
    pub lie: F,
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

pub fn sync_with<S: Store>(
    client: &mut Client<S>,
    broker: &SharedBroker,
    lie: impl FnMut(&mut Response),
) -> Result<SyncReport, Error> {
    let link = Lying {
        link: link(broker),
        lie,
    };
    let limits = ConnectionLimits {
        max_requests_per_sync: 5000,
        ..ConnectionLimits::default()
    };
    client.sync(&mut Connection::open(link, limits)?, NOW)
}

/// Deny that a commit exists.
pub fn hide(commit: CommitId) -> impl FnMut(&mut Response) {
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
            let before = found.len();
            found.retain(|b| b.commit_id() != commit);
            if found.len() < before {
                missing.push(commit);
            }
        }
        _ => {}
    }
}

// ----- store ---------------------------------------------------------------

/// A disk that survives the client using it, and fails after some writes.
#[derive(Clone, Default)]
pub struct Disk {
    files: Rc<RefCell<MemoryStore>>,
    writes_left: Rc<Cell<Option<usize>>>,
    /// Whether the write that fails reaches the disk all the same.
    pub writes_through: Rc<Cell<bool>>,
    /// What was written last without `durable`.
    not_durable: Rc<RefCell<BTreeSet<String>>>,
}

impl Disk {
    /// Fail the write after `writes` good ones; `None` to work again.
    pub fn fail_after(&self, writes: Option<usize>) {
        self.writes_left.set(writes);
    }

    /// Another disk with the same content.
    pub fn copy(&self) -> Disk {
        Disk {
            files: Rc::new(RefCell::new(self.files.borrow().clone())),
            ..Disk::default()
        }
    }

    /// Damage every record that a crash can damage.
    pub fn power_cut(&self) {
        for name in std::mem::take(&mut *self.not_durable.borrow_mut()) {
            self.files.borrow_mut().write(&name, b"", true).unwrap();
        }
    }

    pub fn names(&self) -> Vec<String> {
        let mut names = Store::names(self).unwrap();
        names.sort();
        names
    }
}

impl Store for Disk {
    fn names(&self) -> io::Result<Vec<String>> {
        self.files.borrow().names()
    }

    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        self.files.borrow().read(name)
    }

    fn write(&mut self, name: &str, bytes: &[u8], durable: bool) -> io::Result<()> {
        if let Some(left) = self.writes_left.get() {
            if left == 0 {
                if self.writes_through.get() {
                    self.files.borrow_mut().write(name, bytes, durable)?;
                }
                return Err(io::Error::other("disk failure"));
            }
            self.writes_left.set(Some(left - 1));
        }
        let mut not_durable = self.not_durable.borrow_mut();
        match durable {
            true => not_durable.remove(name),
            false => not_durable.insert(name.into()),
        };
        self.files.borrow_mut().write(name, bytes, durable)
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        if let Some(left) = self.writes_left.get() {
            if left == 0 {
                return Err(io::Error::other("disk failure"));
            }
            self.writes_left.set(Some(left - 1));
        }
        self.not_durable.borrow_mut().remove(name);
        self.files.borrow_mut().remove(name)
    }
}

// ----- data ----------------------------------------------------------------

pub fn unlimited() -> QueryBudget {
    QueryBudget::unlimited()
}

/// `<urn:s:{s}> <urn:p> "{o}"`.
pub fn quad(s: u64, o: u64) -> Quad {
    let node = |iri: String| NamedNode::new(iri).unwrap();
    let object = Literal::new_simple_literal(o.to_string());
    Quad::new(
        node(format!("urn:s:{s}")),
        node("urn:p".into()),
        object,
        GraphName::DefaultGraph,
    )
}

pub fn insert<S: Store>(client: &mut Client<S>, s: u64, o: u64) -> CommitId {
    client.edit([quad(s, o)], []).unwrap().unwrap()
}

pub fn expected_rows(world: &World, subjects: &[u64]) -> Vec<String> {
    let mut expected = world.client(0);
    expected
        .edit(subjects.iter().map(|&i| quad(i, i)), [])
        .unwrap();
    rows(&expected)
}

/// The result of a query over everything, in order.
pub fn rows<S: Store>(client: &Client<S>) -> Vec<String> {
    let query = "SELECT ?s ?p ?o WHERE { ?s ?p ?o }";
    let result = client.query(query, &unlimited()).unwrap().result;
    let mut rows: Vec<String> = result.rows.iter().map(|row| format!("{row:?}")).collect();
    rows.sort();
    rows
}

/// Everything about a client that its store decides.
pub type State = (
    Option<FrontierLabel>,
    Vec<String>,
    Vec<LostWrite>,
    BTreeSet<CommitId>,
);

pub fn state<S: Store>(client: &Client<S>) -> State {
    let rows = client.frontier().map_or(Vec::new(), |_| rows(client));
    (
        client.frontier().cloned(),
        rows,
        client.lost_writes().unwrap(),
        client.conflicting_transitions(),
    )
}
