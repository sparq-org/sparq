//! The local side of a client: what it holds, what counts, and queries.

use crate::access::Access;
use crate::dataset::Dataset;
use crate::record::{commit_name, is_commit, ClientRecord, CommitRecord, Used, CLIENT};
use crate::{Error, Store};
use rand_core::{OsRng, RngCore};
use sparq_core::Graph;
use sparq_crdt::{CrdtError, ReplicaId};
use sparq_e2ee_ng::broker_protocol::AdmissionGrant;
use sparq_e2ee_ng::capability::PublicGrant;
use sparq_e2ee_ng::crdt::CrdtDataset;
use sparq_e2ee_ng::epoch::EpochTransition;
use sparq_e2ee_ng::ids::{BlockId, CommitId, ContentId, Epoch, Secret32, TopicId};
use sparq_e2ee_ng::object::ObjectLimits;
use sparq_e2ee_ng::repo::{
    BranchTrust, CommitScope, EpochAuthority, FrontierLabel, Inbox, Materialized, OpenedCommit,
    Rejection, Repo, RepoLimits, SealedCommit, Skipped, Status,
};
use sparq_e2ee_ng::sign::{SecretSigningKey, PUBLIC_KEY_LEN};
use sparq_engine::{QueryBudget, QueryResult};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;

/// What a member learns about a branch from its admin, over a channel that no
/// broker controls.
#[derive(Debug, Clone)]
pub struct Branch {
    /// The repository, the branch and its admin key.
    pub trust: BranchTrust,
    /// The topic and publishers of epoch 0. `None` for a member that gets no access
    /// to it: such a client starts at an epoch transition that carries a snapshot
    /// ([`HistoryPolicy::HistoryRekeyed`](sparq_e2ee_ng::epoch::HistoryPolicy)).
    pub first: Option<EpochAuthority>,
}

/// Local memory bounds. They decide what has to be fetched again, never the
/// result.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    /// Blocks held per epoch while their commit is incomplete, in bytes. It has to
    /// exceed the size of the largest commit and snapshot.
    pub max_inbox_bytes: usize,
    /// Commits held while a parent is missing.
    pub repo: RepoLimits,
    /// The largest snapshot to start from.
    pub snapshot: ObjectLimits,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            max_inbox_bytes: 128 << 20,
            repo: RepoLimits::default(),
            snapshot: ObjectLimits::default(),
        }
    }
}

/// How far a result can be from the branch as others see it. If nothing is set,
/// nothing is **known** to be missing: a broker can withhold a commit without a
/// trace, and other members may have commits they did not publish yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gaps {
    /// Commits that are named by a member's commit or signed announcement, but are
    /// not here. What builds on them is held back.
    pub missing: BTreeSet<CommitId>,
    /// Commits that count but change nothing, on every replica alike, because their
    /// content cannot be read or was refused.
    pub skipped: BTreeSet<CommitId>,
    /// The current epoch is over, or said to be, and the next one is not here.
    pub epoch_closed: bool,
}

impl Gaps {
    /// Whether nothing is known to be missing.
    pub fn is_empty(&self) -> bool {
        *self == Gaps::default()
    }
}

/// The result of a local query.
#[derive(Debug)]
pub struct Answer {
    /// The solutions.
    pub result: QueryResult,
    /// The repository, branch, epoch and frontier it was computed at. Never a claim
    /// that this is the latest state.
    pub at: FrontierLabel,
    /// What is known to be missing there.
    pub gaps: Gaps,
}

/// An epoch and its topic. Competing transitions can start one epoch on two topics.
pub(crate) type TopicKey = (Epoch, TopicId);

/// The most ids of things that need not be fetched again, per topic. Beyond it
/// they may be fetched twice.
const MAX_REMEMBERED: usize = 1 << 20;

/// The most announced commits to look for at once, per topic. An honest broker sends
/// them soon after it lists them, so only invented ones add up.
const MAX_ANNOUNCED: usize = 1 << 16;

pub(crate) fn remember<T: Eq + std::hash::Hash>(set: &mut HashSet<T>, item: T) {
    if set.len() < MAX_REMEMBERED {
        set.insert(item);
    }
}

/// The access to one topic, and what is on its way from there.
pub(crate) struct Topic {
    pub(crate) k_read: Secret32,
    pub(crate) grant: PublicGrant,
    pub(crate) writer: Option<Writer>,
    pub(crate) inbox: Inbox,
    /// The commits the inbox looks for, and who announced them.
    pub(crate) wanted: BTreeMap<CommitId, BTreeSet<[u8; PUBLIC_KEY_LEN]>>,
    /// Commits that were taken in and are not stored, since they do not count.
    pub(crate) settled: HashSet<CommitId>,
    /// Blocks that were fetched.
    pub(crate) seen: HashSet<BlockId>,
}

