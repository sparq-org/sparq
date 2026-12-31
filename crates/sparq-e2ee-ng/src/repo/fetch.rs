//! Putting together commits from blocks that arrive one by one and in any order.

use super::commit::{
    read_operation, CommitHeader, CommitScope, OpenedCommit, SealedCommit, OPERATION_OBJECT,
    RECORD_LIMITS, RECORD_OBJECT,
};
use super::read::{read_object, resume, Digest, Incomplete, Opened, Read, LINK, OVERHEAD};
use super::Snapshot;
use crate::cbor::Limits;
use crate::envelope::{BlockEnvelope, ObjectKind, PAD_CLASSES};
use crate::error::{Error, Result};
use crate::ids::{
    BlockId, BranchId, CommitId, Epoch, ObjectRoot, ReadSecretDigest, RepoId, Secret32,
};
use crate::object::{ObjectLimits, SealedObject};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Something an [`Inbox`] waits for, named as far as it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Missing {
    /// The root block of a commit; the id is its digest.
    Commit(CommitId),
    /// The root block of an operation or snapshot object, by its digest.
    Object(ObjectRoot),
    /// Any other block.
    Block(BlockId),
    /// The commit's root block is here, but no read secret opens it.
    ReadSecret(CommitId),
}

/// Which read secret. Competing transitions start one epoch with different ones.
type SecretKey = (Epoch, ReadSecretDigest);

/// An operation object, by its root digest and the secret of the commit that names it.
type OperationKey = (Digest, SecretKey);

/// A commit that is looked for.
struct Wanted {
    /// Its place in the order.
    turn: u64,
    /// Whether it had its turn, and waits for [`Inbox::retry`].
    postponed: bool,
    /// The secret that opens it.
    secret: Option<SecretKey>,
    header: Option<CommitHeader>,
    /// The commit object, until it was read.
    object: Part,
    /// What it waits for if the commit object was read.
    operation: Option<OperationKey>,
}

/// An operation object, for all commits that wait for it.
struct Operation {
    commits: BTreeSet<CommitId>,
    object: Part,
}

/// About what a block takes at least, with what was read from it.
const SMALLEST_BLOCK: usize = PAD_CLASSES[0] + 2 * OVERHEAD;

/// What is known of an object.
enum Part {
    /// Its root block is missing.
    Root(Digest, Missing),
    Partial(Box<Incomplete>),
    /// Everything was read, from these blocks.
    Whole(Vec<Digest>),
}

impl Part {
    fn found(&self) -> &[Digest] {
        match self {
            Part::Root(..) => &[],
            Part::Partial(part) => &part.found,
            Part::Whole(found) => found,
        }
    }

    fn missing(&self) -> Vec<(Digest, Missing)> {
        match self {
            Part::Root(digest, name) => vec![(*digest, *name)],
            Part::Partial(part) => {
                let links = part.missing.iter().map(|(link, _)| link);
                links.map(|l| (l.digest, Missing::Block(l.block))).collect()
            }
            Part::Whole(_) => Vec::new(),
        }
    }

    /// About how many bytes it takes to keep this, or 0 if nothing was found.
    fn cost(&self) -> usize {
        let missing = match self {
            Part::Root(..) => return 0,
            Part::Partial(part) => part.missing.len(),
            Part::Whole(_) => 0,
        };
        OVERHEAD * (1 + missing) + LINK * self.found().len()
    }

    /// About how many bytes the missing blocks take at least. Below a root that is not
    /// here there is one more.
    fn left(&self) -> usize {
        match self {
            Part::Root(..) => 2 * SMALLEST_BLOCK,
            Part::Partial(part) => {
                let plaintext = usize::try_from(part.plaintext_left()).unwrap_or(usize::MAX);
                plaintext.max(SMALLEST_BLOCK * part.missing.len())
            }
            Part::Whole(_) => 0,
        }
    }
}

impl Wanted {
    fn new(turn: u64, id: CommitId) -> Self {
        Wanted {
            turn,
            postponed: false,
            secret: None,
            header: None,
            object: Part::Root(id.0, Missing::Commit(id)),
            operation: None,
        }
    }

    /// About how many bytes are kept for this commit alone, or 0 if nothing is.
    fn cost(&self) -> usize {
        let commit = self.header.as_ref().map(|h| h.commit().ok());
        let parents = commit.map(|c| OVERHEAD + LINK * c.map_or(0, |c| c.parents.len()));
        self.object.cost() + parents.unwrap_or(0)
    }
}

/// Who waits for a block.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Waiting {
    Commit(CommitId),
    Operation(OperationKey),
}

struct Block {
    age: u64,
    cost: usize,
    envelope: BlockEnvelope,
}

/// Turns blocks, received in any order, into commits for [`super::Repo::admit`].
///
/// Give it the ids of the commits to look for ([`Self::want`]: announced ones,
/// and what [`super::Repo::missing`] names), the read secrets, and every block
/// that arrives. It says what is [`missing`](Self::missing) and hands out the
/// commits that are complete. A block that matches no digest is never used.
///
/// # Looking for more than fits
///
/// Everything read from blocks is kept up to one size limit: the blocks, what is
/// known of commits that are not complete, and the commits that were not taken yet.
/// If that is not enough for all wanted commits, the first ones come first, in the
/// order of [`Self::want`]. `missing` names only their blocks, and what belongs to later
/// ones is dropped before anything of theirs. A dropped commit starts over when its turn
/// comes. The ids and the secrets are the caller's to bound.
///
/// So a commit of which a block cannot be had would hold up the others. If
/// [`Self::add_block`] returns `false` for everything that arrives, or nothing does,
/// call [`Self::postpone`], which moves the commits that `missing` is about to the back,
/// and ask again. It returns `false` once all had their turn. They get another one from
/// [`Self::retry`], for example before the loop below runs on a new connection. A commit
/// that is not worth looking for any more is given up with [`Self::forget`].
///
/// ```no_run
/// # use sparq_e2ee_ng::repo::{Inbox, Missing};
/// # fn fetch(names: &[Missing]) -> Vec<Vec<u8>> { vec![] }
/// # fn run(mut inbox: Inbox) -> sparq_e2ee_ng::Result<()> {
/// loop {
///     let mut progress = false;
///     for block in fetch(&inbox.missing()) {
///         progress |= inbox.add_block(&block)?;
///         for (sealed, commit) in inbox.take_ready() {
///             // Store the one, admit the other.
///         }
///     }
///     if !progress && !inbox.postpone() {
///         break; // Nobody has the rest at the moment.
///     }
/// }
/// # Ok(())
/// # }
/// ```
pub struct Inbox {
    repo: RepoId,
    branch: BranchId,
    secrets: BTreeMap<SecretKey, Secret32>,
    max_bytes: usize,
    /// The cost of everything that is kept.
    bytes: usize,
    blocks: HashMap<Digest, Block>,
    opened: Opened,
    wanted: BTreeMap<CommitId, Wanted>,
    /// The wanted commits by their turn, without the locked ones.
    order: BTreeMap<u64, CommitId>,
    /// Wanted commits that no read secret opens.
    locked: BTreeSet<CommitId>,
    operations: BTreeMap<OperationKey, Operation>,
    waiting: BTreeSet<(Digest, Waiting)>,
    ready: Vec<(SealedCommit, OpenedCommit)>,
    ready_cost: usize,
    /// For the ages of blocks and the turns of commits.
    next: u64,
    /// The commits that `missing` last was about.
    named: BTreeSet<CommitId>,
    /// How many of the first commits fit together, as far as was seen.
    fitting: usize,
}

