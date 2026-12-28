//! Reading objects from blocks that arrive one by one and in any order.

use super::commit::{CommitHeader, CommitScope, OpenedCommit, SealedCommit, RECORD_LIMITS};
use super::Snapshot;
use crate::cbor::Limits;
use crate::envelope::{open_block, BlockContext, BlockEnvelope, ObjectKind, PAD_CLASSES};
use crate::error::{Error, Result};
use crate::ids::{
    BlockId, BranchId, CommitId, Epoch, ObjectRoot, ReadSecretDigest, RepoId, Secret32,
};
use crate::object::{
    check_root, node_links, open_object, Links, NodeLinks, ObjectLimits, SealedObject,
};
use std::collections::btree_map::Entry;
use std::collections::{hash_map, BTreeMap, BTreeSet, HashMap, HashSet};

/// Digest of an encrypted block.
pub(super) type Digest = [u8; 32];

/// Something read from blocks, or the blocks that are missing for it.
pub(super) type Fetched<T> = core::result::Result<T, Vec<(Digest, Missing)>>;

/// What the blocks at hand say about an object whose root block is known. The
/// sealed objects hold the blocks that say so, and nothing else.
pub(super) enum Read {
    Plaintext(Vec<u8>, SealedObject),
    /// The object is not well-formed or too large. The blocks that show it match
    /// the digest its author signed, so nobody can read it, and the rest of its
    /// blocks need not be fetched.
    Unusable(Error, SealedObject),
    /// Nothing is wrong so far, but these blocks are not here.
    Incomplete(Vec<(BlockId, Digest)>),
}

/// Blocks of an incomplete object that were opened already, so that each block
/// that arrives costs no more than itself. For objects of one kind and epoch.
#[derive(Default)]
pub(super) struct Opened {
    nodes: HashMap<Digest, NodeLinks>,
    leaves: HashSet<Digest>,
}

/// Read an object by following digests from `root`. `find` looks a block up by
/// its digest, so a damaged or substituted block is just not found.
pub(super) fn read_object<'a>(
    k_read: &Secret32,
    ctx: &BlockContext,
    root: &'a BlockEnvelope,
    find: &dyn Fn(&Digest) -> Option<&'a BlockEnvelope>,
    limits: ObjectLimits,
    opened: &mut Opened,
) -> Read {
    let mut blocks = vec![root];
    let missing = collect(k_read, ctx, &mut blocks, find, limits, opened);
    if let Ok(missing @ [_, ..]) = missing.as_deref() {
        return Read::Incomplete(missing.to_vec());
    }
    let blocks = blocks.into_iter().cloned().collect();
    let object = SealedObject {
        object_id: root.object_id,
        blocks,
    };
    match missing.and_then(|_| open_object(k_read, ctx, root, &object.blocks, limits)) {
        Ok(plaintext) => Read::Plaintext(plaintext, object),
        Err(e) => Read::Unusable(e, object),
    }
}

/// Add what can be reached from the root, the one element of `blocks`, and return
/// what is missing. An error is a flaw in the object itself. Each block and link is
/// checked as soon as it is here, so that a flaw does not wait for the rest.
fn collect<'a>(
    k_read: &Secret32,
    ctx: &BlockContext,
    blocks: &mut Vec<&'a BlockEnvelope>,
    find: &dyn Fn(&Digest) -> Option<&'a BlockEnvelope>,
    limits: ObjectLimits,
    opened: &mut Opened,
) -> Result<Vec<(BlockId, Digest)>> {
    let root = blocks[0];
    check_root(root, &limits)?;
    let root_digest = root.digest();
    let mut links = Links::new(root);
    let mut leaves = Vec::new();
    let mut missing = Vec::new();
    // Nodes to follow, with the level their parent gives them.
    let mut nodes: Vec<(Digest, &BlockEnvelope, Option<u64>)> = vec![(root_digest, root, None)];
    while let Some((digest, env, expected)) = nodes.pop() {
        let node = match opened.nodes.entry(digest) {
            hash_map::Entry::Occupied(known) => known.into_mut(),
            hash_map::Entry::Vacant(new) => new.insert(node_links(k_read, ctx, env, limits.cbor)?),
        };
        if node.level == 0 || expected.is_some_and(|level| level != node.level) {
            return Err(Error::Integrity("merkle node level is wrong"));
        }
        if node.level > limits.max_level {
            return Err(Error::LimitExceeded("object merkle tree too deep"));
        }
        if node.plaintext_len > limits.max_plaintext_len as u64 {
            return Err(Error::LimitExceeded("object plaintext exceeds limit"));
        }
        if node.children.is_empty() {
            return Err(Error::Schema("merkle node has no children"));
        }
        for link in &node.children {
            links.follow(link)?;
            let digest = link.digest;
            let Some(block) = find(&digest) else {
                missing.push((link.block, digest));
                continue;
            };
            // Before the checks: a block that fails one is what shows the flaw.
            blocks.push(block);
            links.check(link, block)?;
            links.count(block, &limits)?;
            if node.level > 1 {
                nodes.push((digest, block, Some(node.level - 1)));
            } else {
                leaves.push((digest, block));
            }
        }
    }
    if !missing.is_empty() {
        for (digest, leaf) in leaves {
            if !opened.leaves.contains(&digest) {
                open_block(k_read, ctx, leaf)?;
                opened.leaves.insert(digest);
            }
        }
    }
    Ok(missing)
}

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