impl Topic {
    fn new(k_read: Secret32, grant: PublicGrant, inbox: Inbox) -> Self {
        Topic {
            k_read,
            grant,
            writer: None,
            inbox,
            wanted: BTreeMap::new(),
            settled: HashSet::new(),
            seen: HashSet::new(),
        }
    }

    pub(crate) fn want(&mut self, id: CommitId) -> &mut BTreeSet<[u8; PUBLIC_KEY_LEN]> {
        self.settled.remove(&id);
        self.inbox.want(id);
        self.wanted.entry(id).or_default()
    }

    /// Look for a commit because `publisher` announced it.
    pub(crate) fn announce(&mut self, id: CommitId, publisher: [u8; PUBLIC_KEY_LEN]) {
        if self.wanted.len() < MAX_ANNOUNCED || self.wanted.contains_key(&id) {
            self.want(id).insert(publisher);
        }
    }
}

pub(crate) struct Writer {
    pub(crate) key: SecretSigningKey,
    pub(crate) admission: Option<AdmissionGrant>,
}

/// Index entry of a stored commit.
pub(crate) struct Kept {
    pub(crate) topic: TopicKey,
    pub(crate) blocks: Vec<BlockId>,
    pub(crate) own: Option<Used>,
    /// Its clock and content id once it was admitted. It was not while its read
    /// secret is missing.
    pub(crate) content: Option<(u64, ContentId)>,
}

/// A commit in memory. It is stored once it counts.
#[derive(Clone)]
pub(crate) struct Held {
    pub(crate) topic: TopicKey,
    pub(crate) sealed: SealedCommit,
    pub(crate) opened: OpenedCommit,
}

impl Held {
    fn content(&self) -> Option<(u64, ContentId)> {
        self.opened.commit().map(|c| (c.clock, c.content_id()))
    }
}

/// What admitting commits led to.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    pub(crate) accepted: BTreeSet<CommitId>,
    pub(crate) superseded: BTreeSet<CommitId>,
    pub(crate) rejected: Vec<(CommitId, Rejection)>,
}

impl Changes {
    pub(crate) fn len(&self) -> usize {
        self.accepted.len() + self.superseded.len() + self.rejected.len()
    }
}

/// A member's replica of one encrypted branch.
///
/// It keeps the sealed commits in a [`Store`], and in memory the dataset they lead
/// to. Queries and edits are local; only [`Self::sync`] talks to a broker.
pub struct Client<S> {
    pub(crate) store: S,
    settings: Settings,
    pub(crate) branch: Branch,
    pub(crate) admin: Option<SecretSigningKey>,
    latest_grant: Option<PublicGrant>,
    pub(crate) topics: BTreeMap<TopicKey, Topic>,
    /// `None` until a member without epoch 0 has found where to start.
    pub(crate) repo: Option<Repo>,
    pub(crate) data: Materialized<Dataset>,
    pub(crate) kept: HashMap<CommitId, Kept>,
    pub(crate) kept_blocks: HashSet<BlockId>,
    held: HashMap<CommitId, Held>,
    /// Pushed out of a full quarantine; to be fetched again.
    pub(crate) evicted: BTreeMap<CommitId, TopicKey>,
    pub(crate) counted: HashSet<ContentId>,
    /// Transitions that count or did.
    pub(crate) transitions: BTreeMap<CommitId, EpochTransition>,
    /// Transitions that this client can start from once it has their snapshot.
    pub(crate) entries: BTreeMap<CommitId, Held>,
    pub(crate) replica: ReplicaId,
    /// The highest sequence number and dot counter used, by own replica id.
    pub(crate) used: BTreeMap<ReplicaId, (u64, u64)>,
    /// Own commits that the broker had when it was last asked.
    pub(crate) acknowledged: HashSet<CommitId>,
    /// Topics that a broker called retired.
    pub(crate) retired: BTreeSet<TopicId>,
    failed: bool,
}