impl Inbox {
    /// An inbox for one branch that keeps about `max_bytes`.
    ///
    /// That should be at least twice the largest commit, or a commit that does not fit is
    /// asked for again and again, until [`Self::forget`]. 40 MiB is enough for every
    /// valid commit: its two objects have at most
    /// [`MAX_OBJECT_SIZE`](super::MAX_OBJECT_SIZE) each, and the rest is for what is
    /// kept beside them. A snapshot has no fixed limit and needs room of its own.
    pub fn new(repo: RepoId, branch: BranchId, max_bytes: usize) -> Self {
        Inbox {
            repo,
            branch,
            secrets: BTreeMap::new(),
            max_bytes,
            bytes: 0,
            blocks: HashMap::new(),
            opened: Opened::default(),
            wanted: BTreeMap::new(),
            order: BTreeMap::new(),
            locked: BTreeSet::new(),
            operations: BTreeMap::new(),
            waiting: BTreeSet::new(),
            ready: Vec::new(),
            ready_cost: 0,
            next: 0,
            named: BTreeSet::new(),
            fitting: usize::MAX,
        }
    }

    /// Use `secret` for commits of `epoch`, also for ones already waiting. An
    /// epoch can have several, one for each competing transition.
    pub fn add_read_secret(&mut self, epoch: Epoch, secret: Secret32) {
        let digest = self.scope(epoch).digest_of(&secret);
        self.secrets.insert((epoch, digest), secret);
        for id in std::mem::take(&mut self.locked) {
            self.advance(id);
        }
        self.shrink();
    }

    fn scope(&self, epoch: Epoch) -> CommitScope {
        CommitScope {
            repo: self.repo,
            branch: self.branch,
            epoch,
        }
    }

    /// Look for a commit, after all others. Does nothing if it is being looked for
    /// already.
    pub fn want(&mut self, id: CommitId) {
        if self.wanted.contains_key(&id) {
            return;
        }
        let turn = self.count();
        self.insert(id, Wanted::new(turn, id));
        self.advance(id);
        self.shrink();
    }

    /// Stop looking for a commit.
    pub fn forget(&mut self, id: &CommitId) {
        self.remove(id);
    }

    /// Move the commits whose blocks [`Self::missing`] names behind all others. What is
    /// known of them is kept as long as there is room.
    ///
    /// Returns whether another commit has its turn now. Each has one until [`Self::retry`],
    /// or commits that never complete would be fetched over and over.
    pub fn postpone(&mut self) -> bool {
        for id in self.first() {
            let turn = self.count();
            if let Some(wanted) = self.wanted.get_mut(&id) {
                self.order.remove(&wanted.turn);
                wanted.turn = turn;
                wanted.postponed = true;
                self.order.insert(turn, id);
            }
        }
        self.order.values().any(|id| !self.wanted[id].postponed)
    }

    /// Give each postponed commit another turn, because there is reason to think that more
    /// can be had now, such as a new connection or some time that passed. A commit that
    /// had many turns can be given up with [`Self::forget`].
    pub fn retry(&mut self) {
        for wanted in self.wanted.values_mut() {
            wanted.postponed = false;
        }
    }

    /// Take in the encoding of one block. An error means it is not a block.
    ///
    /// Returns whether a commit that [`Self::missing`] was about when it was last called
    /// waited for exactly this block. Authors choose the ids of blocks, so what arrives for a
    /// [`Missing::Block`] can be another block with that id. Blocks of snapshots, and of
    /// commits whose turn it is not, return `false`, or a relay could keep the loop above
    /// going without end.
    pub fn add_block(&mut self, bytes: &[u8]) -> Result<bool> {
        // Whatever an author can seal has to be readable: the largest padding
        // class and an authentication tag.
        let largest = PAD_CLASSES.iter().max().copied().unwrap_or(0) + 16;
        let limits = Limits {
            max_str_len: largest,
            ..RECORD_LIMITS
        };
        let envelope = BlockEnvelope::decode(bytes, limits)?;
        let digest = envelope.digest();
        if self.blocks.contains_key(&digest) {
            return Ok(false);
        }
        let block = Block {
            age: self.count(),
            cost: size_of(&envelope),
            envelope,
        };
        self.bytes += block.cost;
        self.blocks.insert(digest, block);
        // Each block can be the one that shows an object to be unusable, so do
        // not wait for the others.
        let first = (digest, Waiting::Commit(CommitId([0; 32])));
        let waiting = self.waiting.range(first..);
        let waiting = waiting.take_while(|(d, _)| *d == digest);
        let waiting: Vec<Waiting> = waiting.map(|(_, w)| *w).collect();
        let awaited = waiting.iter().any(|w| self.is_named(w));
        for waiting in waiting {
            if !self.resume(waiting, &digest) {
                match waiting {
                    Waiting::Commit(id) => self.advance(id),
                    Waiting::Operation(key) => self.advance_operation(key),
                }
            }
        }
        self.shrink();
        Ok(awaited)
    }