/// A commit that is looked for.
#[derive(Default)]
struct Pending {
    /// The secret that opens it.
    secret: Option<SecretKey>,
    /// The record, and the blocks it was read from.
    header: Option<(CommitHeader, Vec<(Digest, Missing)>)>,
    missing: BTreeMap<Digest, Missing>,
    opened: Opened,
    age: Option<u64>,
}

/// What each block, commit or name of something is taken to occupy at most, besides
/// ciphertext and payload.
const OVERHEAD: usize = 512;

impl Pending {
    /// About how many bytes were kept for this commit, or 0 if nothing was.
    fn cost(&self) -> usize {
        if self.secret.is_none() {
            return 0;
        }
        let names = self.header.as_ref().map_or(0, |(header, blocks)| {
            let commit = header.commit().ok();
            blocks.len() + commit.map_or(0, |c| c.parents.len())
        });
        let links: usize = self.opened.nodes.values().map(|n| n.children.len()).sum();
        let opened = self.opened.nodes.len() + self.opened.leaves.len();
        OVERHEAD * (1 + self.missing.len()) + OVERHEAD / 4 * (names + links + opened)
    }
}

/// Which read secret. Competing transitions start one epoch with different ones.
type SecretKey = (Epoch, ReadSecretDigest);

/// Something that takes up space.
enum Held {
    Block(Digest),
    Pending(CommitId),
    Ready,
}

/// Turns blocks, received in any order, into commits for [`super::Repo::admit`].
///
/// Give it the ids of the commits to look for ([`Self::want`]: announced ones,
/// and what [`super::Repo::missing`] names), the read secrets, and every block
/// that arrives. It says what is [`missing`](Self::missing) and hands out the
/// commits that are complete. A block that matches no digest is never used.
///
/// Everything read from blocks is kept up to one size limit: the blocks, what is
/// known of commits that are not complete, and the commits that were not taken yet.
/// The oldest are dropped first and then reported missing again. A complete commit
/// is kept beside its blocks until it is taken, and one whose blocks do not fit is
/// never handed out: see [`Self::new`] for a limit that is large enough. The ids and
/// the secrets are the caller's to bound.
pub struct Inbox {
    repo: RepoId,
    branch: BranchId,
    secrets: BTreeMap<SecretKey, Secret32>,
    max_bytes: usize,
    bytes: usize,
    /// Everything that counts towards `bytes`, with its share, oldest first.
    by_age: BTreeMap<u64, (Held, usize)>,
    next_age: u64,
    blocks: HashMap<Digest, (u64, BlockEnvelope)>,
    pending: BTreeMap<CommitId, Pending>,
    /// Which commits wait for a block.
    waiting: BTreeSet<(Digest, CommitId)>,
    locked: BTreeSet<CommitId>,
    /// By age.
    ready: BTreeMap<u64, (SealedCommit, OpenedCommit)>,
}

