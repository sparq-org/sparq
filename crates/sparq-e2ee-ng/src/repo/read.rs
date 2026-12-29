//! Reading objects whose blocks arrive one by one and in any order.

use crate::cbor::Limits;
use crate::envelope::{open_block, BlockContext, BlockEnvelope};
use crate::error::{Error, Result};
use crate::ids::{ReadSecretDigest, Secret32};
use crate::object::{check_root, node_links, ChildLink, Links, NodeLinks, ObjectLimits};
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;

/// Digest of an encrypted block.
pub(super) type Digest = [u8; 32];

/// Finds a block by its digest, so a damaged or substituted one is just not found.
pub(super) type Find<'a, 'b> = &'b dyn Fn(&Digest) -> Option<&'a BlockEnvelope>;

/// What the blocks at hand say about an object whose root block is known. The digests
/// are those of the blocks that say so, root first.
pub(super) enum Read {
    Plaintext(Vec<u8>, Vec<Digest>),
    /// The object is not well-formed or too large. The blocks that show it match
    /// the digest its author signed, so nobody can read it, and the rest of its
    /// blocks need not be fetched.
    Unusable(Error, Vec<Digest>),
    /// Nothing is wrong so far, but blocks are missing.
    Incomplete(Box<Incomplete>),
}

/// What was read, with the digests of the blocks that say so, or what is here so far.
pub(super) type Found<T> = core::result::Result<(T, Vec<Digest>), Box<Incomplete>>;

/// The part of an object that is here. Nothing is wrong with it.
pub(super) struct Incomplete {
    /// The root first.
    pub(super) found: Vec<Digest>,
    /// Links to blocks that are not here, and the level these have to be at, in the order
    /// in which they are in the object.
    pub(super) missing: Vec<(ChildLink, u64)>,
    links: Links,
    /// Plaintext bytes that the root declares, and that are here.
    declared: u64,
    plaintext_len: usize,
}

impl Incomplete {
    pub(super) fn plaintext_left(&self) -> u64 {
        self.declared.saturating_sub(self.plaintext_len as u64)
    }
}

/// Which read secret opens an object, and as what.
#[derive(Clone, Copy)]
pub(super) struct Under<'a> {
    pub(super) k_read: &'a Secret32,
    /// The digest of `k_read`, which also names the repo, the branch and the epoch.
    pub(super) name: ReadSecretDigest,
    pub(super) ctx: BlockContext,
}

/// What blocks say, so that each is decrypted once, however many objects have it and
/// however often they are looked at.
#[derive(Default)]
pub(super) struct Opened {
    /// By digest, read secret and kind of object.
    nodes: BTreeMap<(Digest, ReadSecretDigest, u8), Node>,
    leaves: BTreeMap<(Digest, ReadSecretDigest, u8), Result<Vec<u8>>>,
    /// How many bytes were added for which block since [`Self::take_grown`].
    grown: Vec<(Digest, usize)>,
}

/// The outer error: the block does not open. The inner one: it is no inner block.
type Node = Result<Result<NodeLinks>>;

/// What one block, or one result of opening it, is taken to occupy at most beside its
/// content.
pub(super) const OVERHEAD: usize = 512;
/// The same for one link or name.
pub(super) const LINK: usize = 128;

impl Opened {
    fn node(&mut self, under: &Under, digest: &Digest, env: &BlockEnvelope, cbor: Limits) -> &Node {
        match self
            .nodes
            .entry((*digest, under.name, under.ctx.kind as u8))
        {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => {
                let node = open_block(under.k_read, &under.ctx, env)
                    .map(|plaintext| node_links(&plaintext, cbor));
                let links = node
                    .iter()
                    .flatten()
                    .map(|n| n.children.len())
                    .sum::<usize>();
                self.grown.push((*digest, OVERHEAD + LINK * links));
                new.insert(node)
            }
        }
    }

    fn leaf(
        &mut self,
        under: &Under,
        digest: &Digest,
        env: &BlockEnvelope,
        max_len: usize,
    ) -> &Result<Vec<u8>> {
        match self
            .leaves
            .entry((*digest, under.name, under.ctx.kind as u8))
        {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => {
                let leaf = open_block(under.k_read, &under.ctx, env).and_then(|data| {
                    // Not kept: it cannot be part of a valid object.
                    if data.len() > max_len {
                        return Err(TOO_LONG);
                    }
                    Ok(data)
                });
                let len = leaf.as_ref().map_or(0, Vec::len);
                self.grown.push((*digest, OVERHEAD + len));
                new.insert(leaf)
            }
        }
    }

