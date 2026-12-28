//! **Object chunker — Merkle-linked multi-block objects** (design §2 item 2,
//! §8.3 "objects are chunked into Merkle trees").
//!
//! [`envelope`](crate::envelope) seals **one** block. This module is the layer
//! above it: it splits an object plaintext (a large commit, CRDT operation set,
//! or materialized snapshot) into `N` leaf blocks and links them with internal
//! **Merkle node** blocks, so a single object can span many blocks while still
//! having one root identity.
//!
//! ```text
//!                 root node (chunk 0, level L)
//!                 ├── child link { block id, chunk index, SHA-256(child envelope) }
//!                 …
//!        node (level L-1)            node (level L-1)
//!        ├── leaf   ├── leaf         ├── leaf   ├── leaf
//! ```
//!
//! ## What the structure binds
//!
//! * The production helpers draw **random** block ids (§4.1/§8.3) — never hashes
//!   of plaintext or ciphertext — to avoid equality/confirmation leakage.
//! * A node's plaintext is the **encrypted parent** of its children: it carries,
//!   for each child, the child's random block id, its chunk index, and
//!   `SHA-256` of the child's canonical [`BlockEnvelope`] bytes. Those links are
//!   therefore authenticated *inside* the AEAD, invisible to a broker, and
//!   tamper-evident: changing any byte of any block changes its digest and
//!   breaks the chain up to the root.
//! * Because each digest covers the whole canonical child envelope, the root
//!   digest is the Merkle root of the entire object. For a commit root object
//!   that root digest is exactly `CommitId = SHA-256(canonical encrypted root
//!   envelope)` (§8.3) — see [`SealedObject::commit_id`].
//! * `chunk_index` `0` is **reserved for the root node**, and every block of an
//!   object carries the same `chunk_count` (the total block count). Opening
//!   rejects a duplicate `(object, chunk)` position, a block referenced twice, a
//!   missing child, and a block set whose size disagrees with `chunk_count`
//!   (§8.3 "implementations reject … duplicate `(object, chunk)` positions").
//!
//! [`open_object`] opens a block set held in memory. [`open_object_to`] walks the
//! same tree against a [`BlockStore`], fetching blocks on demand and writing the
//! plaintext to a sink.
//!
//! ## Honesty / audit boundary
//!
//! As with the rest of this crate, these properties are **designed/intended,
//! not proven**: the construction is research-grade and has had **no external
//! cryptographic review** (gated by `sq-qhy4`). Chunking is deliberately *not*
//! convergent/content-defined — a content-defined chunker would reintroduce the
//! plaintext-derived boundaries the profile rejects, so deduplication across
//! objects is intentionally sacrificed (design §2).
//!
//! ## Example
//!
//! ```
//! use sparq_e2ee_ng::envelope::{BlockContext, ObjectKind};
//! use sparq_e2ee_ng::ids::{BranchId, Epoch, ObjectId, RepoId, Secret32};
//! use sparq_e2ee_ng::object::{seal_object, ObjectLimits};
//!
//! let k_read = Secret32::random();
//! let ctx = BlockContext {
//!     repo: RepoId::random(),
//!     branch: BranchId::random(),
//!     epoch: Epoch(0),
//!     kind: ObjectKind::Snapshot,
//! };
//! let plaintext = vec![7u8; 400_000];           // spans several blocks
//! let sealed = seal_object(&k_read, &ctx, &ObjectId::random(), &plaintext)?;
//! assert!(sealed.block_count() > 1);
//! assert_eq!(sealed.open(&k_read, &ctx, ObjectLimits::default())?, plaintext);
//! # Ok::<(), sparq_e2ee_ng::Error>(())
//! ```

use crate::cbor::{enc_array, enc_bytes, enc_map, enc_uint, read_struct_map, Limits, Reader};
use crate::envelope::{open_block, seal_block, BlockContext, BlockEnvelope, PAD_CLASSES};
use crate::error::{Error, Result};
use crate::ids::{BlockId, CommitId, ObjectId, Secret32};
use crate::suite::AEAD_NONCE_LEN;
use rand_core::{OsRng, RngCore};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

/// The chunk index reserved for an object's Merkle **root** node block. No other
/// block of the object may occupy it, so a leaf can never be presented as a root.
pub const ROOT_CHUNK_INDEX: u64 = 0;

