//! The local side of a client: what it holds, what counts, and queries.

use crate::access::Access;
use crate::check::SnapshotCheck;
use crate::dataset::Dataset;
use crate::held::HeldCommits;
use crate::record::{
    commit_name, comparison_name, is_commit, is_comparison, BaseRecord, ClientRecord, CommitRecord,
    ComparisonRecord, Used, BASE, CLIENT,
};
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
    Rejection, Repo, RepoLimits, SealedCommit, Skipped, Snapshot, Status,
};
use sparq_e2ee_ng::sign::{SecretSigningKey, PUBLIC_KEY_LEN};
use sparq_engine::{QueryBudget, QueryResult};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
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
    /// Blocks held per epoch while their commit is incomplete, in bytes, and as many again
    /// while a client without epoch 0 fetches the snapshot to start from. 40 MiB are enough
    /// for every valid commit; with less, one that does not fit is asked for until the
    /// connection allows no more requests. A snapshot has to fit, too.
    pub max_inbox_bytes: usize,
    /// Commits held while a parent is missing.
    pub repo: RepoLimits,
    /// The largest snapshot to start from.
    pub snapshot: ObjectLimits,
    /// Whether [`Client::sync`] drops the history before an epoch once the snapshot that the
    /// epoch begins with turns out to say the same. See [`Client::pruned_to`].
    pub prune: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            max_inbox_bytes: 128 << 20,
            repo: RepoLimits::default(),
            snapshot: ObjectLimits::default(),
            prune: false,
        }
    }
}

/// How far a result can be from the branch as others see it. If nothing is set,
/// nothing is **known** to be missing: a broker can withhold a commit without a
/// trace, and other members may have commits they did not publish yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gaps {
    /// Commits that are named by a member's commit or signed announcement, but are
    /// not here, and what builds on them is held back. While a sync is under way, also
    /// those that came with it.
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

/// How many of them to still look for on another connection. The rest is announced
/// there again, if it exists.
pub(crate) const MAX_PENDING: usize = 1 << 10;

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
    /// For the blocks of a snapshot that find no room in `inbox`.
    pub(crate) snapshots: Inbox,
    /// The commits the inbox looks for, and who announced them.
    pub(crate) wanted: BTreeMap<CommitId, BTreeSet<[u8; PUBLIC_KEY_LEN]>>,
    /// Commits that were taken in and are not stored, since they do not count.
    pub(crate) settled: HashSet<CommitId>,
    /// Blocks that were fetched.
    pub(crate) seen: HashSet<BlockId>,
}

impl Topic {
    fn new(k_read: Secret32, grant: PublicGrant, [inbox, snapshots]: [Inbox; 2]) -> Self {
        Topic {
            k_read,
            grant,
            writer: None,
            inbox,
            snapshots,
            wanted: BTreeMap::new(),
            settled: HashSet::new(),
            seen: HashSet::new(),
        }
    }

    /// What a broker takes uploads for.
    pub(crate) fn admitted(&self) -> Option<(&AdmissionGrant, &SecretSigningKey)> {
        let writer = self.writer.as_ref()?;
        Some((writer.admission.as_ref()?, &writer.key))
    }

    pub(crate) fn want(&mut self, id: CommitId) -> &mut BTreeSet<[u8; PUBLIC_KEY_LEN]> {
        self.settled.remove(&id);
        self.inbox.want(id);
        self.wanted.entry(id).or_default()
    }

    /// Look for a commit because `publisher` announced it. Returns whether there is room.
    #[must_use]
    pub(crate) fn announce(&mut self, id: CommitId, publisher: [u8; PUBLIC_KEY_LEN]) -> bool {
        let room = self.wanted.len() < MAX_ANNOUNCED || self.wanted.contains_key(&id);
        if room {
            self.want(id).insert(publisher);
        }
        room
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
    /// Whether it is a transition, as soon as `content` is known.
    pub(crate) transition: bool,
    /// Whether it is stored with a snapshot.
    pub(crate) snapshot: bool,
}

/// A commit in memory. It is stored once it counts, and a transition also if it lost, as
/// it may win later.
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

    /// Where its parents are.
    pub(crate) fn parent_topic(&self) -> TopicKey {
        let transition = self.opened.transition();
        transition.map_or(self.topic, |t| (t.old_epoch, t.old_topic))
    }
}

/// What admitting commits led to.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    pub(crate) accepted: BTreeSet<CommitId>,
    pub(crate) superseded: BTreeSet<CommitId>,
    pub(crate) rejected: Vec<(CommitId, Rejection)>,
    /// How many commits were settled, also again.
    pub(crate) settled: usize,
}