    fn is_named(&self, waiting: &Waiting) -> bool {
        match waiting {
            Waiting::Commit(id) => self.named.contains(id),
            Waiting::Operation(key) => {
                let operation = self.operations.get(key);
                operation.is_some_and(|o| o.commits.iter().any(|id| self.named.contains(id)))
            }
        }
    }

    /// What to fetch next, each once: blocks of the first wanted commits, as many as are
    /// likely to fit together and at least one, in the order in which the commits were
    /// wanted. Then the commits for which a read secret is missing.
    ///
    /// Blocks that arrive do not change this order. Fetching in the same order needs the
    /// least room. Commits that were [postponed](Self::postpone) are left out.
    pub fn missing(&mut self) -> Vec<Missing> {
        let mut seen = BTreeSet::new();
        let mut names = Vec::new();
        let first = self.first();
        for id in &first {
            let wanted = &self.wanted[id];
            let operation = wanted.operation.and_then(|key| self.operations.get(&key));
            let part = operation.map_or(&wanted.object, |o| &o.object);
            let missing = part.missing().into_iter().map(|(_, name)| name);
            names.extend(missing.filter(|name| seen.insert(*name)));
        }
        names.extend(self.locked.iter().map(|id| Missing::ReadSecret(*id)));
        self.named = first.into_iter().collect();
        names
    }

    /// The commits that [`Self::missing`] is about.
    fn first(&self) -> Vec<CommitId> {
        let mut first = Vec::new();
        let mut operations = BTreeSet::new();
        let mut total = 0;
        for id in self.order.values().filter(|id| !self.wanted[id].postponed) {
            let wanted = &self.wanted[id];
            let mut size = wanted.cost() + self.size_of(&wanted.object) + wanted.object.left();
            if let Some(key) = wanted.operation.filter(|key| operations.insert(*key)) {
                let part = &self.operations[&key].object;
                size += part.cost() + self.size_of(part) + part.left();
            } else if wanted.header.is_none() {
                size += 2 * SMALLEST_BLOCK; // Most have an operation.
            }
            total += size;
            // The other half is for the commits that are complete, and for padding.
            let fits = first.len() < self.fitting && total <= self.max_bytes / 2;
            if !first.is_empty() && !fits {
                break;
            }
            first.push(*id);
        }
        first
    }

    /// The commits completed since the last call. Admit them in any order.
    ///
    /// Call this after each block. One block can complete many commits. Those that do not
    /// fit beside the others that are ready start over, and lack their root block again.
    ///
    /// The sealed commit is what to store: opening it again gives the same result.
    /// It has no snapshot, and of an [unreadable](OpenedCommit::unreadable)
    /// operation object only the blocks that show this.
    pub fn take_ready(&mut self) -> Vec<(SealedCommit, OpenedCommit)> {
        self.bytes -= std::mem::take(&mut self.ready_cost);
        std::mem::take(&mut self.ready)
    }

    /// The snapshot that `commit` names, or what is missing of it. `limits` are
    /// local: a snapshot has no fixed size limit.
    ///
    /// Its blocks have no place in the order of [`Self::missing`], so they are the
    /// first to be dropped. Use an inbox of its own for a large one.
    ///
    /// A replica that starts from the snapshot should keep the sealed object: the
    /// commit names these exact blocks, so the snapshot cannot be sealed anew.
    pub fn snapshot(
        &self,
        commit: &OpenedCommit,
        limits: ObjectLimits,
    ) -> Result<core::result::Result<(SealedObject, Snapshot), Vec<Missing>>> {
        let (scope, read_secret, root) = commit.snapshot_object()?;
        let Some(block) = self.block(root.as_bytes()) else {
            return Ok(Err(vec![Missing::Object(root)]));
        };
        let k_read = self
            .secrets
            .get(&(scope.epoch, read_secret))
            .ok_or(Error::Schema("no read secret"))?;
        let find = |digest: &Digest| self.block(digest);
        let under = scope.under(k_read, read_secret, ObjectKind::Snapshot);
        let opened = &mut Opened::default();
        match read_object(&under, *root.as_bytes(), block, &find, limits, opened) {
            Read::Plaintext(plaintext, blocks) => commit
                .check_snapshot(&plaintext)
                .map(|snapshot| Ok((self.object(&blocks), snapshot))),
            Read::Unusable(e, _) => Err(e),
            Read::Incomplete(part) => {
                let missing = part.missing.into_iter();
                Ok(Err(missing.map(|(l, _)| Missing::Block(l.block)).collect()))
            }
        }
    }

    fn block(&self, digest: &Digest) -> Option<&BlockEnvelope> {
        self.blocks.get(digest).map(|block| &block.envelope)
    }

    /// The object that has these blocks, of which the first is the root.
    fn object(&self, blocks: &[Digest]) -> SealedObject {
        let blocks: Vec<_> = blocks.iter().filter_map(|d| self.block(d)).collect();
        SealedObject {
            object_id: blocks[0].object_id,
            blocks: blocks.into_iter().cloned().collect(),
        }
    }

    // ----- commits ----------------------------------------------------------

    /// Go on with an object of which one more block is here. Returns whether that was all
    /// there is to do; if not, the object has to be read from the start.
    fn resume(&mut self, waiting: Waiting, digest: &Digest) -> bool {
        let (known, limits, kind) = match &waiting {
            Waiting::Commit(id) => {
                let wanted = self.wanted.get_mut(id);
                let known = wanted.and_then(|w| Some((&mut w.object, w.secret?)));
                (known, RECORD_OBJECT, ObjectKind::Commit)
            }
            Waiting::Operation(key) => {
                let operation = self.operations.get_mut(key);
                let known = operation.map(|o| (&mut o.object, key.1));
                (known, OPERATION_OBJECT, ObjectKind::Operation)
            }
        };
        let Some((object, secret)) = known else {
            return false;
        };
        let Some(k_read) = self.secrets.get(&secret) else {
            return false;
        };
        let scope = CommitScope {
            repo: self.repo,
            branch: self.branch,
            epoch: secret.0,
        };
        let under = scope.under(k_read, secret.1, kind);
        let blocks = &self.blocks;
        let find = |digest: &Digest| blocks.get(digest).map(|b| &b.envelope);
        let before = object.cost();
        let Part::Partial(part) = object else {
            return false;
        };
        let new = resume(&under, part, digest, &find, limits, &mut self.opened);
        let after = object.cost();
        self.count_opened();
        let Some(new) = new else {
            return false;
        };
        self.bytes = self.bytes - before + after;
        self.waiting.remove(&(*digest, waiting));
        self.waiting.extend(new.into_iter().map(|d| (d, waiting)));
        true
    }