    /// Whether a root block opens under this secret. Nothing is kept if it does not.
    pub(super) fn opens(
        &mut self,
        under: &Under,
        digest: &Digest,
        root: &BlockEnvelope,
        cbor: Limits,
    ) -> Result<()> {
        let opens = self.node(under, digest, root, cbor);
        let opens = opens.as_ref().map(drop).map_err(Error::clone);
        if opens.is_err() {
            self.nodes
                .remove(&(*digest, under.name, under.ctx.kind as u8));
            self.grown.pop();
        }
        opens
    }

    pub(super) fn take_grown(&mut self) -> Vec<(Digest, usize)> {
        std::mem::take(&mut self.grown)
    }

    #[cfg(test)]
    pub(super) fn digests(&self) -> impl Iterator<Item = &Digest> {
        self.nodes
            .keys()
            .chain(self.leaves.keys())
            .map(|key| &key.0)
    }

    pub(super) fn forget(&mut self, digest: &Digest) {
        fn drop_from<T>(of: &mut BTreeMap<(Digest, ReadSecretDigest, u8), T>, digest: &Digest) {
            let first = (*digest, ReadSecretDigest([0; 32]), 0);
            let last = (*digest, ReadSecretDigest([0xff; 32]), u8::MAX);
            let keys: Vec<_> = of.range(first..=last).map(|(key, _)| *key).collect();
            for key in keys {
                of.remove(&key);
            }
        }
        drop_from(&mut self.nodes, digest);
        drop_from(&mut self.leaves, digest);
    }
}

const TOO_LONG: Error = Error::LimitExceeded("object plaintext exceeds limit");

/// Read an object by following digests from its root block, which has `root_digest`.
///
/// Each block and link is checked as soon as it is here, so that a flaw does not wait
/// for the rest. These are the checks of [`crate::object::open_object`].
pub(super) fn read_object<'a>(
    under: &Under,
    root_digest: Digest,
    root: &'a BlockEnvelope,
    find: Find<'a, '_>,
    limits: ObjectLimits,
    opened: &mut Opened,
) -> Read {
    let mut part = Incomplete {
        found: vec![root_digest],
        missing: Vec::new(),
        links: Links::new(root),
        declared: 0,
        plaintext_len: 0,
    };
    let mut walk = Walk::new(under, find, limits, opened, &mut part);
    match walk.object(root_digest, root) {
        Err(e) => Read::Unusable(e, part.found),
        Ok(None) => Read::Incomplete(Box::new(part)),
        Ok(Some(plaintext)) => Read::Plaintext(plaintext, part.found),
    }
}

/// Go on with an object when the missing block with this digest has arrived. Returns the
/// digests that are missing in its place.
///
/// `None` means that it is time for [`read_object`]: everything is here, or something is
/// wrong. What `part` found and misses is then unchanged.
///
/// This looks only at the block and at what is below it, so that all blocks of an object
/// together take about as long as reading it twice.
pub(super) fn resume<'a>(
    under: &Under,
    part: &mut Incomplete,
    arrived: &Digest,
    find: Find<'a, '_>,
    limits: ObjectLimits,
    opened: &mut Opened,
) -> Option<Vec<Digest>> {
    let mut at = (0..part.missing.len()).filter(|i| part.missing[*i].0.digest == *arrived);
    // Two links to one block are a flaw.
    let (Some(at), None) = (at.next(), at.next()) else {
        return None;
    };
    let found = part.found.len();
    let mut missing = std::mem::take(&mut part.missing);
    let read = Walk::new(under, find, limits, opened, part).go(vec![missing[at]]);
    let new = std::mem::take(&mut part.missing);
    if read.is_err() || (missing.len() == 1 && new.is_empty()) {
        part.found.truncate(found);
        part.missing = missing;
        return None;
    }
    let digests = new.iter().map(|m| m.0.digest).collect();
    missing.splice(at..=at, new);
    part.missing = missing;
    Some(digests)
}

struct Walk<'a, 'b> {
    under: &'b Under<'b>,
    find: Find<'a, 'b>,
    limits: ObjectLimits,
    opened: &'b mut Opened,
    part: &'b mut Incomplete,
    /// The levels and declared or real lengths of the blocks, in the order of the walk.
    lengths: Vec<(u64, u64)>,
    leaves: Vec<Digest>,
}

