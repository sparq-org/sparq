//! Reading objects from blocks that arrive one by one and in any order.

use super::commit::{CommitHeader, CommitScope, OpenedCommit, SealedCommit};
use super::Snapshot;
use crate::cbor::Limits;
use crate::envelope::{open_block, BlockContext, BlockEnvelope, ObjectKind, PAD_CLASSES};
use crate::error::{Error, Result};
use crate::ids::{
    BlockId, BranchId, CommitId, Epoch, ObjectRoot, ReadSecretDigest, RepoId, Secret32,
};
use crate::object::{node_links, open_object, NodeLinks, ObjectLimits, SealedObject};
use std::collections::hash_map::Entry;
use std::collections::{btree_map, BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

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
/// what is missing. An error is a flaw in the object itself.
fn collect<'a>(
    k_read: &Secret32,
    ctx: &BlockContext,
    blocks: &mut Vec<&'a BlockEnvelope>,
    find: &dyn Fn(&Digest) -> Option<&'a BlockEnvelope>,
    limits: ObjectLimits,
    opened: &mut Opened,
) -> Result<Vec<(BlockId, Digest)>> {
    let root = blocks[0];
    if root.chunk_count > limits.max_blocks {
        return Err(Error::LimitExceeded("object has too many blocks"));
    }
    let root_digest = root.digest();
    let mut seen = BTreeSet::from([root_digest]);
    let mut leaves = Vec::new();
    let mut missing = Vec::new();
    // Nodes to follow, with the level their parent gives them.
    let mut nodes: Vec<(Digest, &BlockEnvelope, Option<u64>)> = vec![(root_digest, root, None)];
    while let Some((digest, env, expected)) = nodes.pop() {
        let node = match opened.nodes.entry(digest) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => new.insert(node_links(k_read, ctx, env, limits.cbor)?),
        };
        if node.level == 0 || expected.is_some_and(|level| level != node.level) {
            return Err(Error::Integrity("merkle node level is wrong"));
        }
        if node.plaintext_len > limits.max_plaintext_len as u64 {
            return Err(Error::LimitExceeded("object plaintext exceeds limit"));
        }
        for (id, digest) in node.children.iter().copied() {
            if !seen.insert(digest) || seen.len() as u64 > root.chunk_count {
                return Err(Error::Schema("object links more blocks than it has"));
            }
            let Some(block) = find(&digest) else {
                missing.push((id, digest));
                continue;
            };
            blocks.push(block);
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

#[derive(Default)]
struct Pending {
    header: Option<(CommitHeader, SealedObject)>,
    missing: BTreeMap<Digest, Missing>,
    /// By the read secret that was tried.
    opened: HashMap<(Epoch, ReadSecretDigest), Opened>,
}

/// Turns blocks, received in any order, into commits for [`super::Repo::admit`].
///
/// Give it the ids of the commits to look for ([`Self::want`]: announced ones,
/// and what [`super::Repo::missing`] names), the read secrets, and every block
/// that arrives. It says what is [`missing`](Self::missing) and hands out the
/// commits that are complete. A block that matches no digest is never used.
///
/// Blocks are kept up to a size limit; the oldest are dropped first and then
/// reported missing again. The limit has to exceed the size of the largest
/// commit; one that does not fit is never handed out.
pub struct Inbox {
    repo: RepoId,
    branch: BranchId,
    /// Competing transitions start the same epoch with different secrets.
    secrets: BTreeMap<(Epoch, ReadSecretDigest), Secret32>,
    max_bytes: usize,
    bytes: usize,
    blocks: HashMap<Digest, BlockEnvelope>,
    age: VecDeque<Digest>,
    pending: BTreeMap<CommitId, Pending>,
    waiting: HashMap<Digest, BTreeSet<CommitId>>,
    locked: BTreeSet<CommitId>,
    ready: Vec<(SealedCommit, OpenedCommit)>,
}

/// What each block is taken to occupy besides its ciphertext.
const BLOCK_OVERHEAD: usize = 512;

impl Inbox {
    /// An inbox for one branch that keeps about `max_bytes` of blocks.
    pub fn new(repo: RepoId, branch: BranchId, max_bytes: usize) -> Self {
        Inbox {
            repo,
            branch,
            secrets: BTreeMap::new(),
            max_bytes,
            bytes: 0,
            blocks: HashMap::new(),
            age: VecDeque::new(),
            pending: BTreeMap::new(),
            waiting: HashMap::new(),
            locked: BTreeSet::new(),
            ready: Vec::new(),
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
        if let btree_map::Entry::Vacant(new) = self.pending.entry(id) {
            new.insert(Pending::default());
            self.advance(id);
        }
    }

    /// Stop looking for a commit.
    pub fn forget(&mut self, id: &CommitId) {
        self.locked.remove(id);
        let Some(pending) = self.pending.remove(id) else {
            return;
        };
        for digest in pending.missing.keys() {
            if let Some(ids) = self.waiting.get_mut(digest) {
                ids.remove(id);
                if ids.is_empty() {
                    self.waiting.remove(digest);
                }
            }
        }
    }

    /// Take in the encoding of one block. An error means it is not a block.
    pub fn add_block(&mut self, bytes: &[u8]) -> Result<()> {
        // Whatever an author can seal has to be readable: the largest padding
        // class and an authentication tag.
        let largest = PAD_CLASSES.iter().max().copied().unwrap_or(0) + 16;
        let limits = Limits {
            max_str_len: largest,
            ..Limits::default()
        };
        let block = BlockEnvelope::decode(bytes, limits)?;
        let digest = block.digest();
        if self.blocks.contains_key(&digest) {
            return Ok(());
        }
        self.bytes += block.ciphertext.len() + BLOCK_OVERHEAD;
        self.blocks.insert(digest, block);
        self.age.push_back(digest);
        // Each block can be the one that shows an object to be unusable, so do
        // not wait for the others.
        for id in self.waiting.get(&digest).cloned().unwrap_or_default() {
            self.advance(id);
        }
        while self.bytes > self.max_bytes {
            let Some(oldest) = self.age.pop_front() else {
                break;
            };
            if let Some(block) = self.blocks.remove(&oldest) {
                self.bytes -= block.ciphertext.len() + BLOCK_OVERHEAD;
            }
        }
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
        std::mem::take(&mut self.ready)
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
        let Some(block) = self.blocks.get(root.as_bytes()) else {
            return Ok(Err(vec![Missing::Object(root)]));
        };
        let k_read = self
            .secrets
            .get(&(scope.epoch, read_secret))
            .ok_or(Error::Schema("no read secret"))?;
        let find = |digest: &Digest| self.blocks.get(digest);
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

    /// Get as far as possible with a commit, and note what it waits for.
    fn advance(&mut self, id: CommitId) {
        let Some(mut pending) = self.pending.remove(&id) else {
            return;
        };
        for digest in std::mem::take(&mut pending.missing).into_keys() {
            if let Some(ids) = self.waiting.get_mut(&digest) {
                ids.remove(&id);
                if ids.is_empty() {
                    self.waiting.remove(&digest);
                }
            }
        }
        match self.read(id, &mut pending) {
            Ok(Some(commit)) => {
                self.ready.push(commit);
                return;
            }
            Ok(None) => {
                self.locked.insert(id);
            }
            Err(missing) => {
                for (digest, _) in &missing {
                    self.waiting.entry(*digest).or_default().insert(id);
                }
                pending.missing = missing.into_iter().collect();
            }
        }
        self.pending.insert(id, pending);
    }

    /// `Ok(None)` if no read secret opens the commit.
    fn read(
        &self,
        id: CommitId,
        pending: &mut Pending,
    ) -> Fetched<Option<(SealedCommit, OpenedCommit)>> {
        let find = |digest: &Digest| self.blocks.get(digest);
        let Pending { header, opened, .. } = pending;
        if header.is_none() {
            let root = find(id.as_bytes()).ok_or(vec![(*id.as_bytes(), Missing::Commit(id))])?;
            // The block does not say its epoch. Most are in the latest.
            // Prefer a secret that gives a valid commit.
            let mut read = None;
            for (key, k_read) in self.secrets.iter().rev() {
                let (scope, opened) = (self.scope(key.0), opened.entry(*key).or_default());
                let Ok(this) = CommitHeader::read(k_read, &scope, root, &find, opened) else {
                    continue;
                };
                let invalid = matches!(&this, Ok((header, _)) if header.commit().is_err());
                if read.is_none() || !invalid {
                    read = Some(this);
                }
                if !invalid {
                    break;
                }
            }
            let Some(read) = read else { return Ok(None) };
            *header = Some(read?);
            opened.clear();
        }
        let Some((header, commit)) = header else {
            return Ok(None);
        };
        let Some(k_read) = self.secrets.get(&header.read_secret()) else {
            return Ok(None);
        };
        let (opened, operations) = header.read_operations(
            k_read,
            &find,
            opened.entry(header.read_secret()).or_default(),
        )?;
        Ok(Some((
            SealedCommit {
                commit: commit.clone(),
                operations,
                snapshot: None,
            },
            opened,
        )))
    }
}

/// Inner blocks as something to ask for.
pub(super) fn name_blocks(blocks: Vec<(BlockId, Digest)>) -> Vec<(Digest, Missing)> {
    blocks
        .into_iter()
        .map(|(id, digest)| (digest, Missing::Block(id)))
        .collect()
}