/// Default leaf chunk size: the largest plaintext that fits the 64 KiB padding
/// class exactly (the 4-byte pad header takes the remainder), so a full leaf
/// wastes no padding and its ciphertext stays well under the default
/// [`Limits::max_str_len`].
pub const DEFAULT_CHUNK_SIZE: usize = 65_536 - 4;

/// Default Merkle fan-out. At the default chunk size one level covers ~2 MiB,
/// two levels ~64 MiB, three ~2 GiB.
pub const DEFAULT_ARITY: usize = 32;

/// Largest fan-out accepted by [`ObjectLayout::validate`]. Chosen so a full
/// node's plaintext (and hence its ciphertext) stays under the default
/// [`Limits::max_str_len`] of 1 MiB, and its child array under the default
/// [`Limits::max_array_len`].
pub const MAX_ARITY: usize = 1024;

/// How [`seal_object_with`] shapes an object's Merkle tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectLayout {
    /// Plaintext bytes per leaf block. It must fit a padding class; a value far
    /// above [`DEFAULT_CHUNK_SIZE`] produces envelopes whose ciphertext field
    /// exceeds the default [`Limits::max_str_len`], so a deployment choosing one
    /// must raise the `Limits` it decodes blocks with to match.
    pub chunk_size: usize,
    /// Maximum children per internal Merkle node.
    pub arity: usize,
}

impl Default for ObjectLayout {
    fn default() -> Self {
        ObjectLayout { chunk_size: DEFAULT_CHUNK_SIZE, arity: DEFAULT_ARITY }
    }
}

impl ObjectLayout {
    /// Reject a layout that cannot produce a well-formed tree: a zero chunk
    /// size, a chunk that no padding class can hold, or a fan-out below 2
    /// (which would never converge to a single root) or above [`MAX_ARITY`].
    pub fn validate(&self) -> Result<()> {
        if self.chunk_size == 0 {
            return Err(Error::Schema("object chunk size must be non-zero"));
        }
        let largest = *PAD_CLASSES.last().expect("PAD_CLASSES is non-empty");
        if self.chunk_size.saturating_add(4) > largest {
            return Err(Error::LimitExceeded("object chunk size exceeds largest pad class"));
        }
        if self.arity < 2 {
            return Err(Error::Schema("object merkle arity must be at least 2"));
        }
        if self.arity > MAX_ARITY {
            return Err(Error::LimitExceeded("object merkle arity too large"));
        }
        Ok(())
    }
}

/// Fail-closed bounds applied when *opening* an object (§8.1 deployment limits).
/// They bound the work an attacker-supplied block set can force before any of it
/// is trusted.
#[derive(Debug, Clone, Copy)]
pub struct ObjectLimits {
    /// Largest accepted `chunk_count` (total blocks in one object).
    pub max_blocks: u64,
    /// Largest accepted sum of the padding classes of all blocks, in bytes. This is
    /// what an object takes up, however little plaintext it has. Checked with each
    /// block that is reached, not only at the end. By default there is no such limit.
    pub max_padded_len: u64,
    /// Largest accepted reassembled plaintext, in bytes.
    pub max_plaintext_len: usize,
    /// Largest accepted root node level, which bounds traversal depth (each
    /// step strictly decreases the level, so this bounds recursion).
    pub max_level: u64,
    /// Limits applied to every node plaintext decode.
    pub cbor: Limits,
}

impl Default for ObjectLimits {
    fn default() -> Self {
        ObjectLimits {
            max_blocks: 1 << 16,
            max_padded_len: u64::MAX,
            max_plaintext_len: 64 << 20,
            max_level: 64,
            cbor: Limits::default(),
        }
    }
}

/// A whole object sealed into a Merkle-linked set of encrypted blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedObject {
    /// The object id every block is bound to.
    pub object_id: ObjectId,
    /// Every block of the object, **root first** (the root is the block whose
    /// `chunk_index` is [`ROOT_CHUNK_INDEX`]); the remaining order is not
    /// significant, since a reader follows the authenticated child links.
    pub blocks: Vec<BlockEnvelope>,
}