/// A member's replica of one encrypted branch.
///
/// It keeps the sealed commits in a [`Store`], and in memory the dataset they lead
/// to. Queries and edits are local; only [`Self::sync`] talks to a broker.
pub struct Client<S> {
    pub(crate) store: S,
    pub(crate) settings: Settings,
    pub(crate) branch: Branch,
    pub(crate) admin: Option<SecretSigningKey>,
    /// The epochs of this branch that the admin gave access to.
    grants: BTreeSet<TopicKey>,
    pub(crate) topics: BTreeMap<TopicKey, Topic>,
    /// `None` until a member without epoch 0 has found where to start.
    pub(crate) repo: Option<Repo>,
    pub(crate) data: Materialized<Dataset>,
    /// If commits were admitted that `data` does not take into account yet: those that count.
    behind: Option<BTreeSet<CommitId>>,
    pub(crate) kept: HashMap<CommitId, Kept>,
    /// Blocks that need not be fetched again: those of `kept`, and of snapshots that were
    /// compared.
    pub(crate) kept_blocks: HashSet<BlockId>,
    pub(crate) held: HeldCommits,
    /// Found no room in the quarantine; to be admitted again.
    pub(crate) evicted: BTreeMap<CommitId, TopicKey>,
    /// Whether a commit counts, if that is known. One that waits for a parent is not
    /// in it.
    verdicts: HashMap<ContentId, bool>,
    /// Commits to fetch again although they are settled, and where: a stored one names
    /// them, and the store cannot be read again without them.
    pub(crate) unstored: BTreeMap<CommitId, TopicKey>,
    /// What own commits contain.
    pub(crate) own_contents: HashSet<ContentId>,
    /// Own replica ids under which a commit is known that this store did not make.
    pub(crate) shared: BTreeSet<ReplicaId>,
    /// Transitions that count or did.
    pub(crate) transitions: BTreeMap<CommitId, EpochTransition>,
    /// Transitions that this client can start from once it has their snapshot.
    pub(crate) entries: BTreeMap<CommitId, Held>,
    /// The transition that this client started from, if any.
    pub(crate) start: Option<CommitId>,
    /// Where the history in the store begins, if something was dropped from it.
    pub(crate) base: Option<BaseRecord>,
    /// The other transitions with a snapshot, unless this client made them.
    pub(crate) snapshots: BTreeMap<CommitId, SnapshotCheck>,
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
        let (mut snapshots, mut compared) = (BTreeMap::new(), HashSet::new());
        let mut base = None;
        for name in store.names().map_err(Error::StoreIo)? {
            known |= name == CLIENT;
            if name == BASE {
                let bytes = store.read(BASE).map_err(Error::StoreIo)?;
                let record = BaseRecord::decode(&bytes);
                base = Some(record.map_err(|_| Error::Store("the base record is damaged"))?);
            }
            if is_comparison(&name) {
                let bytes = store.read(&name).map_err(Error::StoreIo)?;
                // One that is damaged is made again.
                if let Ok(record) = ComparisonRecord::decode(&bytes) {
                    snapshots.insert(record.commit, record.check);
                    compared.extend(record.blocks);
                }
            }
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
        if base
            .as_ref()
            .is_some_and(|base| !kept.contains_key(&base.at))
        {
            return Err(Error::Store(
                "the commit that the history starts with is damaged",
            ));
        }
        let dataset = Dataset::new(CrdtDataset::new(&trust.repo, &trust.branch));
        let mut client = Client {
            store,
            settings,
            branch,
            admin: None,
            grants: BTreeSet::new(),
            topics: BTreeMap::new(),
            repo: None,
            data: Materialized::new(dataset),
            behind: None,
            kept_blocks: kept
                .values()
                .flat_map(|k: &Kept| k.blocks.iter().copied())
                .chain(compared)
                .collect(),
            kept,
            held: HeldCommits::default(),
            evicted: BTreeMap::new(),
            verdicts: HashMap::new(),
            unstored: BTreeMap::new(),
            own_contents: HashSet::new(),
            shared: base.iter().flat_map(|b| &b.shared).cloned().collect(),
            transitions: BTreeMap::new(),
            entries: BTreeMap::new(),
            start: base.as_ref().and_then(|b| b.unchecked),
            base,
            snapshots,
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
        self.grants.insert((grant.epoch, topic));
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
        let inboxes = [(); 2].map(|()| self.new_inbox(key.0, k_read));
        let topic = self.topics.entry(key);
        let topic = topic.or_insert_with(|| Topic::new(k_read.clone(), grant.clone(), inboxes));
        if topic.k_read.expose() != k_read.expose() {
            return Err(schema("another read secret is known for this topic"));
        }
        if grant.validity.not_after >= topic.grant.validity.not_after {
            topic.grant = grant.clone();
            topic.writer = writer.or(topic.writer.take());
        }
        Ok(())
    }

    pub(crate) fn new_inbox(&self, epoch: Epoch, k_read: &Secret32) -> Inbox {
        let BranchTrust { repo, branch, .. } = self.branch.trust;
        let mut inbox = Inbox::new(repo, branch, self.settings.max_inbox_bytes);
        inbox.add_read_secret(epoch, k_read.clone());
        inbox
    }

    /// Free what the topics of earlier epochs hold.
    pub(crate) fn forget_topics_before(&mut self, epoch: Epoch) {
        let old = self.topics.iter().filter(|(key, _)| key.0 < epoch);
        let old = old.map(|(key, topic)| {
            let inboxes = [(); 2].map(|()| self.new_inbox(key.0, &topic.k_read));
            (*key, inboxes)
        });
        for (key, [inbox, snapshots]) in old.collect::<Vec<_>>() {
            if let Some(topic) = self.topics.get_mut(&key) {
                (topic.inbox, topic.snapshots) = (inbox, snapshots);
                topic.wanted.clear();
                topic.settled.clear();
                topic.seen.clear();
            }
        }
    }

    /// Fetch everything again that was listed, because what came before could not be
    /// placed.
    pub(crate) fn start_topics_over(&mut self) {
        for key in self.topics.keys().copied().collect::<Vec<_>>() {
            let k_read = self.topics.get(&key).map(|t| t.k_read.clone());
            let snapshots = k_read.map(|k_read| self.new_inbox(key.0, &k_read));
            if let (Some(topic), Some(snapshots)) = (self.topics.get_mut(&key), snapshots) {
                topic.snapshots = snapshots;
                topic.seen.clear();
                topic.settled.clear();
                topic.inbox.retry();
            }
        }
    }

    // preflight-allow: guard-untested — tests/crash.rs fails without it, by behaviour
    pub(crate) fn check_usable(&self) -> Result<(), Error> {
        if self.failed {
            let why = "an earlier write failed; open the client again";
            return Err(Error::StoreIo(io::Error::other(why)));
        }
        Ok(())
    }

    /// Done once every edit so far is on disk. That is at once, unless the [`Store`] writes
    /// [later](Store::persisted): then wait for this before you tell the user that an edit
    /// is saved. [`Self::sync_async`] waits for it before it publishes one.
    pub fn persisted(&self) -> impl Future<Output = Result<(), Error>> + 'static + use<S> {
        let written = self.store.persisted();
        async move { written.await.map_err(Error::StoreIo) }
    }