impl<S: Store> Client<S> {
    /// Open the replica in `store`, or start an empty one. `access` is everything
    /// this member was given for the branch, for all epochs: the store holds no
    /// keys, so it has to be passed each time.
    pub fn open(
        mut store: S,
        branch: Branch,
        access: &[Access],
        settings: Settings,
    ) -> Result<Self, Error> {
        let trust = branch.trust;
        let mut kept = HashMap::new();
        let mut used = BTreeMap::new();
        let mut known = false;
        for name in store.names().map_err(Error::StoreIo)? {
            known |= name == CLIENT;
            let Some(own) = is_commit(&name) else {
                continue;
            };
            let bytes = store.read(&name).map_err(Error::StoreIo)?;
            let record = CommitRecord::decode(&bytes).and_then(|r| Ok((r.sealed.id()?, r)));
            match record {
                Ok((id, record)) if commit_name(&id, record.own.is_some()) == name => {
                    if let Some(own) = &record.own {
                        note_used(&mut used, own);
                    }
                    kept.insert(id, index(&record));
                }
                _ if own => return Err(Error::Store("the record of an own commit is damaged")),
                // It will be fetched again.
                _ => {}
            }
        }
        let replica = if known {
            let bytes = store.read(CLIENT).map_err(Error::StoreIo)?;
            let record = ClientRecord::decode(&bytes)
                .map_err(|_| Error::Store("the client record is damaged"))?;
            if record.trust != trust {
                return Err(Error::Store("the store belongs to another branch"));
            }
            record.replica
        } else if used.is_empty() {
            let record = ClientRecord {
                trust,
                replica: random_replica(),
            };
            store
                .write(CLIENT, &record.encode(), true)
                .map_err(Error::StoreIo)?;
            record.replica
        } else {
            return Err(Error::Store("the client record is missing"));
        };
        let dataset = Dataset::new(CrdtDataset::new(&trust.repo, &trust.branch));
        let mut client = Client {
            store,
            settings,
            branch,
            admin: None,
            latest_grant: None,
            topics: BTreeMap::new(),
            repo: None,
            data: Materialized::new(dataset),
            kept_blocks: kept
                .values()
                .flat_map(|k: &Kept| k.blocks.iter().copied())
                .collect(),
            kept,
            held: HashMap::new(),
            evicted: BTreeMap::new(),
            counted: HashSet::new(),
            transitions: BTreeMap::new(),
            entries: BTreeMap::new(),
            replica,
            used,
            acknowledged: HashSet::new(),
            retired: BTreeSet::new(),
            failed: false,
        };
        for access in access {
            client.add_access(access)?;
        }
        if client
            .kept
            .values()
            .any(|k| k.own.is_some() && !client.topics.contains_key(&k.topic))
        {
            // Going on without it could close an epoch twice, for example.
            return Err(Error::Store(
                "there is an own commit in an epoch without access",
            ));
        }
        client.load()?;
        Ok(client)
    }

    /// Take in access to another epoch, or more access to a known one. After that of
    /// a later epoch, edits wait until that epoch's first commit is here.
    pub fn import(&mut self, access: &Access) -> Result<(), Error> {
        self.check_usable()?;
        self.add_access(access)?;
        self.load()
    }

    pub(crate) fn add_access(&mut self, access: &Access) -> Result<(), Error> {
        let (capability, trust) = (&access.capability, &self.branch.trust);
        // Before any secret is used: under a wrong one a client would take commits for
        // unreadable and skip them.
        capability.verify(&trust.admin)?;
        let grant = &capability.grant;
        let scope = grant.branch_scope();
        let topic = scope
            .iter()
            .find(|e| e.branch == trust.branch)
            .map(|e| e.topic);
        let topic = topic.ok_or(schema("capability does not cover this branch"))?;
        trust.check_grant(grant, grant.epoch, topic)?;
        let admission = access.admission.clone();
        let writer = capability
            .publisher_key()
            .map(|key| Writer { key, admission });
        if let Some(admission) = &access.admission {
            admission.verify()?;
            let publisher = writer.as_ref().map(|w| w.key.public().to_bytes());
            if (admission.topic, admission.epoch) != (topic, grant.epoch)
                || admission.admin != trust.admin.to_bytes()
                || admission.publisher != publisher
                || publisher.is_none()
            {
                return Err(schema("admission grant does not fit the capability"));
            }
        }
        if let Some(k_read) = capability.read_secret_for(&trust.branch, grant.epoch) {
            self.add_topic((grant.epoch, topic), k_read, grant, writer)?;
        }
        if let Some(repo) = &mut self.repo {
            repo.note_grant(grant)?;
        }
        if self
            .latest_grant
            .as_ref()
            .is_none_or(|g| g.epoch < grant.epoch)
        {
            self.latest_grant = Some(grant.clone());
        }
        self.admin = capability.admin_key().or(self.admin.take());
        Ok(())
    }

    fn add_topic(
        &mut self,
        key: TopicKey,
        k_read: &Secret32,
        grant: &PublicGrant,
        writer: Option<Writer>,
    ) -> Result<(), Error> {
        let BranchTrust { repo, branch, .. } = self.branch.trust;
        let bytes = self.settings.max_inbox_bytes;
        let topic = self.topics.entry(key).or_insert_with(|| {
            let mut inbox = Inbox::new(repo, branch, bytes);
            inbox.add_read_secret(key.0, k_read.clone());
            Topic::new(k_read.clone(), grant.clone(), inbox)
        });
        if topic.k_read.expose() != k_read.expose() {
            return Err(schema("another read secret is known for this topic"));
        }
        if grant.validity.not_after >= topic.grant.validity.not_after {
            topic.grant = grant.clone();
            topic.writer = writer.or(topic.writer.take());
        }
        Ok(())
    }