impl<'a, 'b> Walk<'a, 'b> {
    fn new(
        under: &'b Under<'b>,
        find: Find<'a, 'b>,
        limits: ObjectLimits,
        opened: &'b mut Opened,
        part: &'b mut Incomplete,
    ) -> Self {
        Walk {
            under,
            find,
            limits,
            opened,
            part,
            lengths: Vec::new(),
            leaves: Vec::new(),
        }
    }

    /// The plaintext, or `None` if something is missing. An error is a flaw in the object
    /// itself, and `found` then ends with the block that shows it.
    fn object(&mut self, digest: Digest, root: &BlockEnvelope) -> Result<Option<Vec<u8>>> {
        check_root(root, &self.limits)?;
        let children = self.visit(digest, root, None)?;
        self.part.declared = self.lengths[0].1;
        self.go(children)?;
        if !self.part.missing.is_empty() {
            return Ok(None);
        }
        self.part.links.check_complete()?;
        check_lengths(&self.lengths)?;
        let mut plaintext = Vec::with_capacity(self.part.plaintext_len);
        for digest in &self.leaves {
            let key = (*digest, self.under.name, self.under.ctx.kind as u8);
            if let Some(Ok(data)) = self.opened.leaves.get(&key) {
                plaintext.extend_from_slice(data);
            }
        }
        Ok(Some(plaintext))
    }

    /// Follow links, of which the last is the first in the object.
    fn go(&mut self, mut todo: Vec<(ChildLink, u64)>) -> Result<()> {
        while let Some((link, level)) = todo.pop() {
            let Some(block) = (self.find)(&link.digest) else {
                self.part.missing.push((link, level));
                continue;
            };
            self.part.found.push(link.digest);
            self.part.links.check(&link, block)?;
            self.part.links.count(block, &self.limits)?;
            todo.extend(self.visit(link.digest, block, Some(level))?);
        }
        Ok(())
    }

    /// Open one block. Returns its children, the last one first.
    fn visit(
        &mut self,
        digest: Digest,
        block: &BlockEnvelope,
        level: Option<u64>,
    ) -> Result<Vec<(ChildLink, u64)>> {
        let limits = &self.limits;
        if level == Some(0) {
            let max = limits.max_plaintext_len;
            let leaf = self.opened.leaf(self.under, &digest, block, max).as_ref();
            let len = leaf.map_err(Error::clone)?.len();
            self.part.plaintext_len += len;
            if self.part.plaintext_len > max {
                return Err(TOO_LONG);
            }
            self.lengths.push((0, len as u64));
            self.leaves.push(digest);
            return Ok(Vec::new());
        }
        let node = self.opened.node(self.under, &digest, block, limits.cbor);
        let node = node.as_ref().map_err(Error::clone)?;
        let node = node.as_ref().map_err(Error::clone)?;
        if node.level == 0 || level.is_some_and(|level| level != node.level) {
            return Err(Error::Integrity("merkle node level is wrong"));
        }
        if node.level > limits.max_level {
            return Err(Error::LimitExceeded("object merkle tree too deep"));
        }
        if node.plaintext_len > limits.max_plaintext_len as u64 {
            return Err(TOO_LONG);
        }
        if node.children.is_empty() {
            return Err(Error::Schema("merkle node has no children"));
        }
        for link in &node.children {
            self.part.links.follow(link)?;
        }
        self.lengths.push((node.level, node.plaintext_len));
        let children = node.children.iter().rev();
        Ok(children.map(|link| (*link, node.level - 1)).collect())
    }
}

/// Whether every inner block declares the length of what is below it. `blocks` are the
/// levels and lengths of a whole tree, each inner block before its children.
fn check_lengths(blocks: &[(u64, u64)]) -> Result<()> {
    // By level: the blocks after the current one whose parent is still to come.
    let mut open: BTreeMap<u64, u64> = BTreeMap::new();
    for (level, len) in blocks.iter().rev() {
        if *level > 0 && open.remove(&(level - 1)) != Some(*len) {
            return Err(Error::Integrity("merkle node subtree length mismatch"));
        }
        let sum = open.entry(*level).or_default();
        *sum = sum.saturating_add(*len);
    }
    Ok(())
}