impl SealedObject {
    /// The Merkle root block, fail-closed if the set is empty or its first block
    /// is not the reserved root chunk.
    pub fn root(&self) -> Result<&BlockEnvelope> {
        let root = self.blocks.first().ok_or(Error::Schema("sealed object has no blocks"))?;
        if root.chunk_index != ROOT_CHUNK_INDEX {
            return Err(Error::Schema("sealed object root is not chunk 0"));
        }
        Ok(root)
    }

    /// Total number of blocks (leaves plus internal Merkle nodes).
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// The sum of the padding classes of all blocks: what
    /// [`ObjectLimits::max_padded_len`] bounds.
    pub fn padded_len(&self) -> u64 {
        self.blocks.iter().fold(0, |sum: u64, b| sum.saturating_add(b.pad_class))
    }

    /// The Merkle root of the object: `SHA-256` of the canonical **encrypted**
    /// root envelope. Every block is transitively committed to by this value.
    pub fn merkle_root(&self) -> Result<[u8; 32]> {
        Ok(self.root()?.digest())
    }

    /// The same bytes as [`Self::merkle_root`], typed as a `CommitId` — for an
    /// object sealed with [`ObjectKind::Commit`](crate::envelope::ObjectKind)
    /// this *is* the commit identity of §8.3.
    pub fn commit_id(&self) -> Result<CommitId> {
        Ok(self.root()?.commit_id())
    }

    /// Verify and reassemble the object plaintext from this block set.
    pub fn open(
        &self,
        k_read: &Secret32,
        ctx: &BlockContext,
        limits: ObjectLimits,
    ) -> Result<Vec<u8>> {
        open_object(k_read, ctx, self.root()?, &self.blocks, limits)
    }
}

// ===========================================================================
// Merkle node plaintext (`ObjectNodeV0`)
// ===========================================================================

// wire keys of a node plaintext
const N_VERSION: u64 = 1;
const N_LEVEL: u64 = 2;
const N_CHILDREN: u64 = 3;
const N_LEN: u64 = 4;
const N_VERSION_VAL: u64 = 0;

// wire keys of one child link
const CH_BLOCK: u64 = 1;
const CH_CHUNK: u64 = 2;
const CH_DIGEST: u64 = 3;

/// One authenticated edge from a Merkle node to a child block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChildLink {
    pub(crate) block: BlockId,
    pub(crate) chunk_index: u64,
    pub(crate) digest: [u8; 32],
}

/// The decrypted plaintext of an internal Merkle node.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    /// `1` = children are leaves; `n > 1` = children are level-`n-1` nodes.
    level: u64,
    children: Vec<ChildLink>,
    /// Total plaintext bytes of the subtree rooted at this node.
    subtree_len: u64,
}

impl Node {
    fn encode(&self) -> Vec<u8> {
        let children: Vec<Vec<u8>> = self
            .children
            .iter()
            .map(|c| {
                enc_map(vec![
                    (CH_BLOCK, enc_bytes(c.block.as_bytes())),
                    (CH_CHUNK, enc_uint(c.chunk_index)),
                    (CH_DIGEST, enc_bytes(&c.digest)),
                ])
            })
            .collect();
        enc_map(vec![
            (N_VERSION, enc_uint(N_VERSION_VAL)),
            (N_LEVEL, enc_uint(self.level)),
            (N_CHILDREN, enc_array(&children)),
            (N_LEN, enc_uint(self.subtree_len)),
        ])
    }

    fn decode(bytes: &[u8], limits: Limits) -> Result<Self> {
        let mut r = Reader::new(bytes, limits);
        let mut version = None;
        let mut level = None;
        let mut children: Option<Vec<ChildLink>> = None;
        let mut subtree_len = None;
        read_struct_map(&mut r, |r, key| match key {
            N_VERSION => {
                version = Some(r.uint()?);
                Ok(true)
            }
            N_LEVEL => {
                level = Some(r.uint()?);
                Ok(true)
            }
            N_CHILDREN => {
                let n = r.array_header()?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(decode_child(r)?);
                }
                children = Some(v);
                Ok(true)
            }
            N_LEN => {
                subtree_len = Some(r.uint()?);
                Ok(true)
            }
            _ => Ok(false),
        })?;
        r.finish()?;
        if version != Some(N_VERSION_VAL) {
            return Err(Error::Schema("object node version"));
        }
        Ok(Node {
            level: level.ok_or(Error::Schema("missing node level"))?,
            children: children.ok_or(Error::Schema("missing node children"))?,
            subtree_len: subtree_len.ok_or(Error::Schema("missing node subtree length"))?,
        })
    }
}