    // preflight-allow: guard-untested — tests/crash.rs fails without it, by behaviour
    pub(crate) fn check_usable(&self) -> Result<(), Error> {
        if self.failed {
            let why = "an earlier write failed; open the client again";
            return Err(Error::StoreIo(io::Error::other(why)));
        }
        Ok(())
    }

    /// Write a record. After a failure, what is stored is unknown.
    pub(crate) fn save(&mut self, name: &str, bytes: &[u8], durable: bool) -> Result<(), Error> {
        self.check_usable()?;
        let written = self.store.write(name, bytes, durable);
        self.failed = written.is_err();
        written.map_err(Error::StoreIo)
    }

    // ----- what counts -----------------------------------------------------

    /// Admit the stored commits that can be opened and were not admitted yet.
    fn load(&mut self) -> Result<(), Error> {
        let (mut found, mut damaged) = (Vec::new(), Vec::new());
        for (id, kept) in self.kept.iter().filter(|(_, k)| k.content.is_none()) {
            let Some(topic) = self.topics.get(&kept.topic) else {
                continue;
            };
            let sealed = self.record(id)?.sealed;
            match sealed.open(&topic.k_read, &self.scope(kept.topic.0)) {
                Ok(opened) => found.push(Held {
                    topic: kept.topic,
                    sealed,
                    opened,
                }),
                Err(_) if kept.own.is_some() => {
                    return Err(Error::Store("an own commit cannot be opened"))
                }
                Err(_) => damaged.push(*id),
            }
        }
        for id in damaged {
            // It will be fetched again.
            for block in self.kept.remove(&id).into_iter().flat_map(|k| k.blocks) {
                self.kept_blocks.remove(&block);
            }
        }
        // Parents first, so that none has to wait in quarantine.
        found.sort_by_key(|held| held.content().map(|(clock, _)| clock));
        if self.repo.is_none() {
            if let Some(first) = &self.branch.first {
                let repo = Repo::new(self.branch.trust, first.clone(), self.settings.repo)?;
                self.start(repo)?;
            } else {
                let entries = found.iter().filter(|held| self.is_entry(held));
                self.entries = entries
                    .map(|held| (held.opened.id(), held.clone()))
                    .collect();
                self.enter()?;
            }
        }
        if self.repo.is_some() {
            for held in found {
                self.admit(held, &mut Changes::default())?;
            }
        }
        self.refresh()
    }

    fn start(&mut self, mut repo: Repo) -> Result<(), Error> {
        if let Some(grant) = &self.latest_grant {
            repo.note_grant(grant)?;
        }
        self.repo = Some(repo);
        Ok(())
    }

    /// Whether this is a transition that a client without epoch 0 can start from.
    pub(crate) fn is_entry(&self, held: &Held) -> bool {
        let (opened, admin) = (&held.opened, &self.branch.trust.admin);
        let Some(topic) = self.topics.get(&held.topic) else {
            return false;
        };
        self.branch.first.is_none()
            && opened.commit().is_some_and(|c| c.snapshot.is_some())
            && opened
                .transition()
                .is_some_and(|t| t.verify_read_secret(admin, &topic.k_read).is_ok())
    }

    /// Start at the earliest transition whose snapshot is here; of competing ones,
    /// at the one that counts. Returns whether the client started now.
    pub(crate) fn enter(&mut self) -> Result<bool, Error> {
        if self.repo.is_some() {
            return Ok(false);
        }
        let rank = |(id, held): (&CommitId, &Held)| {
            held.sealed.snapshot.as_ref()?;
            Some((held.topic.0, held.content()?.1, *id))
        };
        while let Some((_, _, id)) = self.entries.iter().filter_map(rank).min() {
            let Some(held) = self.entries.remove(&id) else {
                break;
            };
            let Some(repo) = self.join_at(&held) else {
                continue;
            };
            self.start(repo)?;
            self.entries.clear();
            self.transitions
                .extend(held.opened.transition().map(|t| (id, t.clone())));
            self.keep(held, None)?;
            self.settle(id, true);
            return Ok(true);
        }
        Ok(false)
    }

    /// `None` if the admin's snapshot is unusable.
    fn join_at(&self, held: &Held) -> Option<Repo> {
        let topic = self.topics.get(&held.topic)?;
        let object = held.sealed.snapshot.as_ref()?;
        let limits = self.settings.snapshot;
        let snapshot = held
            .opened
            .open_snapshot(&topic.k_read, object, limits)
            .ok()?;
        let limits = self.settings.repo;
        Repo::join_transition(self.branch.trust, &held.opened, snapshot, limits).ok()
    }