impl Inbox {
    /// An inbox for one branch that keeps about `max_bytes`.
    ///
    /// That should be at least twice the largest commit. 40 MiB is enough for every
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
            by_age: BTreeMap::new(),
            next_age: 0,
            blocks: HashMap::new(),
            pending: BTreeMap::new(),
            waiting: BTreeSet::new(),
            locked: BTreeSet::new(),
            ready: BTreeMap::new(),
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
    }

    fn scope(&self, epoch: Epoch) -> CommitScope {
        CommitScope {
            repo: self.repo,
            branch: self.branch,
            epoch,
        }
    }

    /// Look for a commit. Does nothing if it is being looked for already.
    pub fn want(&mut self, id: CommitId) {
        if let Entry::Vacant(new) = self.pending.entry(id) {
            new.insert(Pending::default());
            self.advance(id);
        }
    }

    /// Stop looking for a commit.
    pub fn forget(&mut self, id: &CommitId) {
        self.locked.remove(id);
        self.unlink(id);
    }

    /// Take in the encoding of one block. An error means it is not a block.
    pub fn add_block(&mut self, bytes: &[u8]) -> Result<()> {
        // Whatever an author can seal has to be readable: the largest padding
        // class and an authentication tag.
        let largest = PAD_CLASSES.iter().max().copied().unwrap_or(0) + 16;
        let limits = Limits {
            max_str_len: largest,
            ..RECORD_LIMITS
        };
        let block = BlockEnvelope::decode(bytes, limits)?;
        let digest = block.digest();
        if self.blocks.contains_key(&digest) {
            return Ok(());
        }
        let age = self.keep(Held::Block(digest), size_of([&block]));
        self.blocks.insert(digest, (age, block));
        // Each block can be the one that shows an object to be unusable, so do
        // not wait for the others.
        let ids = (digest, CommitId([0; 32]))..=(digest, CommitId([0xff; 32]));
        let waiting: Vec<CommitId> = self.waiting.range(ids).map(|(_, id)| *id).collect();
        for id in waiting {
            self.advance(id);
        }
        self.shrink();
        Ok(())
    }

    /// Everything to fetch, each once.
    pub fn missing(&self) -> Vec<Missing> {
        let blocks = self
            .pending
            .values()
            .flat_map(|p| p.missing.values().copied());
        let secrets = self.locked.iter().map(|id| Missing::ReadSecret(*id));
        let all: BTreeSet<Missing> = blocks.chain(secrets).collect();
        all.into_iter().collect()
    }

    /// The commits completed since the last call. Admit them in any order.
    ///
    /// The sealed commit is what to store: opening it again gives the same result.
    /// It has no snapshot, and of an [unreadable](OpenedCommit::unreadable)
    /// operation object only the blocks that show this.
    pub fn take_ready(&mut self) -> Vec<(SealedCommit, OpenedCommit)> {
        let ready = std::mem::take(&mut self.ready);
        for age in ready.keys() {
            self.release(*age);
        }
        ready.into_values().collect()
    }

    /// The snapshot that `commit` names, or what is missing of it. `limits` are
    /// local: a snapshot has no fixed size limit.
    ///
    /// A replica that starts from the snapshot should keep the sealed object: the
    /// commit names these exact blocks, so the snapshot cannot be sealed anew.
    pub fn snapshot(
        &self,
        commit: &OpenedCommit,
        limits: ObjectLimits,
    ) -> Result<core::result::Result<(SealedObject, Snapshot), Vec<Missing>>> {
        let (scope, read_secret, root) = commit.snapshot_object()?;
        let ctx = scope.context(ObjectKind::Snapshot);
        let Some(block) = self.block(root.as_bytes()) else {
            return Ok(Err(vec![Missing::Object(root)]));
        };
        let k_read = self
            .secrets
            .get(&(scope.epoch, read_secret))
            .ok_or(Error::Schema("no read secret"))?;
        let find = |digest: &Digest| self.block(digest);
        match read_object(k_read, &ctx, block, &find, limits, &mut Opened::default()) {
            Read::Plaintext(plaintext, sealed) => commit
                .check_snapshot(&plaintext)
                .map(|snapshot| Ok((sealed, snapshot))),
            Read::Unusable(e, _) => Err(e),
            Read::Incomplete(blocks) => Ok(Err(blocks
                .into_iter()
                .map(|(id, _)| Missing::Block(id))
                .collect())),
        }
    }

    fn block(&self, digest: &Digest) -> Option<&BlockEnvelope> {
        self.blocks.get(digest).map(|(_, block)| block)
    }

    /// Get as far as possible with a commit, and note what it waits for.
    fn advance(&mut self, id: CommitId) {
        let Some(mut pending) = self.unlink(&id) else {
            return;
        };
        match self.read(id, &mut pending) {
            Ok(Some((sealed, opened))) => {
                let objects = [&sealed.commit].into_iter().chain(&sealed.operations);
                let blocks = size_of(objects.flat_map(|o| &o.blocks));
                let record = opened.body.as_ref().map_or(0, |body| body.size());
                let age = self.keep(Held::Ready, pending.cost() + blocks + record);
                self.ready.insert(age, (sealed, opened));
            }
            Ok(None) => {
                self.locked.insert(id);
                self.pending.insert(id, pending);
            }
            Err(missing) => {
                pending.missing = missing.into_iter().collect();
                self.link(id, pending);
            }
        }
        // Many commits can wait for one block.
        self.shrink();
    }

    /// `Ok(None)` if no read secret opens the commit.
    fn read(
        &self,
        id: CommitId,
        pending: &mut Pending,
    ) -> Fetched<Option<(SealedCommit, OpenedCommit)>> {
        let find = |digest: &Digest| self.block(digest);
        let Pending {
            secret,
            header,
            opened,
            ..
        } = pending;
        let root_name = (*id.as_bytes(), Missing::Commit(id));
        if secret.is_none() {
            let root = find(id.as_bytes()).ok_or(vec![root_name])?;
            // A block opens under one secret only, and does not say which. Most are
            // in the latest epoch.
            let mut keys = self.secrets.iter().rev();
            let opens = |((epoch, _), k_read): &(&SecretKey, &Secret32)| {
                self.scope(*epoch).check_opens(k_read, root).is_ok()
            };
            *secret = keys.find(opens).map(|(key, _)| *key);
        }
        let Some((key, k_read)) = secret.and_then(|key| Some((key, self.secrets.get(&key)?)))
        else {
            return Ok(None);
        };
        if header.is_none() {
            let root = find(id.as_bytes()).ok_or(vec![root_name])?;
            let (read, object) =
                CommitHeader::read(k_read, &self.scope(key.0), root, &find, opened)?;
            // The first one is the root, which is named by the id.
            let inner = object.blocks.iter().skip(1);
            let inner = inner.map(|b| (b.digest(), Missing::Block(b.block_id)));
            *header = Some((read, [root_name].into_iter().chain(inner).collect()));
            *opened = Opened::default();
        }
        let Some((header, names)) = header else {
            return Ok(None);
        };
        // Blocks can be dropped after they were read.
        let mut blocks = Vec::with_capacity(names.len());
        let mut missing = Vec::new();
        for name in names.iter() {
            match find(&name.0) {
                Some(block) => blocks.push(block.clone()),
                None => missing.push(*name),
            }
        }
        if !missing.is_empty() {
            return Err(missing);
        }
        let commit = SealedObject {
            object_id: blocks[0].object_id,
            blocks,
        };
        let (opened, operations) = header.read_operations(k_read, &find, opened)?;
        Ok(Some((
            SealedCommit {
                commit,
                operations,
                snapshot: None,
            },
            opened,
        )))
    }

    // ----- what is held ----------------------------------------------------

    /// Take a commit out of `pending`.
    fn unlink(&mut self, id: &CommitId) -> Option<Pending> {
        let mut pending = self.pending.remove(id)?;
        for digest in std::mem::take(&mut pending.missing).into_keys() {
            self.waiting.remove(&(digest, *id));
        }
        if let Some(age) = pending.age.take() {
            self.release(age);
        }
        Some(pending)
    }

    /// Put a commit that waits for blocks into `pending`.
    fn link(&mut self, id: CommitId, mut pending: Pending) {
        let waits = pending.missing.keys().map(|digest| (*digest, id));
        self.waiting.extend(waits);
        let cost = pending.cost();
        pending.age = (cost > 0).then(|| self.keep(Held::Pending(id), cost));
        self.pending.insert(id, pending);
    }

    /// Count something as the newest. Returns its age.
    fn keep(&mut self, held: Held, cost: usize) -> u64 {
        let age = self.next_age;
        self.next_age += 1;
        self.by_age.insert(age, (held, cost));
        self.bytes += cost;
        age
    }

    fn release(&mut self, age: u64) {
        if let Some((_, cost)) = self.by_age.remove(&age) {
            self.bytes -= cost;
        }
    }

    /// Drop the oldest until the rest fits, but never the newest: it is what the
    /// caller is working on, and a commit that was just completed.
    fn shrink(&mut self) {
        while self.bytes > self.max_bytes && self.by_age.len() > 1 {
            let Some((&age, (held, _))) = self.by_age.first_key_value() else {
                return;
            };
            match *held {
                Held::Block(digest) => {
                    self.blocks.remove(&digest);
                }
                Held::Pending(id) => {
                    self.unlink(&id);
                    self.restart(id);
                }
                Held::Ready => {
                    if let Some((_, opened)) = self.ready.remove(&age) {
                        self.restart(opened.id());
                    }
                }
            }
            self.release(age);
        }
    }

    /// Wait for a commit's root block, also if it is here: nothing else is known of
    /// the commit any more, so it has to be the next block that says something.
    fn restart(&mut self, id: CommitId) {
        if let Some((age, _)) = self.blocks.remove(id.as_bytes()) {
            self.release(age);
        }
        if !self.pending.contains_key(&id) {
            let missing = BTreeMap::from([(*id.as_bytes(), Missing::Commit(id))]);
            let pending = Pending {
                missing,
                ..Pending::default()
            };
            self.link(id, pending);
        }
    }
}

fn size_of<'a>(blocks: impl IntoIterator<Item = &'a BlockEnvelope>) -> usize {
    let blocks = blocks.into_iter();
    blocks.map(|b| b.ciphertext.len() + OVERHEAD).sum()
}

/// Inner blocks as something to ask for.
pub(super) fn name_blocks(blocks: Vec<(BlockId, Digest)>) -> Vec<(Digest, Missing)> {
    blocks
        .into_iter()
        .map(|(id, digest)| (digest, Missing::Block(id)))
        .collect()
}