fn decode_child(r: &mut Reader<'_>) -> Result<ChildLink> {
    let mut block = None;
    let mut chunk_index = None;
    let mut digest = None;
    read_struct_map(r, |r, key| match key {
        CH_BLOCK => {
            block = Some(BlockId::from_bytes(r.bytes_fixed::<32>()?));
            Ok(true)
        }
        CH_CHUNK => {
            chunk_index = Some(r.uint()?);
            Ok(true)
        }
        CH_DIGEST => {
            digest = Some(r.bytes_fixed::<32>()?);
            Ok(true)
        }
        _ => Ok(false),
    })?;
    Ok(ChildLink {
        block: block.ok_or(Error::Schema("missing child block id"))?,
        chunk_index: chunk_index.ok_or(Error::Schema("missing child chunk index"))?,
        digest: digest.ok_or(Error::Schema("missing child digest"))?,
    })
}

// ===========================================================================
// Seal
// ===========================================================================

/// Chunk `plaintext` into a Merkle-linked block set with the default
/// [`ObjectLayout`]. All block ids and nonces are freshly random.
pub fn seal_object(
    k_read: &Secret32,
    ctx: &BlockContext,
    object: &ObjectId,
    plaintext: &[u8],
) -> Result<SealedObject> {
    seal_object_with(k_read, ctx, object, plaintext, ObjectLayout::default())
}

/// [`seal_object`] with an explicit layout.
///
/// The tree is built bottom-up: leaves take chunk indices `1..=leaf_count`,
/// internal nodes take the indices after them level by level, and the single
/// top node takes the reserved [`ROOT_CHUNK_INDEX`]. An object always has a node
/// root — even a one-leaf object — so a leaf is never mistakable for a root.
pub fn seal_object_with(
    k_read: &Secret32,
    ctx: &BlockContext,
    object: &ObjectId,
    plaintext: &[u8],
    layout: ObjectLayout,
) -> Result<SealedObject> {
    seal_object_deterministic(k_read, ctx, object, plaintext, layout, |_| {
        let block = BlockId::random();
        let mut nonce = [0u8; AEAD_NONCE_LEN];
        OsRng.fill_bytes(&mut nonce);
        (block, nonce)
    })
}