    /// Take one commit into the history, and store what counts.
    pub(crate) fn admit(&mut self, held: Held, changes: &mut Changes) -> Result<(), Error> {
        let parents = held.opened.commit().map(|c| c.parents.clone());
        if self.admit_one(held, changes)? == Some(Status::Quarantined) {
            // The history does not remember every id of a commit that was sealed
            // more than once, so a parent can be here and missing all the same.
            for parent in parents.into_iter().flatten() {
                if let Some(parent) = self.find(&parent)? {
                    self.admit_one(parent, changes)?;
                }
            }
        }
        Ok(())
    }

    /// A commit that was admitted before.
    fn find(&self, id: &CommitId) -> Result<Option<Held>, Error> {
        if let Some(held) = self.held.get(id) {
            return Ok(Some(held.clone()));
        }
        let Some(kept) = self.kept.get(id).filter(|k| k.content.is_some()) else {
            return Ok(None);
        };
        let Some(topic) = self.topics.get(&kept.topic) else {
            return Ok(None);
        };
        let sealed = self.record(id)?.sealed;
        let opened = sealed.open(&topic.k_read, &self.scope(kept.topic.0))?;
        let topic = kept.topic;
        Ok(Some(Held {
            topic,
            sealed,
            opened,
        }))
    }

    fn admit_one(&mut self, held: Held, changes: &mut Changes) -> Result<Option<Status>, Error> {
        let Some(repo) = &mut self.repo else {
            return Ok(None);
        };
        let id = held.opened.id();
        let report = repo.admit(held.opened.clone());
        if let (Some(kept), Some(content)) = (self.kept.get_mut(&id), held.content()) {
            kept.content = Some(content);
        }
        if self.branch.first.is_none() && repo.rebuild_required() == Some(id) {
            // It takes the place of the transition this client started from.
            self.entries.insert(id, held.clone());
        }
        // Anyone can seal a commit again, and others may name either as a parent. The
        // history cannot be read again without both.
        let store = report.status == Status::Duplicate || held.opened.transition().is_some();
        self.held.insert(id, held);
        for id in report.superseded {
            self.settle(id, false);
            changes.accepted.remove(&id);
            changes.superseded.insert(id);
        }
        for id in report.accepted {
            self.settle(id, true);
            changes.superseded.remove(&id);
            changes.accepted.insert(id);
            self.keep_with_parents(id)?;
        }
        for (id, why) in report.rejected {
            self.held.remove(&id);
            changes.rejected.push((id, why));
        }
        let evicted = (report.status == Status::Evicted).then_some(id);
        for id in report.evicted.into_iter().chain(evicted) {
            if let Some(held) = self.held.remove(&id) {
                self.evicted.insert(id, held.topic);
            }
        }
        match &report.status {
            Status::Quarantined => self.want_parents(&id),
            Status::Accepted | Status::Evicted | Status::Rejected(_) => {}
            _ if store => self.keep_with_parents(id)?,
            // The repo has it, in case a transition learnt later counts it.
            _ if self
                .repo
                .as_ref()
                .is_some_and(|r| r.payloads(&id).is_some()) => {}
            _ => {
                self.held.remove(&id);
            }
        }
        Ok(Some(report.status))
    }

    fn want_parents(&mut self, id: &CommitId) {
        let Some(held) = self.held.get(id) else {
            return;
        };
        let transition = held.opened.transition();
        let source = transition.map_or(held.topic, |t| (t.old_epoch, t.old_topic));
        let Some(topic) = self.topics.get_mut(&source) else {
            return;
        };
        for parent in held.opened.commit().iter().flat_map(|c| &c.parents) {
            if !self.kept.contains_key(parent) && !self.held.contains_key(parent) {
                topic.want(*parent);
            }
        }
    }

    /// Note whether a commit counts.
    fn settle(&mut self, id: CommitId, counts: bool) {
        let held = self.held.get(&id);
        if let Some(t) = held.and_then(|h| h.opened.transition()) {
            self.transitions.insert(id, t.clone());
        }
        let kept = || self.kept.get(&id)?.content;
        let Some((_, content)) = held.and_then(Held::content).or_else(kept) else {
            return;
        };
        if counts {
            self.counted.insert(content);
        } else {
            self.counted.remove(&content);
        }
    }

    /// Store a commit, and the parents that are only held: those are second sealings
    /// of commits that count, and the history cannot be read again without them.
    fn keep_with_parents(&mut self, id: CommitId) -> Result<(), Error> {
        let mut work = vec![id];
        while let Some(held) = work.pop().and_then(|id| self.held.remove(&id)) {
            work.extend(held.opened.commit().iter().flat_map(|c| &c.parents));
            work.retain(|id| self.held.contains_key(id));
            self.keep(held, None)?;
        }
        Ok(())
    }