    /// Write a record. After a failure, what is stored is unknown.
    pub(crate) fn save(&mut self, name: &str, bytes: &[u8], durable: bool) -> Result<(), Error> {
        self.check_usable()?;
        let written = self.store.write(name, bytes, durable);
        self.failed = written.is_err();
        written.map_err(Error::StoreIo)
    }

    /// Remove a record. After a failure, what is stored is unknown.
    pub(crate) fn remove(&mut self, name: &str) -> Result<(), Error> {
        self.check_usable()?;
        let removed = self.store.remove(name);
        self.failed = removed.is_err();
        removed.map_err(Error::StoreIo)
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
        // Parents first, so that none has to wait in quarantine without need.
        found.sort_by_key(|held| (held.content().map(|(clock, _)| clock), held.opened.id()));
        for held in &found {
            let (id, transition) = (held.opened.id(), held.opened.transition().is_some());
            let (Some(kept), Some(content)) = (self.kept.get_mut(&id), held.content()) else {
                continue;
            };
            kept.transition = transition;
            if kept.own.is_some() {
                self.own_contents.insert(content.1);
            }
            if let Some(counts) = self.judged(&id) {
                if let Some(kept) = self.kept.get_mut(&id) {
                    kept.content = Some(content);
                }
                self.verdicts.insert(content.1, counts);
                self.transitions
                    .extend(held.opened.transition().map(|t| (id, t.clone())));
            }
        }
        found.retain(|held| self.judged(&held.opened.id()).is_none());
        if self.repo.is_none() {
            if let Some(at) = self.base.as_ref().map(|base| base.at) {
                let Some(held) = found.iter().find(|held| held.opened.id() == at) else {
                    // There is no access to its epoch yet.
                    return Ok(());
                };
                let repo = self.join_at(held);
                let repo = repo.ok_or(Error::Store("the history starts with a bad snapshot"))?;
                self.start_at(held, repo);
            } else if let Some(first) = &self.branch.first {
                let repo = Repo::new(self.branch.trust, first.clone(), self.settings.repo)?;
                self.repo = Some(repo);
            } else {
                let entries = found.iter().filter(|held| self.is_entry(held));
                self.entries = entries
                    .map(|held| (held.opened.id(), held.clone()))
                    .collect();
                if self.enter()? {
                    return Ok(());
                }
            }
        }
        if self.repo.is_some() {
            self.admit(found, &mut Changes::default())?;
            self.drop_before_base()?;
        }
        self.refresh()
    }

    /// Follow the history from a transition on.
    fn start_at(&mut self, held: &Held, repo: Repo) {
        let id = held.opened.id();
        self.repo = Some(repo);
        self.transitions
            .extend(held.opened.transition().map(|t| (id, t.clone())));
        self.verdicts
            .extend(held.content().map(|(_, content)| (content, true)));
    }