    /// Get as far as possible with a commit, and note what it waits for.
    fn advance(&mut self, id: CommitId) {
        let Some(mut wanted) = self.remove(&id) else {
            return;
        };
        let read = self.read_commit(&id, &mut wanted);
        self.count_opened();
        match read {
            ReadCommit::Locked => {
                self.wanted.insert(id, Wanted::new(wanted.turn, id));
                self.locked.insert(id);
            }
            ReadCommit::Incomplete(part) => {
                wanted.object = part;
                self.insert(id, wanted);
            }
            ReadCommit::Complete(header, found) => {
                let secret = wanted.secret;
                wanted.operation = secret.and_then(|s| Some((header.operation()?.0, s)));
                wanted.header = Some(*header);
                wanted.object = Part::Whole(found);
                let operation = wanted.operation;
                self.insert(id, wanted);
                let Some(key) = operation else {
                    return self.complete(id, None);
                };
                if let Some(known) = self.operations.get_mut(&key) {
                    known.commits.insert(id);
                    return;
                }
                let operation = Operation {
                    commits: BTreeSet::from([id]),
                    object: Part::Root(key.0, Missing::Object(ObjectRoot(key.0))),
                };
                self.link_operation(key, operation);
                self.advance_operation(key);
            }
        }
    }

    fn read_commit(&mut self, id: &CommitId, wanted: &mut Wanted) -> ReadCommit {
        let blocks = &self.blocks;
        let find = |digest: &Digest| blocks.get(digest).map(|b| &b.envelope);
        let Some(root) = find(&id.0) else {
            return ReadCommit::Incomplete(Part::Root(id.0, Missing::Commit(*id)));
        };
        let scope = |epoch| CommitScope {
            repo: self.repo,
            branch: self.branch,
            epoch,
        };
        let opened = &mut self.opened;
        // A block opens under one secret only, and does not say which. Most are in
        // the latest epoch.
        let mut keys = self.secrets.iter().rev();
        let secret = wanted.secret.or_else(|| {
            let opens = |((epoch, name), k_read): &(&SecretKey, &Secret32)| {
                let scope = scope(*epoch);
                CommitHeader::check_opens(k_read, *name, &scope, &id.0, root, opened).is_ok()
            };
            keys.find(opens).map(|(key, _)| *key)
        });
        wanted.secret = secret;
        let Some((key, k_read)) = secret.and_then(|key| Some((key, self.secrets.get(&key)?)))
        else {
            return ReadCommit::Locked;
        };
        match CommitHeader::read(k_read, key.1, &scope(key.0), &id.0, root, &find, opened) {
            Ok((header, found)) => ReadCommit::Complete(Box::new(header), found),
            Err(part) => ReadCommit::Incomplete(Part::Partial(part)),
        }
    }

    /// The same for an operation object. If it is settled, so are the commits that wait
    /// for it.
    fn advance_operation(&mut self, key: OperationKey) {
        let Some(mut operation) = self.unlink_operation(&key) else {
            return;
        };
        let (digest, (epoch, name)) = key;
        let scope = self.scope(epoch);
        let blocks = &self.blocks;
        let find = |digest: &Digest| blocks.get(digest).map(|b| &b.envelope);
        let read = match (find(&digest), self.secrets.get(&(epoch, name))) {
            (Some(root), Some(k_read)) => {
                let under = scope.under(k_read, name, ObjectKind::Operation);
                read_operation(&under, digest, root, &find, &mut self.opened).map_err(Part::Partial)
            }
            _ => Err(Part::Root(digest, Missing::Object(ObjectRoot(digest)))),
        };
        self.count_opened();
        match read {
            Err(part) => {
                operation.object = part;
                self.link_operation(key, operation);
            }
            Ok(result) => {
                let turn = |id: &CommitId| self.wanted.get(id).map(|w| w.turn);
                let mut commits: Vec<CommitId> = operation.commits.into_iter().collect();
                commits.sort_by_key(turn);
                for id in commits {
                    self.complete(id, Some(&result));
                }
            }
        }
    }

    /// Hand out a commit of which everything was read.
    fn complete(&mut self, id: CommitId, operation: Option<&(Result<Vec<u8>>, Vec<Digest>)>) {
        let Some(wanted) = self.remove(&id) else {
            return;
        };
        let Some(header) = &wanted.header else {
            return;
        };
        let found = wanted.object.found();
        let blocks = found.iter().chain(operation.iter().flat_map(|o| &o.1));
        let blocks = blocks.filter_map(|d| self.block(d)).map(size_of);
        let payload = operation.map_or(0, |o| o.0.as_ref().map_or(0, Vec::len));
        let cost = wanted.cost() + blocks.sum::<usize>() + OVERHEAD + payload;
        if !self.ready.is_empty() && self.bytes + cost > self.max_bytes {
            return self.restart(id, wanted);
        }
        let opened = header.with_operation(operation.map(|o| o.0.clone()));
        let sealed = SealedCommit {
            commit: self.object(found),
            operations: operation.map(|o| self.object(&o.1)).into_iter().collect(),
            snapshot: None,
        };
        self.ready.push((sealed, opened));
        self.ready_cost += cost;
        self.bytes += cost;
        self.fitting = self.fitting.saturating_add(1);
    }

    // ----- what is kept -----------------------------------------------------