    /// Store a commit, unless it is.
    pub(crate) fn keep(&mut self, held: Held, own: Option<Used>) -> Result<(), Error> {
        let id = held.opened.id();
        if self.kept.contains_key(&id) {
            return Ok(());
        }
        let content = held.content();
        let Held {
            topic: (epoch, topic),
            sealed,
            ..
        } = held;
        let record = CommitRecord {
            epoch,
            topic,
            sealed,
            own,
        };
        let own = record.own.is_some();
        self.save(&commit_name(&id, own), &record.encode(), own)?;
        let kept = Kept {
            content,
            ..index(&record)
        };
        self.kept_blocks.extend(kept.blocks.iter().copied());
        self.kept.insert(id, kept);
        Ok(())
    }

    /// Start again at a transition that counts instead of the one this client
    /// started from, once its snapshot is here. Returns whether it did.
    pub(crate) fn replace_start(&mut self) -> Result<bool, Error> {
        let rival = self.repo.as_ref().and_then(Repo::rebuild_required);
        let ready = |held: &&Held| held.sealed.snapshot.is_some();
        let Some(id) = rival.filter(|id| self.entries.get(id).filter(ready).is_some()) else {
            return Ok(false);
        };
        if let Some(held) = self.entries.remove(&id) {
            // It may be stored without its snapshot.
            let own = self.kept.remove(&id).and_then(|k| k.own);
            self.keep(held, own)?;
        }
        self.repo = None;
        self.entries.clear();
        self.held.clear();
        self.evicted.clear();
        self.counted.clear();
        self.transitions.clear();
        self.kept.values_mut().for_each(|k| k.content = None);
        self.load()?;
        Ok(true)
    }

    /// Bring the dataset up to the history.
    pub(crate) fn refresh(&mut self) -> Result<(), Error> {
        if let Some(repo) = &self.repo {
            self.data.update(repo)?;
        }
        Ok(())
    }

    pub(crate) fn scope(&self, epoch: Epoch) -> CommitScope {
        let BranchTrust { repo, branch, .. } = self.branch.trust;
        CommitScope {
            repo,
            branch,
            epoch,
        }
    }

    /// Read a stored commit.
    pub(crate) fn record(&self, id: &CommitId) -> Result<CommitRecord, Error> {
        let own = self.kept.get(id).is_some_and(|k| k.own.is_some());
        let bytes = self
            .store
            .read(&commit_name(id, own))
            .map_err(Error::StoreIo)?;
        Ok(CommitRecord::decode(&bytes)?)
    }

    /// Whether a stored commit counts.
    pub(crate) fn counts(&self, kept: &Kept) -> bool {
        kept.content
            .is_some_and(|(_, content)| self.counted.contains(&content))
    }

    pub(crate) fn snapshot_limits(&self) -> ObjectLimits {
        self.settings.snapshot
    }

    // ----- reading ---------------------------------------------------------

    /// Evaluate a SPARQL `SELECT` or `ASK` query over the local dataset. Nothing is
    /// sent anywhere.
    pub fn query(&self, sparql: &str, budget: &QueryBudget) -> Result<Answer, Error> {
        let at = self.frontier().ok_or(Error::NotReady)?.clone();
        let result =
            sparq_engine::query_with_budget(self.graph(), sparql, budget).map_err(Error::Query)?;
        Ok(Answer {
            result,
            at,
            gaps: self.gaps(),
        })
    }

    /// The local dataset, for other entry points of the engine. Label what you derive
    /// from it with [`Self::frontier`] and [`Self::gaps`].
    pub fn graph(&self) -> &Graph {
        self.data.state().graph()
    }

    /// What the local dataset is current at. Its frontier is empty before the first
    /// commit; `None` if this client has not found where to start.
    pub fn frontier(&self) -> Option<&FrontierLabel> {
        self.data.label()
    }

    /// What is known to be missing here.
    pub fn gaps(&self) -> Gaps {
        let Some(repo) = &self.repo else {
            return Gaps {
                epoch_closed: true,
                ..Gaps::default()
            };
        };
        let authority = repo.authority();
        let current = self.topics.get(&(authority.epoch, authority.topic));
        let announced = current.into_iter().flat_map(|t| &t.wanted);
        let by_member = announced
            .filter(|(_, by)| by.iter().any(|key| authority.publishers.contains(key)))
            .map(|(id, _)| *id);
        Gaps {
            missing: repo
                .missing()
                .chain(by_member)
                .chain(self.evicted.keys().copied())
                .collect(),
            skipped: self.data.skipped().iter().map(|(id, _)| *id).collect(),
            epoch_closed: !self.is_latest_epoch(),
        }
    }