    /// Whether this is a transition that a client can start from that does not have the
    /// history before it.
    pub(crate) fn is_entry(&self, held: &Held) -> bool {
        let (opened, admin) = (&held.opened, &self.branch.trust.admin);
        let Some(topic) = self.topics.get(&held.topic) else {
            return false;
        };
        let may_start = match self.base {
            // It starts where its history does, unless that lost.
            Some(_) => self.repo.is_some(),
            None => self.branch.first.is_none(),
        };
        may_start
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
            self.start_at(&held, repo);
            self.start = Some(id);
            self.entries.clear();
            self.keep_start(held)?;
            // What is here already can be placed now.
            self.load()?;
            return Ok(true);
        }
        Ok(false)
    }

    /// The snapshot in a transition that is here with it. `None` if it is unusable.
    pub(crate) fn open_snapshot(&self, held: &Held) -> Option<Snapshot> {
        let topic = self.topics.get(&held.topic)?;
        let object = held.sealed.snapshot.as_ref()?;
        let limits = self.settings.snapshot;
        let opened = held.opened.open_snapshot(&topic.k_read, object, limits);
        opened.ok()
    }

    /// `None` if the admin's snapshot is unusable.
    fn join_at(&self, held: &Held) -> Option<Repo> {
        let snapshot = self.open_snapshot(held)?;
        let limits = self.settings.repo;
        Repo::join_transition(self.branch.trust, &held.opened, snapshot, limits).ok()
    }

    /// Take commits into the history, and store what counts. In the end the history has
    /// all that is here and that it can use, whatever the order.
    pub(crate) fn admit(&mut self, commits: Vec<Held>, changes: &mut Changes) -> Result<(), Error> {
        let before = changes.settled;
        self.behind.get_or_insert_default();
        for held in commits {
            self.admit_one(held, changes)?;
        }
        self.recall(changes.settled > before, changes)?;
        self.want_missing();
        let rival = self.repo.as_ref().and_then(Repo::rebuild_required);
        if let Some(rival) = rival {
            // It takes the place of the transition this client started from.
            let entry = self
                .first_entry(rival)?
                .map(|held| (held.opened.id(), held));
            let known = |(id, _): &(CommitId, Held)| self.entries.contains_key(id);
            if !entry.as_ref().is_some_and(known) {
                self.entries = entry.into_iter().collect();
            }
        }
        Ok(())
    }

    /// `transition`, or the first one after it that this client can start from.
    fn first_entry(&self, mut transition: CommitId) -> Result<Option<Held>, Error> {
        let mut tried = BTreeSet::new();
        while tried.insert(transition) {
            let held = self.find(&transition)?;
            if let Some(held) = held.filter(|held| self.is_entry(held)) {
                return Ok(Some(held));
            }
            let Some(topic) = self.transitions.get(&transition).map(|t| t.new_topic) else {
                break;
            };
            // Some may wait for ancestors that nobody has any more.
            let held = self.held.iter();
            let held = held.filter_map(|(id, held)| Some((id, held.opened.transition()?)));
            let known = self.transitions.iter().chain(held);
            let mut next = Vec::new();
            for (id, _) in known.filter(|(_, t)| t.old_topic == topic) {
                next.extend(
                    self.find(id)?
                        .and_then(|held| Some((held.content()?.1, *id))),
                );
            }
            // Of competing ones, the smallest counts.
            let Some((_, id)) = next.into_iter().min() else {
                break;
            };
            transition = id;
        }
        Ok(None)
    }

    /// Admit again what the history lacks although it is here. It forgets commits that come
    /// too late, and a transition that is learnt later can need them after all; it does not
    /// remember every id of a commit that was sealed more than once; and it may have had no
    /// `room` for some.
    fn recall(&mut self, mut room: bool, changes: &mut Changes) -> Result<(), Error> {
        let mut tried = BTreeSet::new();
        loop {
            let Some(repo) = &self.repo else {
                return Ok(());
            };
            let here = |id: &CommitId| !tried.contains(id) && self.is_here(id);
            let evicted = self.evicted.keys().copied().filter(|_| room);
            let Some(id) = repo.missing().chain(evicted).find(here) else {
                return Ok(());
            };
            tried.insert(id);
            let Some(held) = self.find(&id)? else {
                continue;
            };
            let before = changes.settled;
            self.evicted.remove(&id);
            self.admit_one(held, changes)?;
            if changes.settled > before {
                // Now there is more room, and others can be placed.
                room = true;
                tried.clear();
            }
        }
    }

    /// Whether [`Self::find`] would find a commit.
    fn is_here(&self, id: &CommitId) -> bool {
        let kept = || self.kept.get(id).map(|k| &k.topic);
        self.held.contains(id) || kept().is_some_and(|topic| self.topics.contains_key(topic))
    }

    pub(crate) fn find(&self, id: &CommitId) -> Result<Option<Held>, Error> {
        if let Some(held) = self.held.get(id) {
            return Ok(Some(held.clone()));
        }
        let Some(kept) = self.kept.get(id) else {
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

    fn admit_one(&mut self, held: Held, changes: &mut Changes) -> Result<(), Error> {
        self.look_for_other_store(&held)?;
        let Some(repo) = &mut self.repo else {
            return Ok(());
        };
        let id = held.opened.id();
        let waiting = repo.quarantined();
        let report = repo.admit(held.opened.clone());
        if let (Some(kept), Some(content)) = (self.kept.get_mut(&id), held.content()) {
            kept.content = Some(content);
        }
        changes.settled += report.accepted.len()
            + report.superseded.len()
            + report.rejected.len()
            + report.before_base.len();
        self.held.insert(id, held);
        // When several sealings wait for the same parents, admission reports
        // only the one that enters the history. All copies of that content
        // have the same parents and leave quarantine together.
        let mut released = HashSet::new();
        if repo.quarantined() < waiting {
            for id in report.accepted.iter().chain(&report.superseded) {
                if repo.contains(id) {
                    if let Some((_, content)) = self.held.get(id).and_then(Held::content) {
                        released.insert(content);
                    }
                }
            }
        }
        for &id in &report.superseded {
            let is_transition = self.settle(id, false);
            changes.accepted.remove(&id);
            changes.superseded.insert(id);
            let new = is_transition && !self.is_copy_of_stored(&id);
            if self.base.is_some() && !self.is_in_history(&id) {
                let kept = is_transition && self.kept.contains_key(&id);
                if let Some(held) = self.held.get(&id).filter(|_| new || kept) {
                    self.keep_lost(held.clone())?;
                }
            } else if new || self.kept.contains_key(&id) {
                // Without its ancestors nobody could tell this again, and a transition may
                // still win.
                self.keep_with_parents(id)?;
            }
        }
        for id in report.accepted {
            self.settle(id, true);
            changes.superseded.remove(&id);
            changes.accepted.insert(id);
            self.behind.get_or_insert_default().insert(id);
            self.keep_with_parents(id)?;
        }
        for id in report.before_base {
            self.settle_before_base(&id);
            self.held.forget(&id);
        }
        for (id, why) in report.rejected {
            self.note_verdict(&id, false);
            self.held.forget(&id);
            changes.rejected.push((id, why));
        }
        let evicted = (report.status == Status::Evicted).then_some(id);
        for id in report.evicted.into_iter().chain(evicted) {
            self.evict(id);
        }
        if self.unstored.remove(&id).is_some() {
            self.keep_with_parents(id)?;
        }
        // Keep a superseded commit while the history can still count it.
        // Leave aliases available to keep_with_parents until the whole
        // report has been processed.
        if let Some(repo) = &self.repo {
            for id in report.superseded {
                if !repo.contains(&id) {
                    self.held.forget(&id);
                }
            }
            let mut unused = Vec::new();
            if report.status != Status::Quarantined
                && (!repo.contains(&id) || self.kept.contains_key(&id))
            {
                unused.push(id);
            }
            if !released.is_empty() {
                let copies = self.held.iter().filter(|(id, held)| {
                    !repo.contains(id) && held.content().is_some_and(|(_, c)| released.contains(&c))
                });
                unused.extend(copies.map(|(id, _)| *id));
            }
            for id in unused {
                if self.kept.contains_key(&id) {
                    self.held.forget(&id);
                } else {
                    self.held.release(id, &self.settings.repo);
                }
            }
        }
        Ok(())
    }

    /// Take note if this store does not know a commit that was made with the same replica
    /// id: another store was a copy of this one, or this one was replaced by an old copy.
    /// Only such commits are stored before they count.
    fn look_for_other_store(&mut self, held: &Held) -> Result<(), Error> {
        let (Some(commit), Some((_, content))) = (held.opened.commit(), held.content()) else {
            return Ok(());
        };
        let topic = self.topics.get(&held.topic);
        let writer = topic.and_then(|t| t.writer.as_ref());
        if writer.is_none_or(|w| w.key.public().to_bytes() != *commit.author.as_bytes())
            || self.own_contents.contains(&content)
        {
            return Ok(());
        }
        // What cannot be read uses up nothing.
        let Ok(Some(envelope)) = self.envelope(held.topic, &held.sealed) else {
            return Ok(());
        };
        let origin = envelope.origin();
        if *origin == self.replica || self.used.contains_key(origin) {
            self.shared.insert(origin.clone());
            self.keep(held.clone(), None)?;
        }
        Ok(())
    }

    /// There was no room for a commit.
    fn evict(&mut self, id: CommitId) {
        let Some(held) = self.held.forget(&id) else {
            return;
        };
        let author = held.opened.commit().map(|c| c.author);
        let can_count = held.opened.transition().is_some()
            || author.is_none_or(|key| self.can_publish(&held.topic, key.as_bytes()));
        if can_count {
            self.evicted.insert(id, held.topic);
        }
    }

    /// Whether a key belongs to a publisher of an epoch, as far as is known.
    fn can_publish(&self, (_, topic): &TopicKey, key: &[u8; PUBLIC_KEY_LEN]) -> bool {
        let first = self.branch.first.iter();
        let first = first.map(|f| (f.topic, f.publishers.contains(key)));
        let next = self.transitions.values();
        let next = next.map(|t| (t.new_topic, t.new_publishers.contains(key)));
        let mut known = first.chain(next).filter(|(t, _)| t == topic).peekable();
        known.peek().is_none() || known.any(|(_, publishes)| publishes)
    }

    fn is_in_history(&self, id: &CommitId) -> bool {
        self.repo.as_ref().is_some_and(|repo| repo.contains(id))
    }

    /// Whether another sealing of the same commit is stored.
    fn is_copy_of_stored(&self, id: &CommitId) -> bool {
        let content = self.held.get(id).and_then(Held::content);
        self.kept.values().any(|kept| kept.content == content)
    }

    /// Look for what the history lacks and is not here either, where it has to be.
    fn want_missing(&mut self) {
        let Some(repo) = &self.repo else {
            return;
        };
        let missing: HashSet<CommitId> = repo.missing().filter(|id| !self.is_here(id)).collect();
        if missing.is_empty() {
            return;
        }
        for (_, held) in self.held.iter() {
            let Some(topic) = self.topics.get_mut(&held.parent_topic()) else {
                continue;
            };
            for parent in held.opened.commit().iter().flat_map(|c| &c.parents) {
                if missing.contains(parent) && !topic.wanted.contains_key(parent) {
                    topic.want(*parent);
                }
            }
        }
    }

    /// Note whether a commit counts. Returns whether it is a transition that was held.
    fn settle(&mut self, id: CommitId, counts: bool) -> bool {
        self.note_verdict(&id, counts);
        let Some(held) = self.held.get(&id) else {
            return false;
        };
        let Some(transition) = held.opened.transition() else {
            return false;
        };
        // With its snapshot at hand, it is an own one.
        let names_snapshot = held.opened.commit().is_some_and(|c| c.snapshot.is_some());
        if names_snapshot && held.sealed.snapshot.is_none() {
            let check = self.snapshots.entry(id);
            check.or_insert(SnapshotCheck::Pending);
        }
        self.transitions.insert(id, transition.clone());
        true
    }

    fn note_verdict(&mut self, id: &CommitId, counts: bool) {
        if let Some(content) = self.content_of(id) {
            self.verdicts.insert(content, counts);
        }
    }

    fn content_of(&self, id: &CommitId) -> Option<ContentId> {
        let kept = || self.kept.get(id)?.content;
        let content = self.held.get(id).and_then(Held::content).or_else(kept);
        content.map(|(_, content)| content)
    }

    /// Note what is known about a commit from before the snapshot that the history starts
    /// with. If an edit has an effect, that is in the snapshot.
    fn settle_before_base(&mut self, id: &CommitId) {
        let (Some(content), Some(repo)) = (self.content_of(id), &self.repo) else {
            return;
        };
        let transition = self.held.get(id).and_then(|held| held.opened.transition());
        if let Some(transition) = transition {
            self.transitions.insert(*id, transition.clone());
        }
        let counts = repo.is_before_base(&content);
        self.verdicts.entry(content).or_insert(counts);
    }

    /// Store a commit, and its ancestors that are only held: other sealings of commits
    /// that count, or commits that came too late. The history cannot be read again
    /// without them.
    fn keep_with_parents(&mut self, id: CommitId) -> Result<(), Error> {
        let (mut work, mut waiting, mut named) = (vec![id], Vec::new(), Vec::new());
        while let Some(id) = work.pop() {
            let Some(held) = self.held.take(&id) else {
                continue;
            };
            let parents = held.opened.commit().map(|c| &c.parents[..]);
            work.extend(parents.into_iter().flatten());
            named.extend(work.iter().map(|id| (*id, held.parent_topic())));
            let settled = |(_, content)| self.verdicts.contains_key(&content);
            if held.content().is_some_and(settled) {
                self.keep(held, None)?;
            } else {
                // It still waits for a parent of its own.
                self.keep(held.clone(), None)?;
                waiting.push(held);
            }
        }
        for held in waiting {
            self.held.insert(held.opened.id(), held);
        }
        for (id, topic) in named {
            if !self.is_here(&id) {
                self.unstored.insert(id, topic);
            }
        }
        Ok(())
    }

    /// Store a commit, unless it is.
    pub(crate) fn keep(&mut self, held: Held, own: Option<Used>) -> Result<(), Error> {
        if self.kept.contains_key(&held.opened.id()) {
            return Ok(());
        }
        let durable = own.is_some();
        self.store_commit(held, own, durable)
    }

    fn store_commit(&mut self, held: Held, own: Option<Used>, durable: bool) -> Result<(), Error> {
        let id = held.opened.id();
        let (content, transition) = (held.content(), held.opened.transition().is_some());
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
        if let Some((_, content)) = content.filter(|_| own) {
            self.own_contents.insert(content);
        }
        self.save(&commit_name(&id, own), &record.encode(), durable)?;
        let kept = Kept {
            content,
            transition,
            ..index(&record)
        };
        self.kept_blocks.extend(kept.blocks.iter().copied());
        self.kept.insert(id, kept);
        Ok(())
    }

    /// Store a transition with its snapshot. It may be stored without.
    pub(crate) fn keep_start(&mut self, held: Held) -> Result<(), Error> {
        let own = self.kept.remove(&held.opened.id()).and_then(|k| k.own);
        self.store_commit(held, own, true)
    }

    /// Start again at a transition that counts, or one after it, instead of the one this
    /// client started from, once its snapshot is here. Returns whether it did.
    pub(crate) fn replace_start(&mut self) -> Result<bool, Error> {
        if self
            .repo
            .as_ref()
            .and_then(Repo::rebuild_required)
            .is_none()
        {
            return Ok(false);
        }
        let mut ready = self
            .entries
            .iter()
            .filter(|(_, held)| held.sealed.snapshot.is_some());
        let Some(id) = ready.next().map(|(id, _)| *id) else {
            return Ok(false);
        };
        if let Some(held) = self.entries.remove(&id) {
            self.keep_start(held)?;
        }
        self.move_base(id)?;
        for id in std::mem::take(&mut self.snapshots).into_keys() {
            self.remove(&comparison_name(&id))?;
        }
        self.held.take_all();
        self.evicted.clear();
        self.unstored.clear();
        self.start_over()?;
        Ok(true)
    }

    /// Judge again what is stored.
    pub(crate) fn start_over(&mut self) -> Result<(), Error> {
        self.repo = None;
        self.entries.clear();
        self.verdicts.clear();
        self.transitions.clear();
        self.kept.values_mut().for_each(|k| k.content = None);
        self.load()
    }

    /// Bring the dataset up to the history.
    pub(crate) fn refresh(&mut self) -> Result<(), Error> {
        if let Some(repo) = &self.repo {
            self.data.update(repo)?;
            self.behind = None;
        }
        Ok(())
    }

    /// The same if a sync that waits or was given up admitted commits.
    pub(crate) fn catch_up(&mut self) -> Result<(), Error> {
        self.check_usable()?;
        match self.behind {
            Some(_) => self.refresh(),
            None => Ok(()),
        }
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

    /// Whether a stored commit counts. `None` as long as that is not known.
    pub(crate) fn verdict(&self, kept: &Kept) -> Option<bool> {
        self.verdicts.get(&kept.content?.1).copied()
    }

    /// Whether a stored commit is known to count.
    pub(crate) fn counts(&self, kept: &Kept) -> bool {
        self.verdict(kept) == Some(true)
    }

    pub(crate) fn snapshot_limits(&self) -> ObjectLimits {
        self.settings.snapshot
    }

    // ----- reading ---------------------------------------------------------

    /// Evaluate a SPARQL `SELECT` or `ASK` query over the local dataset. Nothing is
    /// sent anywhere: a query with `SERVICE` is an error.
    pub fn query(&self, sparql: &str, budget: &QueryBudget) -> Result<Answer, Error> {
        let at = self.frontier().ok_or(Error::NotReady)?.clone();
        let view = self.data.state().view();
        let result = view.query(sparql, budget).map_err(Error::Query)?;
        Ok(Answer {
            result,
            at,
            gaps: self.gaps(),
        })
    }

    /// The local dataset, for other entry points of the engine. Label what you derive
    /// from it with [`Self::frontier`] and [`Self::gaps`]. These entry points do not
    /// refuse `SERVICE`: if the engine is built with its `service` feature, such a query
    /// sends decrypted data to the endpoint it names.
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
        Gaps {
            missing: repo
                .missing()
                .chain(self.announced_by_members())
                .chain(self.evicted.keys().copied())
                .chain(self.behind.iter().flatten().copied())
                .collect(),
            skipped: self.data.skipped().iter().map(|(id, _)| *id).collect(),
            epoch_closed: !self.is_latest_epoch(),
        }
    }

    /// Commits of the current epoch that one of its publishers announced and that are not
    /// here.
    pub(crate) fn announced_by_members(&self) -> impl Iterator<Item = CommitId> + '_ {
        let authority = self.repo.as_ref().map(Repo::authority);
        let topic = authority.and_then(|a| Some((a, self.topics.get(&(a.epoch, a.topic))?)));
        topic.into_iter().flat_map(|(authority, topic)| {
            let by_member =
                |by: &BTreeSet<_>| by.iter().any(|key| authority.publishers.contains(key));
            let wanted = topic.wanted.iter();
            wanted
                .filter(move |(_, by)| by_member(by))
                .map(|(id, _)| *id)
        })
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
        !self.is_closed() && self.awaited_epochs().next().is_none()
    }

    /// Whether a transition out of the current epoch is known to exist, or said to.
    pub(crate) fn is_closed(&self) -> bool {
        self.repo.as_ref().is_none_or(|r| {
            r.draft(Vec::new()).is_err() || self.retired.contains(&r.authority().topic)
        })
    }

    /// Later epochs that there is access to, but whose transition was not placed yet. An
    /// epoch after a transition that lost is none of them.
    pub(crate) fn awaited_epochs(&self) -> impl Iterator<Item = &TopicKey> {
        let current = self.current_topic().map(|(epoch, _)| epoch);
        let begun = |topic| self.transitions.values().any(|t| t.new_topic == topic);
        let later = self.grants.iter().filter(move |g| Some(g.0) > current);
        later.filter(move |(_, topic)| !begun(*topic))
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
        transition: false,
        snapshot: record.sealed.snapshot.is_some(),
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
            self.open_with(store, Settings::default())
        }

        fn open_with(&self, store: MemoryStore, settings: Settings) -> Client<MemoryStore> {
            let admin = Access::admin(&self.admin, self.grant(0)).unwrap();
            let access = [self.access(0), admin];
            Client::open(store, self.branch.clone(), &access, settings).unwrap()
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
        client.admit(vec![held], &mut Changes::default()).unwrap();
        client.refresh().unwrap();
    }

    #[test]
    fn invented_announcements_do_not_fill_the_memory() {
        let keys = Keys::new();
        let mut client = keys.open(MemoryStore::default());
        let topic = client.topics.values_mut().next().unwrap();
        let first = CommitId::random();
        assert!(topic.announce(first, [0; 32]));
        for n in 1..MAX_ANNOUNCED + 9 {
            let room = topic.announce(CommitId::random(), [0; 32]);
            assert_eq!(room, n < MAX_ANNOUNCED);
        }
        assert!(topic.announce(first, [1; 32]));
        assert_eq!(topic.wanted.len(), MAX_ANNOUNCED);
        assert_eq!(topic.wanted[&first].len(), 2);

        // Some room is left on the next connection, even if a member signed them all.
        let member = keys.member.public().to_bytes();
        let ids: Vec<CommitId> = topic.wanted.keys().copied().collect();
        ids.iter()
            .for_each(|id| assert!(topic.announce(*id, member)));
        client.drop_hearsay(MAX_PENDING);
        let topic = client.topics.values().next().unwrap();
        assert_eq!(topic.wanted.len(), MAX_PENDING);
    }

    fn reseal(a: &Client<MemoryStore>, k_read: &Secret32, record: &CommitRecord) -> CommitRecord {
        let scope = a.scope(Epoch(0));
        let context = BlockContext {
            repo: scope.repo,
            branch: scope.branch,
            epoch: scope.epoch,
            kind: ObjectKind::Commit,
        };
        let opened = record.sealed.open(k_read, &scope).unwrap();
        let plain = opened.commit().unwrap().encode();
        let mut copy = record.clone();
        copy.sealed.commit = seal_object(k_read, &context, &ObjectId::random(), &plain).unwrap();
        copy
    }

    #[test]
    fn copies_leave_memory_when_their_parent_arrives() {
        let keys = Keys::new();
        let mut b = keys.open(MemoryStore::default());
        let mut other = keys.open(MemoryStore::default());
        let missing = update(&mut other, "INSERT DATA { <urn:s> <urn:p> 0 }");
        let waiting = update(&mut other, "INSERT DATA { <urn:s> <urn:p> 1 }");
        admit(&mut b, &waiting);

        for i in 0..3 {
            let mut a = keys.open(MemoryStore::default());
            let parent = update(&mut a, "INSERT DATA { <urn:s> <urn:p> 2 }");
            let child = update(&mut a, "INSERT DATA { <urn:s> <urn:p> 3 }");
            admit(&mut b, &child);
            for _ in 0..8 {
                admit(&mut b, &reseal(&a, &keys.epochs[0].1, &child));
            }
            assert_eq!(b.repo.as_ref().unwrap().quarantined(), 10);
            admit(&mut b, &parent);
            assert_eq!(b.repo.as_ref().unwrap().quarantined(), 1);
            assert_eq!(b.held.len(), 1, "round {i}");
            assert!(b.held.contains(&waiting.sealed.id().unwrap()));
            assert_eq!(b.kept.len(), 2 * (i + 1));
        }
        admit(&mut b, &missing);
        assert_eq!(b.held.len(), 0);
        assert_eq!(b.graph().len(), 4);
    }

    /// The child names a particular sealing of `two` and also waits for `late`.
    #[test]
    fn a_waiting_child_keeps_its_copy_until_both_parents_are_stored() {
        let keys = Keys::new();
        let mut a = keys.open(MemoryStore::default());
        let mut other = keys.open(MemoryStore::default());
        let late = update(&mut other, "INSERT DATA { <urn:s> <urn:p> 9 }");
        let one = update(&mut a, "INSERT DATA { <urn:s> <urn:p> 1 }");
        let two = update(&mut a, "INSERT DATA { <urn:s> <urn:p> 2 }");
        let again = reseal(&a, &keys.epochs[0].1, &two);

        // Either sealing can enter the history first when both wait for one.
        for (two, copy) in [(&two, &again), (&again, &two)] {
            let mut writer = keys.open(MemoryStore::default());
            for record in [&one, copy, &late] {
                admit(&mut writer, record);
            }
            let child = update(&mut writer, "INSERT DATA { <urn:s> <urn:p> 3 }");
            let id = copy.sealed.id().unwrap();
            for order in [
                &[&one, two, &child, copy][..],
                &[&one, two, copy, &child],
                &[&one, two, &child],
                &[two, copy, &child, &one],
            ] {
                let mut c = keys.open(MemoryStore::default());
                for record in order {
                    admit(&mut c, record);
                }
                if c.gaps().missing.contains(&id) {
                    admit(&mut c, copy);
                }
                admit(&mut c, &late);
                assert_eq!(c.held.len(), 0);
                let reopened = keys.open(c.store.clone());
                for client in [&c, &reopened] {
                    assert_eq!(client.frontier(), writer.frontier());
                    assert_eq!(
                        client.data.state().crdt().state(),
                        writer.data.state().crdt().state()
                    );
                    assert!(client.gaps().is_empty());
                    assert!(client.unstored.is_empty());
                    assert!(client.kept.contains_key(&id));
                }
            }
        }
    }

    /// A waiting commit can hold only so many copies, and they leave with it.
    #[test]
    fn copies_that_a_waiting_child_names_are_limited() {
        let keys = Keys::new();
        let mut writer = keys.open(MemoryStore::default());
        let mut parents = Vec::new();
        for i in 0..3 {
            let mut a = keys.open(MemoryStore::default());
            let request = format!("INSERT DATA {{ <urn:s> <urn:p> {i} }}");
            let parent = update(&mut a, &request);
            let copy = reseal(&a, &keys.epochs[0].1, &parent);
            admit(&mut writer, if i == 2 { &parent } else { &copy });
            parents.push((parent, copy));
        }
        let child = update(&mut writer, "INSERT DATA { <urn:s> <urn:p> 3 }");
        let [(a, a_copy), (b, b_copy), (late, _)] = &parents[..] else {
            unreachable!()
        };
        let stranger = {
            let mut other = keys.open(MemoryStore::default());
            update(&mut other, "INSERT DATA { <urn:s> <urn:p> 4 }");
            update(&mut other, "INSERT DATA { <urn:s> <urn:p> 5 }")
        };

        let mut settings = Settings::default();
        settings.repo.max_quarantined = 1;
        for evict in [false, true] {
            let mut c = keys.open_with(MemoryStore::default(), settings);
            for record in [a, b, &child, a_copy, b_copy] {
                admit(&mut c, record);
            }
            assert_eq!(c.held.len(), 2);
            if evict {
                admit(&mut c, &stranger);
                assert_eq!(c.held.len(), 1);
                assert!(c.held.contains(&stranger.sealed.id().unwrap()));
            } else {
                admit(&mut c, late);
                assert_eq!(c.held.len(), 0);
                assert_eq!(c.frontier(), writer.frontier());
                let missing = b_copy.sealed.id().unwrap();
                assert!(c.unstored.keys().eq([&missing]));
                admit(&mut c, b_copy);
                assert!(c.unstored.is_empty());
                assert!(keys.open(c.store.clone()).gaps().is_empty());
            }
        }
    }

    #[test]
    fn copies_that_a_waiting_child_names_are_limited_in_bytes() {
        let keys = Keys::new();
        let k_read = &keys.epochs[0].1;
        let mut a = keys.open(MemoryStore::default());
        let text = "x".repeat(10_000);
        let quads = (0..10).map(|i| format!("<urn:s> <urn:p> \"{i}{text}\" . "));
        let request = format!("INSERT DATA {{ {} }}", quads.collect::<String>());
        let big = update(&mut a, &request);
        let copies = [0; 9].map(|_| reseal(&a, k_read, &big));

        // One commit that names them all and one that never comes.
        let mut draft = a.repo.as_ref().unwrap().draft(vec![b"x".to_vec()]).unwrap();
        draft.parents = copies.iter().map(|c| c.sealed.id().unwrap()).collect();
        draft.parents.push(CommitId::random());
        draft.parents.sort();
        let child = CommitRecord {
            sealed: draft.seal(k_read, &keys.member).unwrap(),
            ..big.clone()
        };

        let mut settings = Settings::default();
        settings.repo.max_quarantined_bytes = 500_000;
        let mut c = keys.open_with(MemoryStore::default(), settings);
        for record in [&big, &child].into_iter().chain(&copies) {
            admit(&mut c, record);
        }
        let named = c.held.len() - 1;
        assert!((1..=4).contains(&named), "{named}");
        // One that is here already takes no more room when it comes again.
        copies.iter().for_each(|copy| admit(&mut c, copy));
        assert_eq!(c.held.len() - 1, named);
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
        admit(&mut b, &one);

        // Which of two ids is settled first can depend on which one is lower.
        for lower in [true, false] {
            let id = |record: &CommitRecord| record.sealed.id().unwrap();
            let mut again = two.clone();
            while id(&again) == id(&two) || (id(&again) < id(&two)) != lower {
                again = reseal(&a, k_read, &two);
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
                // A copy that nothing named yet was not kept.
                for id in c.gaps().missing {
                    let copy = commits.iter().find(|c| c.sealed.id().unwrap() == id);
                    admit(&mut c, copy.unwrap());
                }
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