/// Seal an object with caller-supplied block ids and nonces for reproducible vectors.
///
/// `block_material` receives each chunk index once, in sealing order: leaves,
/// then internal nodes bottom-up, then the root at index `0`. It returns that
/// block's id and nonce. With fixed inputs and material, all wire bytes are
/// deterministic; the returned blocks remain root-first.
///
/// Callers must supply distinct block ids and never reuse a nonce with the same
/// derived block key for different plaintexts. Production callers should use
/// [`seal_object`] or [`seal_object_with`] for fresh random ids and nonces.
///
/// # Errors
///
/// Returns an error for an invalid layout, block-count or plaintext-length
/// overflow, or a plaintext that exceeds the largest padding class.
pub fn seal_object_deterministic(
    k_read: &Secret32,
    ctx: &BlockContext,
    object: &ObjectId,
    plaintext: &[u8],
    layout: ObjectLayout,
    mut block_material: impl FnMut(u64) -> (BlockId, [u8; AEAD_NONCE_LEN]),
) -> Result<SealedObject> {
    layout.validate()?;

    // An empty object still has exactly one (empty) leaf, so the tree shape is
    // uniform and `open_object` never has to special-case a childless root.
    let leaf_count = plaintext.len().div_ceil(layout.chunk_size).max(1);

    // Level sizes bottom-up: index 0 is the leaves, the last entry is always 1
    // (the root). A single leaf still gets one node level above it.
    let mut level_sizes = vec![leaf_count];
    loop {
        let n = level_sizes[level_sizes.len() - 1].div_ceil(layout.arity);
        level_sizes.push(n);
        if n == 1 {
            break;
        }
    }
    let total = level_sizes
        .iter()
        .try_fold(0usize, |acc, n| acc.checked_add(*n))
        .ok_or(Error::LimitExceeded("object block count overflow"))?;
    let chunk_count =
        u64::try_from(total).map_err(|_| Error::LimitExceeded("object block count overflow"))?;

    let mut blocks: Vec<BlockEnvelope> = Vec::with_capacity(total);
    let mut next_index: u64 = ROOT_CHUNK_INDEX + 1;

    // Leaves.
    let mut lower: Vec<(ChildLink, u64)> = Vec::with_capacity(leaf_count);
    for i in 0..leaf_count {
        let start = i * layout.chunk_size;
        let end = (start + layout.chunk_size).min(plaintext.len());
        let data = plaintext.get(start..end).unwrap_or(&[]);
        let index = next_index;
        next_index += 1;
        let (block, nonce) = block_material(index);
        let env = seal_block(k_read, ctx, object, &block, index, chunk_count, nonce, data)?;
        lower.push((
            ChildLink { block: env.block_id, chunk_index: index, digest: env.digest() },
            data.len() as u64,
        ));
        blocks.push(env);
    }

    // Internal Merkle levels, bottom-up.
    for level in 1..level_sizes.len() {
        let is_root_level = level == level_sizes.len() - 1;
        let mut upper: Vec<(ChildLink, u64)> = Vec::with_capacity(level_sizes[level]);
        for group in lower.chunks(layout.arity) {
            let index = if is_root_level {
                ROOT_CHUNK_INDEX
            } else {
                let i = next_index;
                next_index += 1;
                i
            };
            let subtree_len = group
                .iter()
                .try_fold(0u64, |acc, (_, len)| acc.checked_add(*len))
                .ok_or(Error::LimitExceeded("object plaintext length overflow"))?;
            let node = Node {
                level: level as u64,
                children: group.iter().map(|(link, _)| *link).collect(),
                subtree_len,
            };
            let (block, nonce) = block_material(index);
            let env =
                seal_block(k_read, ctx, object, &block, index, chunk_count, nonce, &node.encode())?;
            upper.push((
                ChildLink { block: env.block_id, chunk_index: index, digest: env.digest() },
                subtree_len,
            ));
            blocks.push(env);
        }
        lower = upper;
    }

    // The root is the last block sealed; move it to the front.
    blocks.rotate_right(1);
    Ok(SealedObject { object_id: *object, blocks })
}

// ===========================================================================
// Open
// ===========================================================================

/// Where [`open_object_to`] fetches blocks from: an in-memory map, a local
/// database, or a client asking a broker.
///
/// The store is **untrusted**. It may be missing blocks or return wrong ones;
/// every returned envelope is checked against the block id, position and digest
/// its encrypted parent recorded before it is decrypted. What the opener cannot
/// bound is the envelope a store hands it, so an implementation that receives
/// bytes from a peer must decode them under [`Limits`]
/// ([`BlockEnvelope::decode`]).
pub trait BlockStore {
    /// Fetch the block with this id: `Ok(None)` if the store does not hold it,
    /// [`Error::Store`] if it could not find out. One open asks for each id at
    /// most once.
    fn get(&mut self, id: &BlockId) -> Result<Option<BlockEnvelope>>;
}

/// An in-memory store, over owned or borrowed envelopes.
impl<B: Borrow<BlockEnvelope>> BlockStore for BTreeMap<BlockId, B> {
    fn get(&mut self, id: &BlockId) -> Result<Option<BlockEnvelope>> {
        Ok(BTreeMap::get(self, id).map(|b| b.borrow().clone()))
    }
}