    /// Why each of [`Gaps::skipped`] was skipped.
    pub fn skipped(&self) -> &[(CommitId, Skipped<CrdtError>)] {
        self.data.skipped()
    }

    /// Transitions that lost to a competing one. The members they were meant to
    /// remove may still be members, so the admin should start another epoch.
    pub fn conflicting_transitions(&self) -> BTreeSet<CommitId> {
        self.repo
            .iter()
            .flat_map(|r| r.conflicting_transitions())
            .copied()
            .collect()
    }

    /// Own commits that count and that no broker is known to have.
    pub fn unpublished(&self) -> BTreeSet<CommitId> {
        // An earlier epoch is over: the admin had what counts there.
        let current = self.current_topic();
        let own = self.kept.iter().filter(|(id, k)| {
            k.own.is_some()
                && Some(k.topic) == current
                && self.counts(k)
                && !self.acknowledged.contains(id)
        });
        own.map(|(id, _)| *id).collect()
    }

    /// The current epoch and its topic.
    pub(crate) fn current_topic(&self) -> Option<TopicKey> {
        self.repo
            .as_ref()
            .map(|r| (r.authority().epoch, r.authority().topic))
    }

    /// Whether no later epoch is known, and the topic is not said to be retired.
    pub(crate) fn is_latest_epoch(&self) -> bool {
        self.repo.as_ref().is_some_and(|r| {
            r.draft(Vec::new()).is_ok() && !self.retired.contains(&r.authority().topic)
        })
    }
}

pub(crate) fn schema(why: &'static str) -> Error {
    Error::Protocol(sparq_e2ee_ng::Error::Schema(why))
}

fn index(record: &CommitRecord) -> Kept {
    Kept {
        topic: (record.epoch, record.topic),
        blocks: record.blocks().map(|b| b.block_id).collect(),
        own: record.own.clone(),
        content: None,
    }
}

pub(crate) fn note_used(used: &mut BTreeMap<ReplicaId, (u64, u64)>, own: &Used) {
    let entry = used.entry(own.replica.clone()).or_default();
    *entry = (entry.0.max(own.sequence), entry.1.max(own.counter));
}

