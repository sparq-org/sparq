//! The commit DAG of one branch.

use super::commit::{Body, CommitDraft, CommitScope, OpenedCommit, Rejection};
use super::snapshot::{epoch_topic, Closed, Covered};
use super::{BranchTrust, EpochAuthority, FrontierLabel, Snapshot};
use super::{DELTA_KIND, EPOCH_TRANSITION_KIND, MAX_PARENTS};
use crate::capability::PublicGrant;
use crate::epoch::{EpochTransition, HistoryPolicy};
use crate::error::{Error, Result};
use crate::ids::{AuthorKeyId, CommitId, ContentId, Epoch, ReadSecretDigest, Secret32, TopicId};
use crate::keyschedule::read_secret_digest;
use crate::sign::{SecretSigningKey, PUBLIC_KEY_LEN};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

/// Local memory bounds. They decide what a replica may have to fetch again,
/// never which commits are valid.
#[derive(Debug, Clone, Copy)]
pub struct RepoLimits {
    /// Commits held while a parent is missing. At least 1 to repair anything.
    pub max_quarantined: usize,
    /// Their approximate total size in bytes.
    pub max_quarantined_bytes: usize,
    /// Remembered ids of commits that do not count.
    pub max_remembered: usize,
}

impl Default for RepoLimits {
    fn default() -> Self {
        RepoLimits {
            max_quarantined: 4096,
            max_quarantined_bytes: 64 << 20,
            max_remembered: 1 << 16,
        }
    }
}

/// Where an admitted commit ended up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Part of the branch's history.
    Accepted,
    /// Already known, possibly under another [`CommitId`].
    Duplicate,
    /// Held until its missing parents arrive; see [`Repo::missing`].
    Quarantined,
    /// Not held: the quarantine is full, or its author is no publisher of its epoch
    /// as far as this replica knows. Admit its parents first, then retry.
    Evicted,
    /// Valid as far as it was checked, but it does not count: the transition that
    /// closed its epoch does not descend from it, or it lies below a transition that
    /// lost to a competing one. Its author can issue the change again.
    ///
    /// Also a transition that wins, but that this replica cannot adopt any more: see
    /// [`Repo::rebuild_required`].
    Superseded,
    /// It is from an epoch before the base snapshot's and was not judged. The
    /// snapshot already contains it if it counts, so there is nothing to issue again.
    BeforeBase,
    /// It can never be part of the branch.
    Rejected(Rejection),
}

/// What one [`Repo::admit`] changed, including commits it released from
/// quarantine and commits a transition took out of the history again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The outcome for the commit passed in.
    pub status: Status,
    /// Commits that now count. Some may have counted before: one transition can take
    /// them out and the next one bring them back.
    pub accepted: Vec<CommitId>,
    /// Commits that were rejected.
    pub rejected: Vec<(CommitId, Rejection)>,
    /// Commits that do not count (any more).
    pub superseded: Vec<CommitId>,
    /// Commits from before the base snapshot, which were not judged
    /// ([`Status::BeforeBase`]).
    pub before_base: Vec<CommitId>,
    /// Commits that are not held, or not any more ([`Status::Evicted`]).
    pub evicted: Vec<CommitId>,
}

impl Report {
    fn new(status: Status) -> Self {
        Report {
            status,
            accepted: Vec::new(),
            rejected: Vec::new(),
            superseded: Vec::new(),
            before_base: Vec::new(),
            evicted: Vec::new(),
        }
    }
}

/// The transition commit an epoch starts with; `None` for epoch 0.
type Root = Option<ContentId>;

struct Node {
    id: CommitId,
    root: Root,
    clock: u64,
    author: AuthorKeyId,
    parents: Vec<ContentId>,
    payloads: Result<Vec<Vec<u8>>>,
}

struct EpochInfo {
    authority: EpochAuthority,
    /// Admitted transitions out of this epoch. The smallest one wins.
    successors: BTreeSet<ContentId>,
}

/// Everything at or before a snapshot. Empty for a full history.
#[derive(Default)]
struct Base {
    root: Root,
    /// Clock and id of each covered commit of the snapshot's epoch.
    covered: HashMap<ContentId, (u64, CommitId)>,
    frontier: BTreeSet<ContentId>,
    /// The epochs before the snapshot's.
    closed: Vec<Closed>,
    snapshot: Option<Snapshot>,
}

/// A commit whose place in the DAG is not settled.
struct Entry {
    body: Box<Body>,
    /// Parents that are known, but not by the id this commit uses for them.
    aliases: BTreeMap<CommitId, ContentId>,
}

struct Waiting {
    entry: Entry,
    missing: BTreeSet<CommitId>,
    age: u64,
    cost: usize,
}

enum Settled {
    Known {
        content: ContentId,
        status: Status,
    },
    Rejected(Rejection),
    /// For good: it, or what it builds on, lost to a transition.
    Superseded,
    /// Superseded unless another transition counts it after all.
    Late,
    BeforeBase,
}

enum Placed {
    Settled(Settled),
    Waiting(Entry, BTreeSet<CommitId>),
}

enum Step {
    Place(CommitId, Entry),
    Settle(CommitId, Settled),
}

/// Why a commit is not in the history.
enum Verdict {
    Rejected(Rejection),
    Superseded,
    Late,
    BeforeBase,
}

/// Bounded memory of commits that are not in the history.
#[derive(Default)]
struct Verdicts {
    map: HashMap<CommitId, Verdict>,
    age: VecDeque<CommitId>,
}

impl Verdicts {
    fn insert(&mut self, id: CommitId, verdict: Verdict, max: usize) {
        if self.map.insert(id, verdict).is_none() {
            self.age.push_back(id);
        }
        while self.age.len() > max {
            if let Some(old) = self.age.pop_front() {
                self.map.remove(&old);
            }
        }
    }

    /// A new transition may count commits that an earlier one did not.
    fn forget_late(&mut self) {
        self.map.retain(|_, v| !matches!(v, Verdict::Late));
        self.age.retain(|id| self.map.contains_key(id));
    }
}