/// Verify a Merkle-linked block set and reassemble the object plaintext.
///
/// `blocks` is **exactly** the object's block set, in any order, including
/// `root`; a caller holding a larger store filters it by `object_id` first, or
/// uses [`open_object_to`], which fetches from it. Any extra, duplicate, or
/// missing block is rejected rather than ignored.
///
/// Every child is checked against the digest, block id, chunk index, object id,
/// and chunk count its **encrypted parent** recorded, so a substituted,
/// reordered, duplicated, or missing block fails closed before its plaintext is
/// used, and every block must be reachable from the root exactly once.
pub fn open_object(
    k_read: &Secret32,
    ctx: &BlockContext,
    root: &BlockEnvelope,
    blocks: &[BlockEnvelope],
    limits: ObjectLimits,
) -> Result<Vec<u8>> {
    check_root(root, &limits)?;
    if blocks.len() as u64 != root.chunk_count {
        return Err(Error::Schema("object block set size does not match chunk count"));
    }

    let mut index: BTreeMap<BlockId, &BlockEnvelope> = BTreeMap::new();
    for b in blocks {
        if b.object_id != root.object_id {
            return Err(Error::Schema("block set contains another object's block"));
        }
        if index.insert(b.block_id, b).is_some() {
            return Err(Error::Schema("duplicate block id in object block set"));
        }
    }

    // The root must itself be a member of `blocks`, and be *the* block that set
    // holds under its id. Otherwise a caller could drop the real root, add any
    // other block to keep `blocks.len()` matching `chunk_count`, and still reach
    // `visited.len() == chunk_count` by traversing an externally supplied root —
    // accepting a set that is not exactly the object's blocks.
    let indexed_root =
        *index.get(&root.block_id).ok_or(Error::Schema("object root is not in the block set"))?;
    if indexed_root != root {
        return Err(Error::Schema("object root differs from the block set entry with its id"));
    }

    open_object_to(k_read, ctx, root, &mut index, Vec::new(), limits)
}

/// Open an object by walking its Merkle tree from `root`, fetching each block
/// from `store` only when the walk reaches it and writing leaf plaintext to
/// `sink` in object order. Returns the (flushed) sink once the whole object has
/// checked out.
///
/// The checks are those of [`open_object`], except that a store may hold blocks
/// of other objects: what must be exact is the set *reachable from the root*,
/// `chunk_count` blocks, each referenced once.
///
/// `root` itself has no parent to vouch for it: opening it shows only that a
/// holder of `k_read` sealed it in this context. A caller that got it from an
/// untrusted store and knows which object it wants compares
/// [`BlockEnvelope::commit_id`] with the expected value first.
///
/// # Bytes already written when this fails
///
/// Each leaf is authenticated before it is written, but whether the object is
/// complete and well-formed is only known at the end. **Output is not to be
/// trusted, or acted on, until this returns `Ok`**: after an error the sink may
/// hold a truncated object. That is why the sink is taken by value and given
/// back only on success; on error it is dropped. Pass one that discards its
/// content on drop, such as a `Vec` or a self-deleting temporary file. Dropping
/// is not enough for a named file, whose content stays, and dropping a
/// [`BufWriter`](std::io::BufWriter) *writes its buffer out*: the caller must
/// then delete the file on `Err`. A caller that passes `&mut sink` likewise
/// does the discarding itself.
///
/// # Memory
///
/// Working copies of one block, the child lists of one root-to-leaf path (at
/// most `limits.max_level` lists of `limits.cbor.max_array_len` entries), and a
/// fixed-size record per block, of which there are at most `limits.max_blocks`.
/// Neither the block set nor the plaintext is held, so raising
/// `limits.max_plaintext_len` for a large object costs no memory here.
///
/// ```
/// use sparq_e2ee_ng::envelope::{BlockContext, BlockEnvelope, ObjectKind};
/// use sparq_e2ee_ng::ids::{BlockId, BranchId, Epoch, ObjectId, RepoId, Secret32};
/// use sparq_e2ee_ng::object::{open_object_to, seal_object, ObjectLimits};
/// use std::collections::BTreeMap;
///
/// let k_read = Secret32::random();
/// let ctx = BlockContext {
///     repo: RepoId::random(),
///     branch: BranchId::random(),
///     epoch: Epoch(0),
///     kind: ObjectKind::Snapshot,
/// };
/// let sealed = seal_object(&k_read, &ctx, &ObjectId::random(), &[7u8; 200_000])?;
/// let root = sealed.root()?.clone();
/// // Any `BlockStore`; a map is one.
/// let mut store: BTreeMap<BlockId, BlockEnvelope> =
///     sealed.blocks.into_iter().map(|b| (b.block_id, b)).collect();
///
/// let out = open_object_to(
///     &k_read, &ctx, &root, &mut store, Vec::new(), ObjectLimits::default(),
/// )?;
/// assert_eq!(out, [7u8; 200_000]);
/// # Ok::<(), sparq_e2ee_ng::Error>(())
/// ```
pub fn open_object_to<S: BlockStore + ?Sized, W: Write>(
    k_read: &Secret32,
    ctx: &BlockContext,
    root: &BlockEnvelope,
    store: &mut S,
    sink: W,
    limits: ObjectLimits,
) -> Result<W> {
    check_root(root, &limits)?;
    let mut opener = Opener {
        k_read,
        ctx,
        store,
        links: Links::new(root),
        limits,
        sink,
        written: 0,
    };
    let node = opener.open_node(root)?;
    opener.visit(node, None)?;

    // Completeness: exactly the declared number of blocks was reachable.
    opener.links.check_complete()?;
    opener.sink.flush().map_err(|e| Error::Sink(e.kind()))?;
    Ok(opener.sink)
}