/// A replica id says nothing about its member.
pub(crate) fn random_replica() -> ReplicaId {
    let mut bytes = [0; 16];
    OsRng.fill_bytes(&mut bytes);
    ReplicaId::new(bytes).expect("16 bytes are a valid replica id")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStore;
    use sparq_e2ee_ng::capability::{base_grant, Validity};
    use sparq_e2ee_ng::envelope::{BlockContext, ObjectKind};
    use sparq_e2ee_ng::epoch::HistoryPolicy;
    use sparq_e2ee_ng::ids::{BranchId, ObjectId, RepoId};
    use sparq_e2ee_ng::object::seal_object;

    /// A branch with one member, who has the admin key.
    struct Keys {
        admin: SecretSigningKey,
        member: SecretSigningKey,
        branch: Branch,
        /// Of epochs 0 and 1.
        epochs: [(TopicId, Secret32); 2],
    }

    impl Keys {
        fn new() -> Self {
            let admin = SecretSigningKey::generate();
            let trust = BranchTrust {
                repo: RepoId::random(),
                branch: BranchId::random(),
                admin: admin.public(),
            };
            let mut keys = Keys {
                admin,
                member: SecretSigningKey::generate(),
                branch: Branch { trust, first: None },
                epochs: [0; 2].map(|_| (TopicId::random(), Secret32::random())),
            };
            let grants = [keys.access(0).capability.grant.clone()];
            let topic = keys.epochs[0].0;
            let first = EpochAuthority::from_grants(&trust, Epoch(0), topic, &grants);
            keys.branch.first = Some(first.unwrap());
            keys
        }

        fn grant(&self, epoch: usize) -> PublicGrant {
            let BranchTrust { repo, branch, .. } = self.branch.trust;
            let validity = Validity {
                not_before: 0,
                not_after: 1,
            };
            let (epoch, topic) = (Epoch(epoch as u64), self.epochs[epoch].0);
            base_grant(repo, branch, epoch, topic, validity, vec![])
        }

        fn access(&self, epoch: usize) -> Access {
            let k_read = self.epochs[epoch].1.clone();
            Access::issue(&self.admin, self.grant(epoch), k_read, Some(&self.member)).unwrap()
        }

        fn open(&self, store: MemoryStore) -> Client<MemoryStore> {
            let admin = Access::admin(&self.admin, self.grant(0)).unwrap();
            let access = [self.access(0), admin];
            Client::open(store, self.branch.clone(), &access, Settings::default()).unwrap()
        }
    }

    fn update(client: &mut Client<MemoryStore>, request: &str) -> CommitRecord {
        let id = client.update(request, &QueryBudget::unlimited()).unwrap();
        client.record(&id.unwrap()).unwrap()
    }

    fn admit(client: &mut Client<MemoryStore>, record: &CommitRecord) {
        let topic = (record.epoch, record.topic);
        let sealed = record.sealed.clone();
        let scope = client.scope(record.epoch);
        let opened = sealed.open(&client.topics[&topic].k_read, &scope).unwrap();
        let held = Held {
            topic,
            sealed,
            opened,
        };
        client.admit(held, &mut Changes::default()).unwrap();
        client.refresh().unwrap();
    }

    #[test]
    fn invented_announcements_do_not_fill_the_memory() {
        let keys = Keys::new();
        let mut client = keys.open(MemoryStore::default());
        let topic = client.topics.values_mut().next().unwrap();
        let first = CommitId::random();
        topic.announce(first, [0; 32]);
        for _ in 0..MAX_ANNOUNCED + 9 {
            topic.announce(CommitId::random(), [0; 32]);
        }
        topic.announce(first, [1; 32]);
        assert_eq!(topic.wanted.len(), MAX_ANNOUNCED);
        assert_eq!(topic.wanted[&first].len(), 2);
    }

    /// Whoever can read a commit can seal it again, and then it has another id that
    /// later commits may name. A client needs both to read its store again.
    #[test]
    fn a_commit_sealed_twice_is_read_again_in_every_order() {
        let keys = Keys::new();
        let k_read = &keys.epochs[0].1;
        let mut a = keys.open(MemoryStore::default());
        let mut b = keys.open(MemoryStore::default());
        let one = update(&mut a, "INSERT DATA { <urn:s> <urn:p> 1 }");
        let two = update(&mut a, "INSERT DATA { <urn:s> <urn:p> 2 }");
        let scope = a.scope(Epoch(0));
        let context = BlockContext {
            repo: scope.repo,
            branch: scope.branch,
            epoch: scope.epoch,
            kind: ObjectKind::Commit,
        };
        let opened = two.sealed.open(k_read, &scope).unwrap();
        let plain = opened.commit().unwrap().encode();
        admit(&mut b, &one);

        // Which of two ids is settled first can depend on which one is lower.
        for lower in [true, false] {
            let id = |record: &CommitRecord| record.sealed.id().unwrap();
            let mut again = two.clone();
            while id(&again) == id(&two) || (id(&again) < id(&two)) != lower {
                let object = ObjectId::random();
                again.sealed.commit = seal_object(k_read, &context, &object, &plain).unwrap();
            }
            let mut b = keys.open(b.store.clone());
            admit(&mut b, &again);
            let three = update(&mut b, "INSERT DATA { <urn:s> <urn:p> 3 }");
            admit(&mut b, &two);

            let commits = [&one, &two, &again, &three];
            for order in 0..256 {
                let order = [order % 4, order / 4 % 4, order / 16 % 4, order / 64];
                if (0..4).any(|i| !order.contains(&i)) {
                    continue;
                }
                let mut c = keys.open(MemoryStore::default());
                order.iter().for_each(|i| admit(&mut c, commits[*i]));
                for _ in 0..2 {
                    assert_eq!(c.graph().len(), 3, "{order:?}");
                    assert_eq!(c.frontier(), b.frontier(), "{order:?}");
                    assert!(c.gaps().is_empty(), "{order:?}");
                    c = keys.open(c.store.clone());
                }
            }
        }
    }

    /// An envelope identity names one change for ever, also if that change stopped
    /// counting and left no trace in the dataset.
    #[test]
    fn a_lost_edit_keeps_its_sequence_number() {
        let keys = Keys::new();
        let mut a = keys.open(MemoryStore::default());
        let mut b = keys.open(MemoryStore::default());
        let one = update(&mut a, "INSERT DATA { <urn:s> <urn:p> 1 }");
        a.acknowledged.insert(one.sealed.id().unwrap());
        admit(&mut b, &one);
        let lost = update(&mut b, "DELETE DATA { <urn:s> <urn:p> 1 }");

        let publishers = vec![keys.member.public().to_bytes()];
        let policy = HistoryPolicy::ForwardOnly;
        let id = a.begin_epoch(&keys.access(1), publishers, policy).unwrap();
        b.import(&keys.access(1)).unwrap();
        admit(&mut b, &a.record(&id).unwrap());
        assert_eq!(b.lost_writes().unwrap().len(), 1);

        let next = update(&mut b, "INSERT DATA { <urn:s> <urn:p> 2 }");
        let (lost, next) = (lost.own.unwrap(), next.own.unwrap());
        assert_eq!(next.replica, lost.replica);
        assert_eq!(next.sequence, lost.sequence + 1);
    }
}