/// The history of one branch: which commits count, and in which order they are
/// replayed. See the [module documentation](super) for the rules.
///
/// All of it is in memory. A replica persists the sealed commits (and a
/// [`Snapshot`] before it [`prune`](Self::prune)s) and admits them again, in
/// any order, after a restart.
pub struct Repo {
    trust: BranchTrust,
    limits: RepoLimits,
    epochs: BTreeMap<Root, EpochInfo>,
    base: Base,
    nodes: HashMap<ContentId, Node>,
    /// The ids by which known commits were first seen, or are named by a child.
    ids: HashMap<CommitId, ContentId>,
    /// Root of the current epoch.
    tip: Root,
    /// The commits that count, in replay order.
    order: BTreeSet<(u64, ContentId)>,
    heads: BTreeSet<ContentId>,
    quarantine: HashMap<CommitId, Waiting>,
    by_age: BTreeMap<u64, CommitId>,
    next_age: u64,
    /// Children in quarantine, by missing parent.
    waiters: HashMap<CommitId, BTreeSet<CommitId>>,
    quarantined_bytes: usize,
    verdicts: Verdicts,
    conflicts: BTreeSet<CommitId>,
    /// The signed contents of those, which anyone can seal again under other ids.
    conflicting: BTreeSet<ContentId>,
    /// The winning transition that cannot be adopted, with the epoch it closes. Of
    /// several the one that all replicas follow: the oldest epoch, then the smallest.
    rebuild: Option<(Epoch, ContentId, CommitId)>,
    /// Authentic transitions seen but not settled, with the epoch they start.
    /// The admin signs each, so this stays small.
    unsettled: BTreeMap<ContentId, Epoch>,
    /// The latest epoch an authentic grant was seen for.
    granted: Epoch,
}

impl Repo {
    /// An empty branch. Its first epoch is always [`Epoch::ZERO`]; enter a later
    /// one through its history or with a `join_*` constructor.
    pub fn new(trust: BranchTrust, first: EpochAuthority, limits: RepoLimits) -> Result<Self> {
        if first.epoch != Epoch::ZERO {
            return Err(Error::Schema("a branch starts in epoch 0"));
        }
        Ok(Self::with_base(trust, first, Base::default(), limits))
    }

    /// Continue from a snapshot this replica made itself, with the
    /// [`authority`](Self::authority) of the snapshot's epoch. Then admit again what
    /// was stored since.
    pub fn restore(
        trust: BranchTrust,
        authority: EpochAuthority,
        snapshot: Snapshot,
        limits: RepoLimits,
    ) -> Result<Self> {
        let label = &snapshot.label;
        if (label.repo, label.branch, label.epoch) != (trust.repo, trust.branch, authority.epoch) {
            return Err(Error::Schema(
                "snapshot is for another repo, branch or epoch",
            ));
        }
        if snapshot.covered.is_empty() {
            return Err(Error::Schema(
                "a transition's snapshot needs its transition",
            ));
        }
        let ids = snapshot
            .covered
            .iter()
            .map(|(id, c)| (*id, c.content))
            .collect();
        let base = Base {
            root: snapshot.closed.last().map(|c| c.transition),
            covered: index_covered(&snapshot.covered),
            frontier: label.frontier.clone(),
            closed: snapshot.closed.clone(),
            snapshot: Some(snapshot),
        };
        let mut repo = Self::with_base(trust, authority, base, limits);
        repo.ids = ids;
        Ok(repo)
    }

    /// Start at an epoch transition that carries a snapshot, without its
    /// history. This trusts the admin for the snapshot; the transition's clock
    /// and parents cannot be checked.
    ///
    /// `snapshot` has to come from [`OpenedCommit::open_snapshot`] or
    /// [`super::Inbox::snapshot`] for this transition. Only they check that it is the
    /// one the admin signed.
    pub fn join_transition(
        trust: BranchTrust,
        transition: &OpenedCommit,
        snapshot: Snapshot,
        limits: RepoLimits,
    ) -> Result<Self> {
        let body = transition
            .body
            .as_ref()
            .map_err(|_| Error::Schema("commit is invalid"))?;
        check_trust(&trust, body).map_err(|_| Error::BadSignature)?;
        let record = body
            .transition
            .as_ref()
            .ok_or(Error::Schema("commit is no transition"))?;
        let label = &snapshot.label;
        if (label.repo, label.branch, label.epoch) != (trust.repo, trust.branch, record.new_epoch)
            || !snapshot.covered.is_empty()
        {
            return Err(Error::Schema("snapshot does not belong to the transition"));
        }
        snapshot.check_closed(record.old_epoch)?;
        let content = body.content;
        let mut closed = snapshot.closed.clone();
        closed.push(Closed {
            epoch: record.old_epoch,
            topic: epoch_topic(&record.old_topic),
            transition: content,
        });
        let base = Base {
            root: Some(content),
            covered: HashMap::from([(content, (body.commit.clock, transition.id))]),
            frontier: BTreeSet::from([content]),
            closed,
            snapshot: Some(snapshot),
        };
        let authority = EpochAuthority::from(record);
        let mut repo = Self::with_base(trust, authority, base, limits);
        repo.ids.insert(transition.id, content);
        Ok(repo)
    }

    /// Start at a snapshot that a publisher of `authority`'s epoch published
    /// with `commit`. This trusts that publisher for the snapshot, so prefer one
    /// by the admin.
    ///
    /// `snapshot` has to come from [`OpenedCommit::open_snapshot`] or
    /// [`super::Inbox::snapshot`] for this commit. Only they check that it is the one
    /// the publisher signed.
    ///
    /// The commit itself has to count. If a transition learnt later says that it
    /// does not, [`Self::rebuild_required`] is set.
    pub fn join_snapshot(
        trust: BranchTrust,
        authority: EpochAuthority,
        commit: OpenedCommit,
        snapshot: Snapshot,
        limits: RepoLimits,
    ) -> Result<Self> {
        let mut repo = Self::restore(trust, authority, snapshot, limits)?;
        if repo.admit(commit).status != Status::Accepted {
            return Err(Error::Schema(
                "snapshot commit does not follow its snapshot",
            ));
        }
        Ok(repo)
    }

    fn with_base(
        trust: BranchTrust,
        authority: EpochAuthority,
        base: Base,
        limits: RepoLimits,
    ) -> Self {
        let info = EpochInfo {
            authority,
            successors: BTreeSet::new(),
        };
        Repo {
            trust,
            limits,
            epochs: BTreeMap::from([(base.root, info)]),
            tip: base.root,
            heads: base.frontier.clone(),
            base,
            nodes: HashMap::new(),
            ids: HashMap::new(),
            order: BTreeSet::new(),
            quarantine: HashMap::new(),
            by_age: BTreeMap::new(),
            next_age: 0,
            waiters: HashMap::new(),
            quarantined_bytes: 0,
            verdicts: Verdicts::default(),
            conflicts: BTreeSet::new(),
            conflicting: BTreeSet::new(),
            rebuild: None,
            unsettled: BTreeMap::new(),
            granted: Epoch::ZERO,
        }
    }