    fn count(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    fn insert(&mut self, id: CommitId, wanted: Wanted) {
        self.bytes += wanted.cost();
        let missing = wanted.object.missing().into_iter();
        self.waiting
            .extend(missing.map(|(digest, _)| (digest, Waiting::Commit(id))));
        self.order.insert(wanted.turn, id);
        self.wanted.insert(id, wanted);
    }

    fn remove(&mut self, id: &CommitId) -> Option<Wanted> {
        let wanted = self.wanted.remove(id)?;
        self.bytes -= wanted.cost();
        self.locked.remove(id);
        self.order.remove(&wanted.turn);
        for (digest, _) in wanted.object.missing() {
            self.waiting.remove(&(digest, Waiting::Commit(*id)));
        }
        if let Some(key) = &wanted.operation {
            if let Some(mut operation) = self.unlink_operation(key) {
                operation.commits.remove(id);
                if !operation.commits.is_empty() {
                    self.link_operation(*key, operation);
                }
            }
        }
        Some(wanted)
    }

    fn link_operation(&mut self, key: OperationKey, operation: Operation) {
        self.bytes += operation.object.cost();
        let missing = operation.object.missing().into_iter();
        self.waiting
            .extend(missing.map(|(digest, _)| (digest, Waiting::Operation(key))));
        self.operations.insert(key, operation);
    }

    fn unlink_operation(&mut self, key: &OperationKey) -> Option<Operation> {
        let operation = self.operations.remove(key)?;
        self.bytes -= operation.object.cost();
        for (digest, _) in operation.object.missing() {
            self.waiting.remove(&(digest, Waiting::Operation(*key)));
        }
        Some(operation)
    }

    /// Wait for a commit's root block, also if it is here: nothing else is known of
    /// the commit any more, so it has to be the next block that says something.
    fn restart(&mut self, id: CommitId, wanted: Wanted) {
        self.drop_block(&id.0);
        let wanted = Wanted {
            postponed: wanted.postponed,
            ..Wanted::new(wanted.turn, id)
        };
        self.insert(id, wanted);
    }

    fn drop_block(&mut self, digest: &Digest) {
        if let Some(block) = self.blocks.remove(digest) {
            self.bytes -= block.cost;
            self.opened.forget(digest);
        }
    }

    /// What was read from blocks counts with them.
    fn count_opened(&mut self) {
        for (digest, bytes) in self.opened.take_grown() {
            if let Some(block) = self.blocks.get_mut(&digest) {
                block.cost += bytes;
                self.bytes += bytes;
            }
        }
    }

    fn size_of(&self, part: &Part) -> usize {
        let blocks = part.found().iter().filter_map(|d| self.blocks.get(d));
        blocks.map(|block| block.cost).sum()
    }

    /// If there is too much, keep the commits that are ready, then what the first wanted
    /// commits have, and then the newest other blocks. This goes well below the limit, so
    /// that it need not be done for every block.
    fn shrink(&mut self) {
        if self.bytes <= self.max_bytes {
            return;
        }
        let low = self.max_bytes - self.max_bytes / 4;
        let mut total = self.ready_cost;
        let mut keep: HashSet<Digest> = HashSet::new();
        let mut operations = BTreeSet::new();
        let mut fitting = 0;
        let mut dropped = Vec::new();
        for id in self.order.values() {
            let wanted = &self.wanted[id];
            let mut cost = wanted.cost();
            let mut parts = vec![&wanted.object];
            if let Some(key) = wanted.operation.filter(|key| !operations.contains(key)) {
                let part = &self.operations[&key].object;
                cost += part.cost();
                parts.push(part);
            }
            if parts.iter().all(|part| part.found().is_empty()) {
                fitting += usize::from(dropped.is_empty());
                continue;
            }
            let found = parts.iter().flat_map(|part| part.found());
            let new: Vec<Digest> = found.filter(|d| !keep.contains(*d)).copied().collect();
            let blocks = new.iter().filter_map(|d| self.blocks.get(d));
            cost += blocks.map(|block| block.cost).sum::<usize>();
            let limit = if fitting == 0 { self.max_bytes } else { low };
            if dropped.is_empty() && total + cost <= limit {
                fitting += 1;
                total += cost;
                keep.extend(new);
                operations.extend(wanted.operation);
            } else {
                dropped.push(*id);
            }
        }
        if !dropped.is_empty() {
            self.fitting = self.fitting.min(fitting).max(1);
        }
        for id in dropped {
            if let Some(wanted) = self.remove(&id) {
                self.restart(id, wanted);
            }
        }
        let others = self.blocks.iter().filter(|(d, _)| !keep.contains(*d));
        let mut others: Vec<(u64, Digest)> = others.map(|(d, block)| (block.age, *d)).collect();
        others.sort_unstable();
        for (_, digest) in others.iter().rev() {
            total += self.blocks[digest].cost;
            if total > low {
                self.drop_block(digest);
            }
        }
        debug_assert_eq!(self.bytes, self.recount());
    }

    /// What `bytes` has to be.
    fn recount(&self) -> usize {
        let blocks = self.blocks.values().map(|block| block.cost);
        let wanted = self.wanted.values().map(Wanted::cost);
        let operations = self.operations.values().map(|o| o.object.cost());
        self.ready_cost + blocks.chain(wanted).chain(operations).sum::<usize>()
    }
}

enum ReadCommit {
    /// No read secret opens it.
    Locked,
    Incomplete(Part),
    /// The digests are those of the blocks of the commit object.
    Complete(Box<CommitHeader>, Vec<Digest>),
}

fn size_of(block: &BlockEnvelope) -> usize {
    block.ciphertext.len() + OVERHEAD
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::{open_block, seal_block, work, Commit};
    use crate::ids::{AuthorKeyId, ObjectId};
    use crate::object::{seal_object, seal_object_with, ObjectLayout};
    use crate::repo::DELTA_KIND;
    use crate::sign::SecretSigningKey;

    const SCOPE: CommitScope = CommitScope {
        repo: RepoId([1; 32]),
        branch: BranchId([2; 32]),
        epoch: Epoch(0),
    };
    const K_READ: Secret32 = Secret32([3; 32]);

    fn seal(kind: ObjectKind, plaintext: &[u8], chunk_size: usize) -> SealedObject {
        let layout = ObjectLayout {
            chunk_size,
            arity: 1024,
        };
        let id = ObjectId::random();
        seal_object_with(&K_READ, &SCOPE.context(kind), &id, plaintext, layout).unwrap()
    }

    /// The record of a commit that names `operation`.
    fn record(operation: &SealedObject, parents: u8) -> Vec<u8> {
        let author = SecretSigningKey::from_seed([4; 32]);
        let mut commit = Commit {
            repo: SCOPE.repo,
            branch: SCOPE.branch,
            epoch: SCOPE.epoch,
            parents: (0..parents).map(|n| CommitId([n; 32])).collect(),
            author: AuthorKeyId::from_bytes(author.public().to_bytes()),
            clock: 1,
            crdt_kind: DELTA_KIND.into(),
            operations: vec![ObjectRoot(operation.merkle_root().unwrap())],
            snapshot: None,
            author_sig: None,
        };
        commit.sign(&author);
        commit.encode()
    }

    fn inbox(max_bytes: usize) -> Inbox {
        let mut inbox = Inbox::new(SCOPE.repo, SCOPE.branch, max_bytes);
        // Another secret of the same epoch, which opens none of these.
        inbox.add_read_secret(SCOPE.epoch, Secret32([9; 32]));
        inbox.add_read_secret(SCOPE.epoch, K_READ);
        inbox
    }

    /// How often blocks are hashed and decrypted while they arrive, and how many links
    /// are looked at.
    fn work_for(blocks: &[Vec<u8>], commits: &[CommitId]) -> [usize; 3] {
        let mut inbox = inbox(1 << 30);
        commits.iter().for_each(|id| inbox.want(*id));
        let counters = [&work::HASHED, &work::DECRYPTED, &work::FOLLOWED];
        let before = counters.map(|c| c.get());
        for block in blocks {
            inbox.add_block(block).unwrap();
        }
        let after = counters.map(|c| c.get());
        let ready = inbox.take_ready();
        assert_eq!(ready.len(), commits.len());
        assert!(ready.iter().all(|(_, c)| c.unreadable().is_none()));
        assert_eq!(inbox.bytes, inbox.recount());
        [0, 1, 2].map(|i| after[i] - before[i])
    }

    fn encoded<'a>(blocks: impl IntoIterator<Item = &'a BlockEnvelope>) -> Vec<Vec<u8>> {
        blocks.into_iter().map(BlockEnvelope::encode).collect()
    }