/// What can be rejected from the root's clear fields alone, before any work.
// preflight-allow: guard-untested — private; tested through `open_object` and `Inbox`
pub(crate) fn check_root(root: &BlockEnvelope, limits: &ObjectLimits) -> Result<()> {
    if root.chunk_index != ROOT_CHUNK_INDEX {
        return Err(Error::Schema("object root is not chunk 0"));
    }
    if root.chunk_count < 2 {
        return Err(Error::Schema("object chunk count must include a root and a leaf"));
    }
    if root.chunk_count > limits.max_blocks {
        return Err(Error::LimitExceeded("object block count exceeds limit"));
    }
    check_padded_len(root.pad_class, limits)
}

fn check_padded_len(len: u64, limits: &ObjectLimits) -> Result<()> {
    if len > limits.max_padded_len {
        return Err(Error::LimitExceeded("object blocks exceed the size limit"));
    }
    Ok(())
}

/// The links followed so far in one object, which must name every block and every
/// position at most once, and the size of the blocks they led to.
pub(crate) struct Links {
    object: ObjectId,
    chunk_count: u64,
    padded_len: u64,
    visited: BTreeSet<BlockId>,
    positions: BTreeSet<u64>,
}

impl Links {
    pub(crate) fn new(root: &BlockEnvelope) -> Self {
        Links {
            object: root.object_id,
            chunk_count: root.chunk_count,
            padded_len: root.pad_class,
            visited: BTreeSet::from([root.block_id]),
            positions: BTreeSet::from([root.chunk_index]),
        }
    }

    /// Check a link against the root and the links before it.
    pub(crate) fn follow(&mut self, link: &ChildLink) -> Result<()> {
        #[cfg(test)]
        crate::envelope::work::FOLLOWED.set(crate::envelope::work::FOLLOWED.get() + 1);
        if link.chunk_index == ROOT_CHUNK_INDEX {
            return Err(Error::Schema("only the root may occupy chunk 0"));
        }
        if link.chunk_index >= self.chunk_count {
            return Err(Error::Schema("chunk index is not below the chunk count"));
        }
        if !self.visited.insert(link.block) {
            return Err(Error::Schema("object block referenced more than once"));
        }
        if self.visited.len() as u64 > self.chunk_count {
            return Err(Error::Schema("object has more blocks than its chunk count"));
        }
        if !self.positions.insert(link.chunk_index) {
            return Err(Error::Schema("duplicate (object, chunk) position"));
        }
        Ok(())
    }

    /// Check a block against the link that names it, all but the digest.
    pub(crate) fn check(&self, link: &ChildLink, child: &BlockEnvelope) -> Result<()> {
        if child.block_id != link.block
            || child.object_id != self.object
            || child.chunk_count != self.chunk_count
            || child.chunk_index != link.chunk_index
        {
            return Err(Error::Integrity("child block does not match its merkle link"));
        }
        Ok(())
    }

    /// Check, once all links were followed, that there are as many blocks as declared.
    // preflight-allow: guard-untested — private; tested through `open_object` and `Inbox`
    pub(crate) fn check_complete(&self) -> Result<()> {
        if self.visited.len() as u64 != self.chunk_count {
            return Err(Error::Schema("object block count does not match chunk count"));
        }
        Ok(())
    }

    /// Count a block that is the one its link names. The sum only grows, so an object
    /// that is too large is refused whichever of its blocks come first.
    pub(crate) fn count(&mut self, child: &BlockEnvelope, limits: &ObjectLimits) -> Result<()> {
        self.padded_len = self.padded_len.saturating_add(child.pad_class);
        check_padded_len(self.padded_len, limits)
    }
}