    // ----- reading ---------------------------------------------------------

    /// The branch's trust anchor.
    pub fn trust(&self) -> &BranchTrust {
        &self.trust
    }

    /// The current epoch, its topic and its publishers.
    pub fn authority(&self) -> &EpochAuthority {
        &self.epochs[&self.tip].authority
    }

    /// The label of the state that replaying this history gives.
    pub fn label(&self) -> FrontierLabel {
        FrontierLabel {
            repo: self.trust.repo,
            branch: self.trust.branch,
            epoch: self.authority().epoch,
            frontier: self.heads.clone(),
        }
    }

    /// The maximal commits, ascending.
    pub fn heads(&self) -> Vec<CommitId> {
        let mut ids: Vec<CommitId> = self.heads.iter().map(|c| self.id_of(c)).collect();
        ids.sort();
        ids
    }

    /// Commits to fetch: parents of quarantined commits that are not here.
    ///
    /// The first one is an ancestor of the commit quarantined last. If commits get
    /// [evicted](Report::evicted), admit only the first one and ask again. Each
    /// step then settles a commit or goes one commit further back, so this ends with
    /// any limit.
    pub fn missing(&self) -> impl Iterator<Item = CommitId> + '_ {
        let first = self.first_missing();
        let rest = self.waiters.keys().copied();
        let rest = rest.filter(move |id| !self.quarantine.contains_key(id) && Some(*id) != first);
        first.into_iter().chain(rest)
    }

    /// Go from the newest quarantined commit to a missing ancestor. Every commit
    /// fetched this way settles or is itself an ancestor of the newest one.
    fn first_missing(&self) -> Option<CommitId> {
        let mut at = *self.by_age.last_key_value()?.1;
        loop {
            let missing = &self.quarantine[&at].missing;
            match missing.iter().find(|p| !self.quarantine.contains_key(p)) {
                Some(id) => return Some(*id),
                None => at = *missing.first()?,
            }
        }
    }

    /// Number of quarantined commits.
    pub fn quarantined(&self) -> usize {
        self.quarantine.len()
    }

    /// Number of commits that count and are not covered by the base snapshot.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether nothing would be replayed on top of the base snapshot.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Whether a commit is part of the history under this id, also if a transition
    /// superseded it. If so, a transition learnt later may count it.
    pub fn contains(&self, id: &CommitId) -> bool {
        self.ids.contains_key(id)
    }

    /// Whether the epochs before the base snapshot lead through this transition.
    pub fn is_before_base(&self, transition: &ContentId) -> bool {
        self.base.closed.iter().any(|c| c.transition == *transition)
    }

    /// The payloads of an unpruned commit, if they can be read, also of one that a transition
    /// superseded, so that its author can issue the change again.
    pub fn payloads(&self, id: &CommitId) -> Option<&[Vec<u8>]> {
        self.nodes.get(self.ids.get(id)?)?.payloads.as_deref().ok()
    }

    /// Transitions that lose to another one out of the same epoch. One that wins over a
    /// pruned transition is here too, since the id of the pruned one is not kept. Copies
    /// of one transition under several ids count once.
    ///
    /// The members such a transition meant to remove may still be members, so
    /// the admin should start another epoch. Replicas agree on the winner only
    /// if they can open the same transitions, and competing ones normally have
    /// different read secrets: a member with only one of them follows that one.
    ///
    /// This is not part of a [`Snapshot`]. After [`Self::restore`], a transition
    /// shows up again once it is admitted again.
    pub fn conflicting_transitions(&self) -> &BTreeSet<CommitId> {
        &self.conflicts
    }

    /// The transition that wins, but that this replica cannot adopt because it already
    /// pruned commits that the transition does not count. The replica stays at its old
    /// state and must be built again, from full history or from a snapshot at
    /// or after that transition.
    ///
    /// Like [`Self::conflicting_transitions`], this is known again after
    /// [`Self::restore`] once the transition is admitted again. The parents of a
    /// transition out of an epoch before the base are not here to check it against, so
    /// an invalid one that the admin signed by mistake can ask for a rebuild, too. A
    /// replica that starts again from a snapshot is then asked again whenever it gets
    /// that transition, and cannot write. Only one that has the full history rejects
    /// the transition.
    pub fn rebuild_required(&self) -> Option<CommitId> {
        self.rebuild.map(|(_, _, id)| id)
    }

    // ----- authoring -------------------------------------------------------

    /// Take note of the epoch of a grant for this branch. If it is later than
    /// the current one, nothing can be drafted until its transition arrives.
    pub fn note_grant(&mut self, grant: &PublicGrant) -> Result<()> {
        self.trust.granted_topic(grant)?;
        self.granted = self.granted.max(grant.epoch);
        Ok(())
    }

    /// Check a received read secret before the first write under it: `grant` is
    /// the admin's and usable in the current epoch, and `k_read` is the secret
    /// that the admin signed for this epoch, in its transition or, for epoch 0,
    /// in the grants.
    ///
    /// Without this, whoever supplied the secret could have made it up to read
    /// what is written. The grant's validity window is not checked: see
    /// [`BranchTrust::check_grant`].
    pub fn confirm_read_secret(&self, grant: &PublicGrant, k_read: &Secret32) -> Result<()> {
        self.check_writable()?;
        let authority = self.authority();
        self.trust
            .check_grant(grant, authority.epoch, authority.topic)?;
        if self.digest_of(k_read, authority.epoch) != authority.read_secret_digest {
            return Err(Error::Integrity(
                "read secret is not the one the admin signed",
            ));
        }
        Ok(())
    }

    fn digest_of(&self, k_read: &Secret32, epoch: Epoch) -> ReadSecretDigest {
        read_secret_digest(k_read, &self.trust.repo, &self.trust.branch, epoch)
    }

    /// Whether the current epoch is the latest one this replica knows of.
    fn check_writable(&self) -> Result<()> {
        let current = self.authority().epoch;
        if self.rebuild.is_some()
            || self.granted > current
            || self.unsettled.values().any(|epoch| *epoch > current)
        {
            return Err(Error::Schema("a later epoch is known"));
        }
        Ok(())
    }

    /// A delta commit on top of the current heads (on [`MAX_PARENTS`] of them,
    /// if there are more).
    ///
    /// Fails while a later epoch than the current one is known: its transition
    /// is quarantined or cannot be adopted, or a grant names it. The current
    /// read secret may then be in the hands of a removed member.
    pub fn draft(&self, payloads: Vec<Vec<u8>>) -> Result<CommitDraft> {
        self.check_writable()?;
        Ok(self.draft_on_heads(payloads))
    }

    fn draft_on_heads(&self, payloads: Vec<Vec<u8>>) -> CommitDraft {
        let parents: Vec<&ContentId> = self.heads.iter().take(MAX_PARENTS).collect();
        let clock = parents
            .iter()
            .filter_map(|c| self.fact(c))
            .map(|(_, clock)| clock)
            .max();
        CommitDraft {
            scope: self.scope(self.authority().epoch),
            clock: clock.unwrap_or(0).saturating_add(1),
            parents: parents.into_iter().map(|c| self.id_of(c)).collect(),
            kind: DELTA_KIND.to_owned(),
            payloads,
            snapshot: None,
        }
    }

    /// The transition into the next epoch, closing this one at the current
    /// heads: commits of this epoch that are not in the history now will never
    /// count. `k_read` is the **new** epoch's read secret; the record names it, and
    /// the draft can only be sealed as `admin` under it. It and `new_topic` must be
    /// fresh. Fails while another transition is in quarantine or cannot be adopted.
    ///
    /// If the ancestors of such a transition never arrive, the admin can build a repo
    /// again from its stored commits without that transition, and start another epoch
    /// there. The two transitions then compete, so this is for a transition that no
    /// other member can complete either.
    ///
    /// [`HistoryPolicy::HistoryRekeyed`] also needs `snapshot` set, to
    /// [`super::Materialized::transition_snapshot`].
    pub fn draft_transition(
        &self,
        admin: &SecretSigningKey,
        new_topic: TopicId,
        k_read: &Secret32,
        new_publishers: Vec<[u8; PUBLIC_KEY_LEN]>,
        history_policy: HistoryPolicy,
    ) -> Result<CommitDraft> {
        if admin.public() != self.trust.admin {
            return Err(Error::Separation("only the admin starts an epoch"));
        }
        if self.rebuild.is_some() || !self.unsettled.is_empty() {
            return Err(Error::Schema("another transition is known"));
        }
        if self.heads.len() > MAX_PARENTS {
            return Err(Error::LimitExceeded("merge heads before starting an epoch"));
        }
        let old = self.authority();
        if new_topic == old.topic || self.digest_of(k_read, old.epoch) == old.read_secret_digest {
            return Err(Error::Separation(
                "a new epoch needs a fresh topic and read secret",
            ));
        }
        let mut record = EpochTransition {
            repo: self.trust.repo,
            branch: self.trust.branch,
            old_epoch: old.epoch,
            new_epoch: old.epoch.next(),
            old_topic: old.topic,
            new_topic,
            new_publishers,
            history_policy,
            new_read_secret_digest: self.digest_of(k_read, old.epoch.next()),
            admin_sig: None,
        };
        record.sign(admin, k_read)?;
        Ok(CommitDraft {
            scope: self.scope(record.new_epoch),
            kind: EPOCH_TRANSITION_KIND.to_owned(),
            ..self.draft_on_heads(vec![record.encode()])
        })
    }

    fn scope(&self, epoch: Epoch) -> CommitScope {
        CommitScope {
            repo: self.trust.repo,
            branch: self.trust.branch,
            epoch,
        }
    }

    // ----- admission -------------------------------------------------------

    /// Take in one commit, in any order relative to others.
    ///
    /// Once two replicas have admitted the same commits (again those that
    /// [`missing`](Self::missing) asks for or that were evicted), they have the same history,
    /// whatever the order and duplication of arrival.
    pub fn admit(&mut self, opened: OpenedCommit) -> Report {
        let OpenedCommit { id, body } = opened;
        if self.ids.contains_key(&id) {
            return Report::new(Status::Duplicate);
        }
        if self.quarantine.contains_key(&id) {
            return Report::new(Status::Quarantined);
        }
        match self.verdicts.map.get(&id) {
            Some(Verdict::Rejected(why)) => {
                return Report::new(Status::Rejected(why.clone()));
            }
            Some(Verdict::Superseded | Verdict::Late) => return Report::new(Status::Superseded),
            Some(Verdict::BeforeBase) => return Report::new(Status::BeforeBase),
            None => {}
        }
        let first = match body.and_then(|b| check_trust(&self.trust, &b).map(|()| b)) {
            Ok(body) => {
                // Anyone who can read a known transition can seal it again. That
                // is no news.
                let news = body
                    .transition
                    .as_ref()
                    .filter(|_| self.fact(&body.content).is_none());
                if let Some(t) = news {
                    self.verdicts.forget_late();
                    self.unsettled.insert(body.content, t.new_epoch);
                }
                Step::Place(
                    id,
                    Entry {
                        body: Box::new(body),
                        aliases: BTreeMap::new(),
                    },
                )
            }
            Err(why) => Step::Settle(id, Settled::Rejected(why)),
        };
        let mut report = Report::new(Status::Duplicate);
        self.run(first, id, &mut report);
        // One admission can settle several commits and transitions; say how it
        // ended.
        let counts = |id: &CommitId| self.ids.get(id).is_some_and(|c| self.counts(c));
        if matches!(report.status, Status::Accepted | Status::Superseded) {
            report.status = if counts(&id) {
                Status::Accepted
            } else {
                Status::Superseded
            };
        }
        report.accepted = distinct(report.accepted, counts);
        report.superseded = distinct(report.superseded, |id| !counts(id));
        report
    }

    /// Whether an unpruned commit counts.
    fn counts(&self, content: &ContentId) -> bool {
        self.nodes
            .get(content)
            .is_some_and(|node| self.order.contains(&(node.clock, *content)))
    }

    /// Settle `first` and everything that settles because of it. A worklist, so
    /// a long chain needs no stack.
    fn run(&mut self, first: Step, admitted: CommitId, report: &mut Report) {
        let mut work = vec![first];
        while let Some(step) = work.pop() {
            let (id, settled) = match step {
                Step::Settle(id, settled) => (id, settled),
                Step::Place(id, entry) => {
                    let content = entry.body.content;
                    match self.place(id, entry, &mut work, report) {
                        Placed::Settled(settled) => {
                            self.unsettled.remove(&content);
                            (id, settled)
                        }
                        Placed::Waiting(entry, missing) => {
                            if self.waiters.contains_key(&id) || !self.is_foreign(&entry.body) {
                                self.hold(id, entry, missing, &mut report.evicted);
                            } else {
                                report.evicted.push(id);
                            }
                            if id == admitted {
                                report.status = if self.quarantine.contains_key(&id) {
                                    Status::Quarantined
                                } else {
                                    Status::Evicted
                                };
                            }
                            continue;
                        }
                    }
                }
            };
            for child in self.waiters.remove(&id).unwrap_or_default() {
                match &settled {
                    Settled::Known { content, .. } => {
                        let Some(waiting) = self.quarantine.get_mut(&child) else {
                            continue;
                        };
                        waiting.missing.remove(&id);
                        if !self.ids.contains_key(&id) {
                            waiting.entry.aliases.insert(id, *content);
                        }
                        if waiting.missing.is_empty() {
                            work.extend(self.release(&child).map(|e| Step::Place(child, e)));
                        }
                    }
                    _ => {
                        let Some(entry) = self.release(&child) else {
                            continue;
                        };
                        self.unsettled.remove(&entry.body.content);
                        let verdict = match settled {
                            Settled::Rejected(_) => {
                                Settled::Rejected(Rejection::RejectedParent(id))
                            }
                            Settled::Late => Settled::Late,
                            _ => Settled::Superseded,
                        };
                        work.push(Step::Settle(child, verdict));
                    }
                }
            }
            let max = self.limits.max_remembered;
            let status = match settled {
                Settled::Known { status, .. } => status,
                Settled::Rejected(why) => {
                    self.verdicts
                        .insert(id, Verdict::Rejected(why.clone()), max);
                    report.rejected.push((id, why.clone()));
                    Status::Rejected(why)
                }
                Settled::Superseded | Settled::Late => {
                    let verdict = match settled {
                        Settled::Late => Verdict::Late,
                        _ => Verdict::Superseded,
                    };
                    self.verdicts.insert(id, verdict, max);
                    report.superseded.push(id);
                    Status::Superseded
                }
                Settled::BeforeBase => {
                    self.verdicts.insert(id, Verdict::BeforeBase, max);
                    report.before_base.push(id);
                    Status::BeforeBase
                }
            };
            if id == admitted {
                report.status = status;
            }
        }
    }

    /// Whether the author of a delta commit is no publisher of any epoch that this
    /// commit can belong to, as far as they are known. That is no verdict: competing
    /// transitions should not share a read secret, but they could.
    fn is_foreign(&self, body: &Body) -> bool {
        let epochs = self.epochs.values().map(|info| &info.authority);
        let mut own = epochs
            .filter(|a| (a.epoch, a.read_secret_digest) == (body.commit.epoch, body.read_secret));
        let author = body.commit.author.as_bytes();
        body.transition.is_none()
            && own.next().is_some_and(|first| {
                !first.publishers.contains(author) && own.all(|a| !a.publishers.contains(author))
            })
    }

    /// Settle a commit whose parents are in an epoch before the base's.
    ///
    /// Its parents are not here to check it against. So a transition the admin should
    /// not have signed is taken for a valid one if it competes.
    fn settle_before_base(&mut self, id: CommitId, body: &Body) -> Settled {
        let Some(t) = &body.transition else {
            return Settled::BeforeBase;
        };
        // Below a losing transition the topic is another one.
        let closed = self.base.closed.iter();
        let winner = closed
            .filter(|c| (c.epoch, c.topic) == (t.old_epoch, epoch_topic(&t.old_topic)))
            .map(|c| c.transition)
            .next();
        match winner {
            Some(winner) if winner != body.content => {
                if body.content < winner {
                    self.require_rebuild(t.old_epoch, body.content, id);
                }
                self.conflict(body.content, id);
                Settled::Superseded
            }
            _ => Settled::BeforeBase,
        }
    }

    fn require_rebuild(&mut self, closes: Epoch, content: ContentId, id: CommitId) {
        let new = (closes, content, id);
        let old = self.rebuild.unwrap_or(new);
        if (old.0, old.1) == (closes, content) {
            // The first one, or a copy of the one that is known.
            self.rebuild = Some(old);
            return;
        }
        self.rebuild = Some(old.min(new));
        let (_, content, id) = old.max(new);
        self.conflict(content, id);
    }

    fn conflict(&mut self, content: ContentId, id: CommitId) {
        if self.conflicting.insert(content) {
            self.conflicts.insert(id);
        }
    }

    /// Decide about a commit from its parents, or say which are missing.
    fn place(
        &mut self,
        id: CommitId,
        entry: Entry,
        work: &mut Vec<Step>,
        report: &mut Report,
    ) -> Placed {
        let Entry { body, aliases } = &entry;
        let (commit, content) = (&body.commit, body.content);
        if let Some((root, _)) = self.fact(&content) {
            if body.read_secret != self.epochs[&root].authority.read_secret_digest {
                return Placed::Settled(Settled::Rejected(Rejection::WrongReadSecret));
            }
            return Placed::Settled(Settled::Known {
                content,
                status: Status::Duplicate,
            });
        }
        if body.parent_epoch() < self.epochs[&self.base.root].authority.epoch {
            return Placed::Settled(self.settle_before_base(id, body));
        }

        let mut parents = Vec::with_capacity(commit.parents.len());
        let mut missing = BTreeSet::new();
        let mut lost = None;
        for p in &commit.parents {
            if let Some(content) = self.ids.get(p).or_else(|| aliases.get(p)) {
                parents.push(*content);
                continue;
            }
            match self.verdicts.map.get(p) {
                Some(Verdict::Rejected(_)) => {
                    return Placed::Settled(Settled::Rejected(Rejection::RejectedParent(*p)))
                }
                Some(Verdict::Superseded | Verdict::BeforeBase) => {
                    lost = Some(Settled::Superseded);
                }
                Some(Verdict::Late) => {
                    lost.get_or_insert(Settled::Late);
                }
                None => {
                    missing.insert(*p);
                }
            }
        }
        if let Some(settled) = lost {
            return Placed::Settled(settled);
        }
        if !missing.is_empty() {
            // Whatever counts here goes through the first epoch. A transition that closes
            // another one with the same number does not, whatever its parents are.
            let first = &self.epochs[&self.base.root].authority;
            let elsewhere = body
                .transition
                .as_ref()
                .is_some_and(|t| t.old_epoch == first.epoch && t.old_topic != first.topic);
            if elsewhere {
                return Placed::Settled(Settled::Superseded);
            }
            return Placed::Waiting(entry, missing);
        }
        Placed::Settled(match self.judge(body, &parents) {
            Ok(root) => {
                // Others may wait for the same ids, and they are known from now on.
                work.extend(entry.aliases.iter().map(|(alias, content)| {
                    let status = Status::Duplicate;
                    Step::Settle(
                        *alias,
                        Settled::Known {
                            content: *content,
                            status,
                        },
                    )
                }));
                self.insert(id, entry, parents, root, report)
            }
            Err(settled) => settled,
        })
    }

    /// Check a commit against its (known) parents. `Ok` is the root of the
    /// epoch it belongs to or, for a transition, closes.
    fn judge(&self, body: &Body, parents: &[ContentId]) -> core::result::Result<Root, Settled> {
        let commit = &body.commit;
        let reject = |why| Err(Settled::Rejected(why));
        let mut roots = BTreeSet::new();
        let mut max_clock = 0;
        for p in parents {
            // Only what lies below a pruned, losing transition is not found.
            let (root, clock) = self.fact(p).ok_or(Settled::Superseded)?;
            roots.insert(root);
            max_clock = clock.max(max_clock);
        }
        if max_clock.checked_add(1) != Some(commit.clock) {
            return reject(Rejection::BadClock);
        }
        let from = body.parent_epoch();
        let root = match (roots.len(), roots.first()) {
            (0, _) if from == Epoch::ZERO => None,
            (0, _) => return reject(Rejection::MissingParents),
            (1, Some(root)) => *root,
            _ => return reject(Rejection::ParentEpoch),
        };
        let authority = &self.epochs.get(&root).ok_or(Settled::Superseded)?.authority;
        if from != authority.epoch {
            return reject(Rejection::ParentEpoch);
        }
        if let Some(t) = &body.transition {
            if t.old_topic != authority.topic {
                return reject(Rejection::BadTransition(
                    "old topic is not the epoch's topic",
                ));
            }
            return Ok(root);
        }
        if body.read_secret != authority.read_secret_digest {
            return reject(Rejection::WrongReadSecret);
        }
        if !authority.publishers.contains(commit.author.as_bytes()) {
            return reject(Rejection::NotAPublisher);
        }
        // Too late for its epoch. A removed publisher can send these without
        // end, so they are stored only while a transition is not settled: it
        // may win over the current one and count them after all.
        if root != self.tip && self.unsettled.is_empty() {
            return Err(Settled::Late);
        }
        Ok(root)
    }

    fn insert(
        &mut self,
        id: CommitId,
        entry: Entry,
        parents: Vec<ContentId>,
        root: Root,
        report: &mut Report,
    ) -> Settled {
        let Entry { body, aliases } = entry;
        let Body {
            commit,
            content,
            payloads,
            transition,
            ..
        } = *body;
        let clock = commit.clock;
        if let Some(t) = &transition {
            let rival = self.epochs[&root].successors.first().copied();
            let wins = rival.is_none_or(|r| content < r);
            if wins && root == self.base.root {
                // One that could not be adopted still takes part.
                let closes = |r: &(Epoch, ContentId, CommitId)| r.0 == t.old_epoch;
                if self.rebuild.filter(closes).is_some_and(|r| r.1 < content) {
                    self.conflict(content, id);
                    return Settled::Superseded;
                }
                let (_, touched) = self.ancestors(&parents);
                if !self.base.frontier.is_subset(&touched) {
                    self.require_rebuild(t.old_epoch, content, id);
                    if let Some(rival) = rival {
                        self.conflict(rival, self.id_of(&rival));
                    }
                    return Settled::Superseded;
                }
                if let Some((_, rival, id)) = self.rebuild.take_if(|r| closes(r)) {
                    self.conflict(rival, id);
                }
            }
            if !wins {
                self.conflict(content, id);
            } else if let Some(rival) = rival {
                self.conflict(rival, self.id_of(&rival));
            }
            let info = EpochInfo {
                authority: EpochAuthority::from(t),
                successors: BTreeSet::new(),
            };
            self.epochs.insert(Some(content), info);
            if let Some(old) = self.epochs.get_mut(&root) {
                old.successors.insert(content);
            }
        }
        let is_transition = transition.is_some();
        let node = Node {
            id,
            root: if is_transition { Some(content) } else { root },
            clock,
            author: commit.author,
            parents,
            // A transition's record is spent, and replay has no use for it.
            payloads: if is_transition {
                Ok(Vec::new())
            } else {
                payloads
            },
        };
        if !is_transition && root == self.tip {
            self.order.insert((clock, content));
            for p in &node.parents {
                self.heads.remove(p);
            }
            self.heads.insert(content);
            report.accepted.push(id);
        }
        self.nodes.insert(content, node);
        self.ids.extend(aliases);
        self.ids.insert(id, content);
        if is_transition {
            self.review(report);
        }
        let status = if self.counts(&content) {
            Status::Accepted
        } else {
            report.superseded.push(id);
            Status::Superseded
        };
        Settled::Known { content, status }
    }

    /// Work out again which commits count, after a transition was added: the
    /// current epoch, and everything its root transition descends from.
    fn review(&mut self, report: &mut Report) {
        let mut tip = self.base.root;
        while let Some(next) = self.epochs[&tip].successors.first() {
            tip = Some(*next);
        }
        if tip == self.tip {
            return;
        }
        self.tip = tip;
        let in_tip = self.nodes.iter().filter(|(_, node)| node.root == tip);
        let mut counts: HashSet<ContentId> = in_tip.map(|(content, _)| *content).collect();
        counts.extend(self.ancestors(tip.as_slice()).0);

        self.heads = self.base.frontier.iter().chain(&counts).copied().collect();
        for p in counts.iter().flat_map(|c| &self.nodes[c].parents) {
            self.heads.remove(p);
        }
        let order = counts.iter().map(|c| (self.nodes[c].clock, *c)).collect();
        let before = std::mem::replace(&mut self.order, order);
        let lost: Vec<CommitId> = before
            .difference(&self.order)
            .map(|(_, c)| self.id_of(c))
            .collect();
        report
            .accepted
            .extend(self.order.difference(&before).map(|(_, c)| self.id_of(c)));
        report.superseded.extend(lost);
    }

    /// `from` and its unpruned ancestors, and the covered commits they touch.
    fn ancestors(&self, from: &[ContentId]) -> (HashSet<ContentId>, BTreeSet<ContentId>) {
        let mut seen = HashSet::new();
        let mut touched = BTreeSet::new();
        let mut stack = from.to_vec();
        while let Some(c) = stack.pop() {
            match self.nodes.get(&c) {
                Some(node) => {
                    if seen.insert(c) {
                        stack.extend(&node.parents);
                    }
                }
                None => {
                    touched.insert(c);
                }
            }
        }
        (seen, touched)
    }

    /// Epoch root and clock of a known commit.
    fn fact(&self, content: &ContentId) -> Option<(Root, u64)> {
        if let Some(node) = self.nodes.get(content) {
            return Some((node.root, node.clock));
        }
        self.base
            .covered
            .get(content)
            .map(|(clock, _)| (self.base.root, *clock))
    }

    fn id_of(&self, content: &ContentId) -> CommitId {
        match self.nodes.get(content) {
            Some(node) => node.id,
            None => self.base.covered[content].1,
        }
    }

    // ----- quarantine ------------------------------------------------------

    fn hold(
        &mut self,
        id: CommitId,
        entry: Entry,
        missing: BTreeSet<CommitId>,
        evicted: &mut Vec<CommitId>,
    ) {
        // A parent id is also kept in `missing` or `aliases`, and in `waiters`.
        let cost = entry.body.size() + 256 * entry.body.commit.parents.len();
        for p in &missing {
            self.waiters.entry(*p).or_default().insert(id);
        }
        let age = self.next_age;
        self.next_age += 1;
        self.by_age.insert(age, id);
        self.quarantined_bytes += cost;
        self.quarantine.insert(
            id,
            Waiting {
                entry,
                missing,
                age,
                cost,
            },
        );
        // Oldest first, never by the commit's own claims, so that commits which can
        // never be placed do not stay. See `missing` for why this makes progress.
        while self.quarantine.len() > self.limits.max_quarantined
            || self.quarantined_bytes > self.limits.max_quarantined_bytes
        {
            let Some(oldest) = self.by_age.first_key_value().map(|(_, id)| *id) else {
                break;
            };
            self.release(&oldest);
            evicted.push(oldest);
        }
    }

    /// Take a commit out of quarantine.
    fn release(&mut self, id: &CommitId) -> Option<Entry> {
        let Waiting {
            entry,
            missing,
            age,
            cost,
        } = self.quarantine.remove(id)?;
        self.by_age.remove(&age);
        self.quarantined_bytes -= cost;
        for p in missing {
            if let Some(children) = self.waiters.get_mut(&p) {
                children.remove(id);
                if children.is_empty() {
                    self.waiters.remove(&p);
                }
            }
        }
        Some(entry)
    }

    // ----- snapshots and replay --------------------------------------------

    /// The snapshot of `state` at `label`, whose frontier must count here.
    pub(super) fn snapshot_at(&self, label: &FrontierLabel, state: Vec<u8>) -> Result<Snapshot> {
        let cover = self.cover(label)?;
        Ok(Snapshot {
            label: label.clone(),
            covered: cover.covered,
            closed: self.closed_before(cover.root),
            state,
        })
    }

    /// The snapshot that a transition drafted now carries.
    pub(super) fn transition_snapshot(&self, state: Vec<u8>) -> Snapshot {
        let label = self.label();
        Snapshot {
            label: FrontierLabel {
                epoch: label.epoch.next(),
                ..label
            },
            covered: BTreeMap::new(),
            closed: self.closed_before(self.tip),
            state,
        }
    }

    /// The snapshot that a transition has to carry, without its state, and the unpruned
    /// commits that lead to that state.
    pub(super) fn carried_by(&self, id: &CommitId) -> Result<(Snapshot, HashSet<ContentId>)> {
        let content = self.ids.get(id).filter(|c| self.counts(c));
        let (content, node) = content
            .and_then(|c| Some((c, self.nodes.get(c)?)))
            .ok_or(Error::Schema("commit does not count after the base"))?;
        if node.root != Some(*content) {
            return Err(Error::Schema("commit is no transition"));
        }
        let closes = node.parents.first().and_then(|p| self.fact(p));
        let snapshot = Snapshot {
            label: FrontierLabel {
                repo: self.trust.repo,
                branch: self.trust.branch,
                epoch: self.epochs[&node.root].authority.epoch,
                frontier: node.parents.iter().copied().collect(),
            },
            covered: BTreeMap::new(),
            closed: self.closed_before(closes.and_then(|(root, _)| root)),
            state: Vec::new(),
        };
        Ok((snapshot, self.ancestors(&node.parents).0))
    }

    /// The closed epochs below one that counts.
    fn closed_before(&self, root: Root) -> Vec<Closed> {
        let mut closed = self.base.closed.clone();
        let mut at = self.base.root;
        while at != root {
            let EpochInfo {
                authority,
                successors,
            } = &self.epochs[&at];
            let Some(transition) = successors.first().copied() else {
                break;
            };
            closed.push(Closed {
                epoch: authority.epoch,
                topic: epoch_topic(&authority.topic),
                transition,
            });
            at = Some(transition);
        }
        closed
    }

    fn cover(&self, label: &FrontierLabel) -> Result<Cover> {
        if (label.repo, label.branch) != (self.trust.repo, self.trust.branch) {
            return Err(Error::Schema("snapshot is for another branch"));
        }
        let mut roots = BTreeSet::new();
        for c in &label.frontier {
            let (root, _) = self
                .fact(c)
                .ok_or(Error::Schema("unknown frontier commit"))?;
            if self.nodes.contains_key(c) && !self.counts(c) {
                return Err(Error::Schema("frontier commit does not count"));
            }
            roots.insert(root);
        }
        let (1, Some(root)) = (roots.len(), roots.first().copied()) else {
            return Err(Error::Schema("frontier is empty or spans epochs"));
        };
        if self.epochs[&root].authority.epoch != label.epoch {
            return Err(Error::Schema("snapshot epoch is not its frontier's"));
        }
        let frontier: Vec<ContentId> = label.frontier.iter().copied().collect();
        let (inside, touched) = self.ancestors(&frontier);
        if !self.base.frontier.is_subset(&touched) {
            return Err(Error::Schema("snapshot is older than the base snapshot"));
        }
        let covered = self.ids.iter().filter_map(|(id, content)| {
            let (r, clock) = self.fact(content)?;
            let covers = inside.contains(content) || !self.nodes.contains_key(content);
            (r == root && covers).then_some((
                *id,
                Covered {
                    content: *content,
                    clock,
                },
            ))
        });
        Ok(Cover {
            root,
            covered: covered.collect(),
            inside,
        })
    }

    /// Drop every commit the snapshot covers. It must cover the current base
    /// snapshot, and agree with this history about what it covers.
    ///
    /// Persist the snapshot first. Pruning also makes the covered commits final
    /// here: a transition learnt later that does not count one of them cannot be
    /// adopted any more ([`Self::rebuild_required`]). So prune at commits known
    /// to have reached the admin.
    ///
    /// The report says what became of quarantined commits whose epoch is closed now.
    pub fn prune(&mut self, snapshot: &Snapshot) -> Result<Report> {
        let Cover {
            root,
            covered,
            inside,
        } = self.cover(&snapshot.label)?;
        let contents = |covered: &BTreeMap<CommitId, Covered>| -> BTreeSet<(ContentId, u64)> {
            covered.values().map(|c| (c.content, c.clock)).collect()
        };
        if contents(&covered) != contents(&snapshot.covered) {
            return Err(Error::Integrity(
                "snapshot covers other commits than this history",
            ));
        }
        let closed = self.closed_before(root);
        if closed != snapshot.closed {
            return Err(Error::Integrity(
                "snapshot follows other transitions than this history",
            ));
        }
        // The epochs that can still be reached from the new base.
        let mut keep = BTreeSet::new();
        let mut stack = vec![root];
        while let Some(r) = stack.pop() {
            stack.extend(self.epochs[&r].successors.iter().map(|c| Some(*c)));
            keep.insert(r);
        }
        self.epochs.retain(|r, _| keep.contains(r));
        self.nodes
            .retain(|c, node| !inside.contains(c) && keep.contains(&node.root));
        self.order.retain(|(_, c)| !inside.contains(c));
        self.base = Base {
            root,
            covered: index_covered(&covered),
            frontier: snapshot.label.frontier.clone(),
            closed,
            snapshot: Some(snapshot.clone()),
        };
        let (nodes, base) = (&self.nodes, &self.base);
        self.ids
            .retain(|_, c| nodes.contains_key(c) || base.covered.contains_key(c));

        // Quarantined commits of the closed epochs can no longer count. All are taken
        // out first, so that each is judged by itself and not by one of the others.
        let mut report = Report::new(Status::Accepted);
        let quarantined = self.by_age.values().copied();
        let stale = quarantined
            .filter(|id| self.quarantine[id].entry.body.parent_epoch() < snapshot.label.epoch);
        let stale: Vec<CommitId> = stale.collect();
        let released: Vec<_> = stale
            .into_iter()
            .filter_map(|id| Some((id, self.release(&id)?)))
            .collect();
        for (id, entry) in released {
            self.run(Step::Place(id, entry), id, &mut report);
        }
        report.status = Status::Accepted;
        Ok(report)
    }

    /// The snapshot the replay starts from, if any, and its frontier.
    pub(super) fn base(&self) -> (Option<&Snapshot>, &BTreeSet<ContentId>) {
        (self.base.snapshot.as_ref(), &self.base.frontier)
    }

    /// Whether the base snapshot contains a commit that counted in `epoch`.
    pub(super) fn is_below_base(&self, content: &ContentId, epoch: Epoch) -> bool {
        epoch < self.epochs[&self.base.root].authority.epoch
            || self.base.covered.contains_key(content)
    }

    /// The commits to replay on top of the base, in order.
    pub(super) fn replay(&self) -> impl Iterator<Item = Replay<'_>> {
        self.order.iter().map(|(clock, content)| {
            let node = &self.nodes[content];
            let (id, epoch) = (node.id, self.epochs[&node.root].authority.epoch);
            let commit = node.payloads.as_ref().map(|payloads| ReplayCommit {
                id,
                epoch,
                author: node.author,
                clock: *clock,
                payloads,
            });
            Replay {
                content: *content,
                id,
                epoch,
                commit,
            }
        })
    }
}