    /// However many commits name one operation object.
    #[test]
    fn a_shared_operation_is_read_once() {
        let operation = seal(ObjectKind::Operation, &[7; 300], 1);
        let plaintext = record(&operation, 0);
        for n in [1, 20] {
            let commits: Vec<SealedObject> = (0..n)
                .map(|_| seal(ObjectKind::Commit, &plaintext, 4096))
                .collect();
            let ids: Vec<CommitId> = commits.iter().map(|c| c.commit_id().unwrap()).collect();
            let mut blocks = encoded(commits.iter().flat_map(|c| &c.blocks));
            blocks.extend(encoded(&operation.blocks));
            let [hashed, decrypted, followed] = work_for(&blocks, &ids);
            assert_eq!([hashed, decrypted], [blocks.len(); 2]);
            // Twice each link: when its block arrives, and for the whole object.
            assert_eq!(followed, 2 * n + 2 * 300);
        }
    }

    /// Several roots can share the other blocks of a commit object.
    #[test]
    fn a_block_of_several_commit_objects_is_opened_once() {
        let operation = seal(ObjectKind::Operation, b"x", 4096);
        let commit = seal(ObjectKind::Commit, &record(&operation, 0), 8);
        let ctx = SCOPE.context(ObjectKind::Commit);
        let (root, rest) = commit.blocks.split_first().unwrap();
        let node = open_block(&K_READ, &ctx, root).unwrap();
        let again = |n| {
            let (object, id, count) = (&root.object_id, &root.block_id, root.chunk_count);
            seal_block(&K_READ, &ctx, object, id, 0, count, [n; 24], &node).unwrap()
        };
        let roots: Vec<BlockEnvelope> = (0..20).map(again).collect();
        let ids: Vec<CommitId> = roots.iter().map(|r| r.commit_id()).collect();
        for order in [[0, 1, 2], [2, 1, 0]] {
            let parts = [encoded(&roots), encoded(rest), encoded(&operation.blocks)];
            let blocks = order.map(|i| parts[i].clone()).concat();
            let [hashed, decrypted, followed] = work_for(&blocks, &ids);
            assert_eq!([hashed, decrypted], [blocks.len(); 2]);
            // Each of the 20 follows each link at most twice, and the operation has one.
            assert!(followed <= 2 * (20 * rest.len() + 1), "{followed}");
        }
    }

    /// The blocks below an inner block take its place, whichever block arrives.
    #[test]
    fn blocks_are_named_in_the_order_of_the_object() {
        let layout = ObjectLayout {
            chunk_size: 1,
            arity: 3,
        };
        let ctx = SCOPE.context(ObjectKind::Operation);
        let operation =
            seal_object_with(&K_READ, &ctx, &ObjectId::random(), &[7; 27], layout).unwrap();
        let commit = seal(ObjectKind::Commit, &record(&operation, 0), 4096);
        // Where each block is in the object: its parent's place, then its own among the
        // children.
        let mut places: BTreeMap<BlockId, Vec<usize>> = BTreeMap::new();
        places.insert(operation.blocks[0].block_id, Vec::new());
        let mut inner = vec![operation.blocks[0].clone()];
        while let Some(block) = inner.pop() {
            let node = open_block(&K_READ, &ctx, &block).unwrap();
            let node = crate::object::node_links(&node, RECORD_LIMITS).unwrap();
            for (i, link) in node.children.iter().enumerate() {
                let place = [places[&block.block_id].as_slice(), &[i]].concat();
                places.insert(link.block, place);
                if node.level > 1 {
                    let child = operation.blocks.iter().find(|b| b.block_id == link.block);
                    inner.push(child.unwrap().clone());
                }
            }
        }
        assert_eq!(places.len(), operation.blocks.len());
        for reverse in [false, true] {
            let mut inbox = inbox(1 << 30);
            inbox.want(commit.commit_id().unwrap());
            for block in encoded(commit.blocks.iter().chain(&operation.blocks[..1])) {
                inbox.add_block(&block).unwrap();
            }
            while inbox.ready.is_empty() {
                let missing = inbox.missing().into_iter().map(|name| match name {
                    Missing::Block(id) => id,
                    other => panic!("{other:?}"),
                });
                let missing: Vec<BlockId> = missing.collect();
                assert!(missing.is_sorted_by_key(|id| &places[id]));
                let next = if reverse {
                    missing[missing.len() - 1]
                } else {
                    missing[missing.len() / 2]
                };
                let block = operation.blocks.iter().find(|b| b.block_id == next);
                inbox.add_block(&block.unwrap().encode()).unwrap();
            }
        }
    }