struct Opener<'a, S: ?Sized, W> {
    k_read: &'a Secret32,
    ctx: &'a BlockContext,
    store: &'a mut S,
    links: Links,
    limits: ObjectLimits,
    sink: W,
    written: usize,
}

impl<S: BlockStore + ?Sized, W: Write> Opener<'_, S, W> {
    fn open_node(&self, env: &BlockEnvelope) -> Result<Node> {
        Node::decode(&open_block(self.k_read, self.ctx, env)?, self.limits.cbor)
    }

    /// Fetch the block a link names and check it against that link. Repeats are
    /// rejected before the store is asked, so a hostile tree cannot make one open
    /// fetch more than `chunk_count` blocks.
    fn fetch(&mut self, link: &ChildLink) -> Result<BlockEnvelope> {
        self.links.follow(link)?;
        let child =
            self.store.get(&link.block)?.ok_or(Error::Schema("object child block is missing"))?;
        // The digest covers the whole canonical child envelope, so it alone
        // is binding; the field checks make a mismatch diagnosable.
        self.links.check(link, &child)?;
        if child.digest() != link.digest {
            return Err(Error::Integrity("merkle child digest mismatch"));
        }
        self.links.count(&child, &self.limits)?;
        Ok(child)
    }

    /// Walk everything under one opened Merkle node, writing leaf plaintext to
    /// the sink in object order. Returns the subtree's plaintext length.
    ///
    /// `expected_level` is `None` only for the root (whose level is read from
    /// its own authenticated plaintext and bounded by `limits.max_level`).
    /// Because every recursive step decreases the level by exactly one and a
    /// level of `0` is not a node, recursion depth is bounded by `max_level`.
    fn visit(&mut self, node: Node, expected_level: Option<u64>) -> Result<u64> {
        let level = match expected_level {
            Some(expected) => {
                if node.level != expected {
                    return Err(Error::Integrity("merkle node level does not match its parent"));
                }
                expected
            }
            None => {
                if node.level == 0 {
                    return Err(Error::Schema("object root node has level 0"));
                }
                if node.level > self.limits.max_level {
                    return Err(Error::LimitExceeded("object merkle tree too deep"));
                }
                if node.subtree_len > self.limits.max_plaintext_len as u64 {
                    return Err(Error::LimitExceeded("object plaintext exceeds limit"));
                }
                node.level
            }
        };
        if node.children.is_empty() {
            return Err(Error::Schema("merkle node has no children"));
        }

        let mut subtree_len: u64 = 0;
        for link in &node.children {
            let child = self.fetch(link)?;
            let len = if level == 1 {
                let data = open_block(self.k_read, self.ctx, &child)?;
                self.written = self.written.saturating_add(data.len());
                if self.written > self.limits.max_plaintext_len {
                    return Err(Error::LimitExceeded("object plaintext exceeds limit"));
                }
                self.sink.write_all(&data).map_err(|e| Error::Sink(e.kind()))?;
                data.len() as u64
            } else {
                let child_node = self.open_node(&child)?;
                // Not held while its subtree is walked.
                drop(child);
                self.visit(child_node, Some(level - 1))?
            };
            subtree_len = subtree_len
                .checked_add(len)
                .ok_or(Error::Malformed("object length overflow"))?;
        }

        if subtree_len != node.subtree_len {
            return Err(Error::Integrity("merkle node subtree length mismatch"));
        }
        Ok(subtree_len)
    }
}

/// One Merkle node, for a caller that collects an object's blocks before it opens
/// the object.
#[derive(Debug, Clone)]
pub(crate) struct NodeLinks {
    pub(crate) level: u64,
    /// Plaintext bytes the node declares for everything below it.
    pub(crate) plaintext_len: u64,
    pub(crate) children: Vec<ChildLink>,
}

/// Decode the plaintext of one Merkle node.
pub(crate) fn node_links(plaintext: &[u8], limits: Limits) -> Result<NodeLinks> {
    let node = Node::decode(plaintext, limits)?;
    Ok(NodeLinks {
        level: node.level,
        plaintext_len: node.subtree_len,
        children: node.children,
    })
}