/// One step of a replay.
pub(super) struct Replay<'a> {
    pub(super) content: ContentId,
    pub(super) id: CommitId,
    pub(super) epoch: Epoch,
    /// The error is why its operations cannot be read.
    pub(super) commit: core::result::Result<ReplayCommit<'a>, &'a Error>,
}

/// What lies at or below a frontier.
struct Cover {
    /// Epoch root of the frontier.
    root: Root,
    /// The unpruned commits.
    inside: HashSet<ContentId>,
    /// What a snapshot there lists.
    covered: BTreeMap<CommitId, Covered>,
}

/// One commit as [`super::Apply::apply`] sees it.
#[derive(Debug, Clone, Copy)]
pub struct ReplayCommit<'a> {
    /// The id under which this replica first saw the commit. Another replica may
    /// know another sealing of it, so nothing in the state may depend on it.
    pub id: CommitId,
    /// Epoch the commit belongs to.
    pub epoch: Epoch,
    /// The publisher that signed it.
    pub author: AuthorKeyId,
    /// Its logical clock.
    pub clock: u64,
    /// Its payloads, byte for byte as they were sealed. Empty for a merge or an
    /// epoch transition.
    pub payloads: &'a [Vec<u8>],
}

/// The ids that `keep` accepts, each once, ascending.
fn distinct(ids: Vec<CommitId>, keep: impl Fn(&CommitId) -> bool) -> Vec<CommitId> {
    let ids: BTreeSet<CommitId> = ids.into_iter().filter(keep).collect();
    ids.into_iter().collect()
}

fn index_covered(covered: &BTreeMap<CommitId, Covered>) -> HashMap<ContentId, (u64, CommitId)> {
    covered
        .iter()
        .map(|(id, c)| (c.content, (c.clock, *id)))
        .collect()
}

/// The checks that need the trust anchor but no history.
fn check_trust(trust: &BranchTrust, body: &Body) -> core::result::Result<(), Rejection> {
    if (body.commit.repo, body.commit.branch) != (trust.repo, trust.branch) {
        return Err(Rejection::WrongScope);
    }
    if let Some(t) = &body.transition {
        // The author signature is what covers the parents, i.e. which commits of
        // the old epoch count. So it has to be the admin's, too.
        if body.commit.author.as_bytes() != &trust.admin.to_bytes() {
            return Err(Rejection::BadTransition("author is not the admin"));
        }
        t.verify(&trust.admin)
            .map_err(|_| Rejection::BadTransition("admin signature did not verify"))?;
    }
    Ok(())
}