    fn check(inbox: &Inbox) {
        assert_eq!(inbox.bytes, inbox.recount());
        // One commit may be larger, or it would never get through.
        assert!(inbox.bytes <= inbox.max_bytes || inbox.ready.len() == 1);
        assert!(inbox.bytes <= inbox.max_bytes.max(inbox.ready_cost));
        assert_eq!(inbox.order.len() + inbox.locked.len(), inbox.wanted.len());
        for (turn, id) in &inbox.order {
            assert_eq!(inbox.wanted[id].turn, *turn);
        }
        let commits = inbox.wanted.iter().flat_map(|(id, w)| {
            let missing = w.object.missing().into_iter();
            let locked = inbox.locked.contains(id);
            missing.filter_map(move |m| (!locked).then_some((m.0, Waiting::Commit(*id))))
        });
        let operations = inbox.operations.iter().flat_map(|(key, o)| {
            let missing = o.object.missing().into_iter();
            missing.map(|m| (m.0, Waiting::Operation(*key)))
        });
        let waiting: BTreeSet<_> = commits.chain(operations).collect();
        assert!(inbox.waiting == waiting);
        for (key, operation) in &inbox.operations {
            for id in &operation.commits {
                assert_eq!(inbox.wanted[id].operation, Some(*key));
            }
        }
        // Whatever is known was read from blocks that are still here.
        for digest in inbox.opened.digests() {
            assert!(inbox.blocks.contains_key(digest));
        }
        let parts = inbox.wanted.values().map(|w| &w.object);
        let parts = parts.chain(inbox.operations.values().map(|o| &o.object));
        for digest in parts.flat_map(|part| part.found()) {
            assert!(inbox.blocks.contains_key(digest));
        }
    }

    /// Whatever happens in whatever order, the books are right, and every commit still
    /// gets through in the end.
    #[test]
    fn an_inbox_keeps_its_books() {
        let mut objects = Vec::new();
        let mut ids = Vec::new();
        for n in 0..12u8 {
            let payload = vec![n; usize::from(n % 4) * 900];
            let operation = seal(ObjectKind::Operation, &payload, 300);
            for _ in 0..1 + n % 3 {
                let commit = seal(ObjectKind::Commit, &record(&operation, 10 * n), 700);
                ids.push(commit.commit_id().unwrap());
                objects.push(commit);
            }
            objects.push(operation);
        }
        let blocks = encoded(objects.iter().flat_map(|o| &o.blocks));
        let by_name: HashMap<Digest, &Vec<u8>> = objects
            .iter()
            .flat_map(|o| &o.blocks)
            .zip(&blocks)
            .flat_map(|(b, bytes)| [(b.digest(), bytes), (b.block_id.0, bytes)])
            .collect();
        let mut state = 1u64;
        let mut random = move |n: usize| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize % n
        };
        for max_bytes in [50_000, 80_000, 200_000] {
            let mut inbox = Inbox::new(SCOPE.repo, SCOPE.branch, max_bytes);
            for step in 0..1500 {
                match random(20) {
                    0..=3 => inbox.want(ids[random(ids.len())]),
                    4 => inbox.forget(&ids[random(ids.len())]),
                    5 => {
                        if !inbox.postpone() {
                            inbox.retry();
                        }
                    }
                    6 | 7 => drop(inbox.take_ready()),
                    8 if step > 500 => inbox.add_read_secret(SCOPE.epoch, K_READ),
                    _ => {
                        inbox.add_block(&blocks[random(blocks.len())]).unwrap();
                    }
                }
                check(&inbox);
            }
            let mut left: BTreeSet<CommitId> = ids.iter().copied().collect();
            ids.iter().for_each(|id| inbox.want(*id));
            inbox.add_read_secret(SCOPE.epoch, K_READ);
            inbox.retry();
            for _ in 0..400 {
                for (_, commit) in inbox.take_ready() {
                    left.remove(&commit.id());
                }
                for name in inbox.missing() {
                    let name = match name {
                        Missing::Commit(id) => id.0,
                        Missing::Object(id) => id.0,
                        Missing::Block(id) => id.0,
                        Missing::ReadSecret(_) => panic!("all secrets are here"),
                    };
                    inbox.add_block(by_name[&name]).unwrap();
                    check(&inbox);
                    for (_, commit) in inbox.take_ready() {
                        left.remove(&commit.id());
                    }
                }
            }
            assert_eq!((left.len(), inbox.missing().len()), (0, 0), "{max_bytes}");
        }
    }

    /// Each commit has one turn, and another one after `retry`.
    #[test]
    fn postponed_commits_take_turns() {
        let operation = seal(ObjectKind::Operation, b"x", 4096);
        let commits = [0, 1, 2].map(|n| seal(ObjectKind::Commit, &record(&operation, n), 4096));
        let [a, b, c] = [0, 1, 2].map(|i| commits[i].commit_id().unwrap());
        // Room for one at a time.
        let mut inbox = inbox(12_000);
        [a, b, c].iter().for_each(|id| inbox.want(*id));
        assert_eq!(inbox.missing(), [Missing::Commit(a)]);
        assert!(!inbox.add_block(&operation.blocks[1].encode()).unwrap());
        for (more, next) in [(true, vec![b]), (true, vec![c]), (false, vec![])] {
            assert_eq!(inbox.postpone(), more);
            let next: Vec<Missing> = next.into_iter().map(Missing::Commit).collect();
            assert_eq!(inbox.missing(), next);
        }
        inbox.retry();
        assert_eq!(inbox.missing(), [Missing::Commit(a)]);
        assert!(inbox.postpone());
        assert_eq!(inbox.missing(), [Missing::Commit(b)]);
        for block in encoded(commits[1].blocks.iter().chain(&operation.blocks)) {
            inbox.add_block(&block).unwrap();
        }
        assert_eq!(inbox.take_ready().len(), 1);
        assert_eq!(inbox.missing(), [Missing::Commit(c)]);
        assert!(!inbox.postpone());
    }

    /// Nothing is kept of a try with a wrong secret, so it costs nothing.
    #[test]
    fn a_locked_commit_costs_only_its_block() {
        let operation = seal(ObjectKind::Operation, b"x", 4096);
        let commit = seal(ObjectKind::Commit, &record(&operation, 0), 4096);
        let mut inbox = Inbox::new(SCOPE.repo, SCOPE.branch, 1 << 20);
        inbox.want(commit.commit_id().unwrap());
        inbox.add_block(&commit.blocks[0].encode()).unwrap();
        for n in 10..20 {
            inbox.add_read_secret(SCOPE.epoch, Secret32([n; 32]));
            assert_eq!(inbox.bytes, size_of(&commit.blocks[0]));
            check(&inbox);
        }
    }

    /// Beside the blocks, each link is kept in the block that was read and in the list of
    /// what is missing or found.
    #[test]
    fn links_count_as_much_as_they_take() {
        use std::mem::size_of;
        const LINKS: usize = 300;
        let operation = seal(ObjectKind::Operation, &[7; LINKS], 1);
        let commit = seal(ObjectKind::Commit, &record(&operation, 0), 4096);
        let mut inbox = inbox(1 << 30);
        inbox.want(commit.commit_id().unwrap());
        let (last, others) = operation.blocks.split_last().unwrap();
        let beside = |inbox: &Inbox| {
            let blocks = inbox.blocks.values().map(|b| b.envelope.ciphertext.len());
            inbox.bytes - blocks.sum::<usize>()
        };
        for block in commit.blocks.iter().chain(&others[..1]) {
            inbox.add_block(&block.encode()).unwrap();
        }
        let link = size_of::<(crate::object::ChildLink, u64)>();
        let root = &inbox.blocks[&others[0].digest()];
        assert!(root.cost - root.envelope.ciphertext.len() >= LINKS * link);
        assert!(beside(&inbox) >= 2 * LINKS * link, "missing");
        for block in &others[1..] {
            inbox.add_block(&block.encode()).unwrap();
        }
        let found = link + size_of::<Digest>() + size_of::<Block>();
        assert!(beside(&inbox) >= LINKS * found, "found");
        // Nor is it far more, or little would fit.
        assert!(beside(&inbox) <= 2000 * LINKS);
        inbox.add_block(&last.encode()).unwrap();
        assert_eq!(inbox.take_ready().len(), 1);
    }

    /// Too low an estimate fetches what has to be dropped again, and too high a one waits
    /// for no reason.
    #[test]
    fn what_is_left_of_an_object_is_at_least_its_plaintext_and_its_blocks() {
        let cases = [
            (10_000, 4000, vec![10_000, 6000, 2000]),
            (3, 1, [3, 2, 1].map(|n| n * SMALLEST_BLOCK).to_vec()),
        ];
        for (len, chunk_size, expected) in cases {
            let operation = seal(ObjectKind::Operation, &vec![7; len], chunk_size);
            let commit = seal(ObjectKind::Commit, &record(&operation, 0), 4096);
            let mut inbox = inbox(1 << 30);
            inbox.want(commit.commit_id().unwrap());
            for block in encoded(&commit.blocks) {
                inbox.add_block(&block).unwrap();
            }
            let left = |inbox: &Inbox| inbox.operations.values().next().unwrap().object.left();
            assert_eq!(
                left(&inbox),
                2 * SMALLEST_BLOCK,
                "the root and what it names"
            );
            for (block, expected) in operation.blocks.iter().zip(expected) {
                inbox.add_block(&block.encode()).unwrap();
                assert_eq!(left(&inbox), expected);
            }
            // What a block took is not much more, if it is one of the smallest.
            let took = inbox.blocks[&operation.blocks[1].digest()].cost;
            let about = SMALLEST_BLOCK..SMALLEST_BLOCK + 100;
            assert!(chunk_size > 1 || about.contains(&took), "{took}");
        }
    }

    /// Five commits, each with four leaves of 4 KiB of which the last did not arrive, and
    /// before them some of which nothing did.
    fn incomplete(max_bytes: usize, empty: u8) -> (Inbox, Vec<CommitId>) {
        let mut inbox = inbox(max_bytes);
        (0..empty).for_each(|n| inbox.want(CommitId([n; 32])));
        let commits = (0..5).map(|n| {
            let operation = seal(ObjectKind::Operation, &[n; 16_000], 4096 - 4);
            let commit = seal(ObjectKind::Commit, &record(&operation, 0), 4096);
            let id = commit.commit_id().unwrap();
            inbox.want(id);
            let (_, first) = operation.blocks.split_last().unwrap();
            for block in encoded(commit.blocks.iter().chain(first)) {
                inbox.add_block(&block).unwrap();
            }
            id
        });
        let commits = commits.collect();
        (inbox, commits)
    }

    /// What is asked for next is as much as fitted when there was too much.
    #[test]
    fn an_inbox_remembers_how_many_commits_fitted() {
        for empty in [0, 2] {
            let (inbox, commits) = incomplete(170_000, empty);
            // Three of them stay below three quarters of the limit.
            let kept = |id| !inbox.wanted[id].object.found().is_empty();
            assert_eq!(
                commits.iter().map(kept).collect::<Vec<_>>(),
                [true, true, true, false, false]
            );
            assert_eq!(inbox.fitting, 3 + usize::from(empty));
        }
    }

    /// Half of the limit is for the commits that are asked for: for what is here of them and
    /// for what is still to come.
    #[test]
    fn an_inbox_asks_for_what_is_likely_to_fit() {
        let (inbox, commits) = incomplete(200_000, 0);
        assert_eq!((inbox.fitting, commits.len()), (usize::MAX, 5));
        assert_eq!(inbox.first(), commits[..2]);
        // Nothing is known of these. A commit and its operation have two blocks each,
        // so four take too much.
        let (inbox, _) = incomplete(2 * 13 * SMALLEST_BLOCK, 5);
        assert_eq!(inbox.first().len(), 3);
    }

    /// What was read of a commit counts, too, not only its blocks.
    #[test]
    fn an_inbox_bounds_what_it_knows_of_incomplete_commits() {
        let operation = seal(ObjectKind::Operation, b"x", 4096);
        let mut inbox = inbox(200_000);
        for _ in 0..40 {
            let commit = seal_object(
                &K_READ,
                &SCOPE.context(ObjectKind::Commit),
                &ObjectId::random(),
                &record(&operation, 255),
            )
            .unwrap();
            inbox.want(commit.commit_id().unwrap());
            for block in encoded(&commit.blocks) {
                inbox.add_block(&block).unwrap();
                check(&inbox);
            }
        }
        let known = inbox.wanted.values().filter(|w| w.header.is_some()).count();
        assert!((2..=5).contains(&known), "each has 255 parents, {known}");
    }
}
