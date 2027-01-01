//! Behavioral tests for the object chunker: multi-block seal/open round-trips,
//! the Merkle-link authentication, and the fail-closed rejections a tampered,
//! truncated, padded, or reordered block set must produce.

use sparq_e2ee_ng::cbor::{enc_array, enc_bytes, enc_map, enc_uint, Limits};
use sparq_e2ee_ng::envelope::{seal_block, BlockContext, BlockEnvelope, ObjectKind, PAD_CLASSES};
use sparq_e2ee_ng::error::Error;
use sparq_e2ee_ng::ids::{BlockId, BranchId, Epoch, ObjectId, RepoId, Secret32};
use sparq_e2ee_ng::object::{
    open_object, open_object_to, seal_object, seal_object_with, BlockStore, ObjectLayout,
    ObjectLimits, SealedObject, MAX_ARITY, ROOT_CHUNK_INDEX,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;

fn key() -> Secret32 {
    Secret32([4u8; 32])
}

fn ctx() -> BlockContext {
    BlockContext {
        repo: RepoId::from_bytes([1u8; 32]),
        branch: BranchId::from_bytes([2u8; 32]),
        epoch: Epoch(7),
        kind: ObjectKind::Snapshot,
    }
}

/// A deliberately tiny layout so a few hundred bytes already build a multi-level
/// Merkle tree (leaves of 8 bytes, fan-out 2).
fn tiny() -> ObjectLayout {
    ObjectLayout { chunk_size: 8, arity: 2 }
}

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

// ============================================================================
// Round-trips
// ============================================================================

#[test]
fn object_roundtrip_spans_many_blocks() {
    let (k, c) = (key(), ctx());
    let plaintext = sample(400_000); // > 6 default-size leaves
    let sealed = seal_object(&k, &c, &ObjectId::random(), &plaintext).unwrap();

    assert!(sealed.block_count() > 1, "a large object must span blocks");
    assert_eq!(sealed.open(&k, &c, ObjectLimits::default()).unwrap(), plaintext);
}

#[test]
fn object_roundtrip_across_sizes_and_depths() {
    let (k, c) = (key(), ctx());
    // 0 -> one empty leaf; 8/9 -> the leaf boundary; 600 -> a 7-level tree
    // under `tiny()` (75 leaves, fan-out 2).
    for len in [0usize, 1, 7, 8, 9, 16, 17, 100, 600] {
        let plaintext = sample(len);
        let sealed =
            seal_object_with(&k, &c, &ObjectId::random(), &plaintext, tiny()).unwrap();
        let got = sealed.open(&k, &c, ObjectLimits::default()).unwrap();
        assert_eq!(got, plaintext, "round-trip failed at len {len}");
        assert!(sealed.block_count() >= 2, "an object always has a node root");
    }
}

#[test]
fn object_structure_invariants() {
    let (k, c) = (key(), ctx());
    let sealed =
        seal_object_with(&k, &c, &ObjectId::random(), &sample(300), tiny()).unwrap();

    let root = sealed.root().unwrap();
    assert_eq!(root.chunk_index, ROOT_CHUNK_INDEX);
    assert_eq!(root.chunk_count as usize, sealed.block_count());

    let mut positions: Vec<u64> = Vec::new();
    for b in &sealed.blocks {
        assert_eq!(b.object_id, sealed.object_id);
        assert_eq!(b.chunk_count, root.chunk_count, "all blocks share chunk_count");
        positions.push(b.chunk_index);
    }
    positions.sort_unstable();
    let expected: Vec<u64> = (0..sealed.block_count() as u64).collect();
    assert_eq!(positions, expected, "chunk positions are 0..n with no duplicates");

    // Only the root sits at the reserved position.
    assert_eq!(
        sealed.blocks.iter().filter(|b| b.chunk_index == ROOT_CHUNK_INDEX).count(),
        1
    );
}

#[test]
fn object_ids_are_random_not_content_derived() {
    let (k, c) = (key(), ctx());
    let plaintext = sample(200);
    let object = ObjectId::random();
    let a = seal_object_with(&k, &c, &object, &plaintext, tiny()).unwrap();
    let b = seal_object_with(&k, &c, &object, &plaintext, tiny()).unwrap();

    assert_eq!(a.open(&k, &c, ObjectLimits::default()).unwrap(), plaintext);
    assert_eq!(b.open(&k, &c, ObjectLimits::default()).unwrap(), plaintext);
    assert_eq!(a.block_count(), b.block_count());
    for (x, y) in a.blocks.iter().zip(b.blocks.iter()) {
        assert_ne!(x.block_id, y.block_id, "block ids must be freshly random");
        assert_ne!(x.nonce, y.nonce, "nonces must be freshly random");
        assert_ne!(x.ciphertext, y.ciphertext, "sealing must be randomized");
    }
    assert_ne!(a.merkle_root().unwrap(), b.merkle_root().unwrap());
}

#[test]
fn object_merkle_root_is_the_root_block_digest() {
    let (k, c) = (key(), ctx());
    let sealed =
        seal_object_with(&k, &c, &ObjectId::random(), &sample(50), tiny()).unwrap();
    let root = sealed.root().unwrap();
    assert_eq!(sealed.merkle_root().unwrap(), root.digest());
    assert_eq!(sealed.commit_id().unwrap().as_bytes(), &root.digest());
    // The digest really is over the canonical encrypted envelope.
    let reencoded = BlockEnvelope::decode(&root.encode(), Limits::default()).unwrap();
    assert_eq!(reencoded.digest(), root.digest());
}

// ============================================================================
// Fail-closed rejections
// ============================================================================

/// Open a block set that is not the one `seal_object_with` produced.
fn open_mutated(
    sealed: &SealedObject,
    mutate: impl FnOnce(&mut Vec<BlockEnvelope>),
) -> Result<Vec<u8>, Error> {
    let (k, c) = (key(), ctx());
    let mut blocks = sealed.blocks.clone();
    mutate(&mut blocks);
    let root = blocks[0].clone();
    open_object(&k, &c, &root, &blocks, ObjectLimits::default())
}

fn sealed_sample() -> SealedObject {
    seal_object_with(&key(), &ctx(), &ObjectId::random(), &sample(300), tiny()).unwrap()
}

#[test]
fn object_tampered_child_ciphertext_fails_closed() {
    let sealed = sealed_sample();
    // Flip a bit in a non-root block: its digest no longer matches the digest
    // its encrypted parent authenticated.
    let got = open_mutated(&sealed, |b| b[1].ciphertext[0] ^= 0x01);
    assert!(matches!(got, Err(Error::Integrity(_))), "got {got:?}");
}

#[test]
fn object_tampered_root_ciphertext_fails_closed() {
    let sealed = sealed_sample();
    // The root has no parent to authenticate it, so the AEAD catches it.
    let got = open_mutated(&sealed, |b| b[0].ciphertext[0] ^= 0x01);
    assert!(matches!(got, Err(Error::Decrypt)), "got {got:?}");
}

#[test]
fn object_moved_child_position_fails_closed() {
    let sealed = sealed_sample();
    // Re-labelling a child's chunk position changes its canonical envelope, so
    // the parent's recorded digest no longer matches.
    let got = open_mutated(&sealed, |b| b[1].chunk_index += 100);
    assert!(matches!(got, Err(Error::Integrity(_))), "got {got:?}");
}

#[test]
fn object_missing_block_fails_closed() {
    let sealed = sealed_sample();
    let got = open_mutated(&sealed, |b| {
        b.pop();
    });
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");
}

#[test]
fn object_extra_block_fails_closed() {
    let sealed = sealed_sample();
    let got = open_mutated(&sealed, |b| {
        let mut extra = b[1].clone();
        extra.block_id = BlockId::random();
        b.push(extra);
    });
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");
}

#[test]
fn object_duplicated_block_fails_closed() {
    let sealed = sealed_sample();
    let got = open_mutated(&sealed, |b| {
        b.pop();
        let dup = b[1].clone();
        b.push(dup);
    });
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");
}

#[test]
fn object_foreign_block_fails_closed() {
    let sealed = sealed_sample();
    let other = sealed_sample();
    let got = open_mutated(&sealed, |b| {
        let n = b.len();
        b[n - 1] = other.blocks[1].clone();
    });
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");
}

#[test]
fn object_leaf_presented_as_root_fails_closed() {
    let (k, c) = (key(), ctx());
    let sealed = sealed_sample();
    let leaf = sealed.blocks.iter().find(|b| b.chunk_index == 1).unwrap().clone();
    let got = open_object(&k, &c, &leaf, &sealed.blocks, ObjectLimits::default());
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");
}

#[test]
fn object_root_outside_the_block_set_fails_closed() {
    let (k, c) = (key(), ctx());
    let sealed = sealed_sample();
    let root = sealed.blocks[0].clone();

    // Drop the real root and swap in a fresh same-object block so the set still
    // has `chunk_count` entries, then present the root separately. Every
    // descendant still authenticates, so only the root's own membership in the
    // set can reject this.
    let mut blocks = sealed.blocks.clone();
    blocks.remove(0);
    let mut extra = blocks[0].clone();
    extra.block_id = BlockId::random();
    blocks.push(extra);
    assert_eq!(blocks.len() as u64, root.chunk_count);
    let got = open_object(&k, &c, &root, &blocks, ObjectLimits::default());
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");

    // Same block id, different envelope: the set's entry is not the root that
    // was passed, so the traversed root would not be the one in the set.
    let mut blocks = sealed.blocks.clone();
    blocks[0].nonce[0] ^= 0x01;
    let got = open_object(&k, &c, &root, &blocks, ObjectLimits::default());
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");
}

#[test]
fn object_wrong_context_fails_closed() {
    let k = key();
    let sealed = sealed_sample();
    let mut wrong = ctx();
    wrong.epoch = Epoch(8);
    let got = sealed.open(&k, &wrong, ObjectLimits::default());
    assert!(matches!(got, Err(Error::Decrypt)), "got {got:?}");

    let mut wrong_kind = ctx();
    wrong_kind.kind = ObjectKind::Commit;
    assert!(matches!(
        sealed.open(&k, &wrong_kind, ObjectLimits::default()),
        Err(Error::Decrypt)
    ));
}

#[test]
fn object_wrong_read_secret_fails_closed() {
    let sealed = sealed_sample();
    let other = Secret32([9u8; 32]);
    assert!(matches!(
        sealed.open(&other, &ctx(), ObjectLimits::default()),
        Err(Error::Decrypt)
    ));
}

// ============================================================================
// Opening against a block store
// ============================================================================

#[derive(Debug, PartialEq)]
enum Event {
    Fetch(BlockId),
    Write(usize),
}

/// A store and a sink that record, in one shared log, what the opener did.
/// `answer` decides what the store returns for an id.
struct Logged<'a, F> {
    log: &'a RefCell<Vec<Event>>,
    answer: F,
}

impl<F: FnMut(&BlockId) -> Result<Option<BlockEnvelope>, Error>> BlockStore for Logged<'_, F> {
    fn get(&mut self, id: &BlockId) -> Result<Option<BlockEnvelope>, Error> {
        self.log.borrow_mut().push(Event::Fetch(*id));
        (self.answer)(id)
    }
}

struct LogSink<'a>(&'a RefCell<Vec<Event>>, Vec<u8>);

impl Write for LogSink<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().push(Event::Write(b.len()));
        self.1.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

type Map = BTreeMap<BlockId, BlockEnvelope>;

fn map(blocks: &[BlockEnvelope]) -> Map {
    blocks.iter().map(|b| (b.block_id, b.clone())).collect()
}

/// Open `root` against a store answering with `answer`; returns the outcome, the
/// event log and whatever the sink had received by the end.
fn open_logged(
    root: &BlockEnvelope,
    answer: impl FnMut(&BlockId) -> Result<Option<BlockEnvelope>, Error>,
) -> (Result<(), Error>, Vec<Event>, Vec<u8>) {
    let log = RefCell::new(Vec::new());
    let mut sink = LogSink(&log, Vec::new());
    let mut store = Logged { log: &log, answer };
    let got =
        open_object_to(&key(), &ctx(), root, &mut store, &mut sink, ObjectLimits::default());
    let got = got.map(|_| ());
    let bytes = sink.1;
    (got, log.into_inner(), bytes)
}

fn fetches(log: &[Event]) -> usize {
    log.iter().filter(|e| matches!(e, Event::Fetch(_))).count()
}

#[test]
fn store_open_fetches_each_block_once_and_streams_leaves() {
    let sealed = sealed_sample();
    let mut blocks = map(&sealed.blocks);
    // A real store holds other objects' blocks too; they are never touched.
    blocks.extend(map(&sealed_sample().blocks));

    let (got, log, bytes) =
        open_logged(sealed.root().unwrap(), |id| Ok(blocks.get(id).cloned()));
    got.unwrap();
    assert_eq!(bytes, sample(300));

    let fetched = log.iter().filter_map(|e| match e {
        Event::Fetch(id) => Some(*id),
        Event::Write(_) => None,
    });
    let mut fetched: Vec<BlockId> = fetched.collect();
    fetched.sort();
    let mut expected: Vec<BlockId> = sealed.blocks[1..].iter().map(|b| b.block_id).collect();
    expected.sort();
    assert_eq!(fetched, expected, "every non-root block once, nothing else");

    // Each leaf is written before the next block is asked for.
    // `sealed.blocks` is the root, then the 38 leaves in order.
    let mut next_leaf = sealed.blocks[1..=38].iter().map(|b| b.block_id);
    for (i, e) in log.iter().enumerate() {
        if matches!(e, Event::Write(_)) {
            assert_eq!(log[i - 1], Event::Fetch(next_leaf.next().unwrap()));
        }
    }
    assert!(next_leaf.next().is_none(), "one write per leaf");
}

#[test]
fn store_missing_block_fails_after_a_partial_write() {
    let sealed = sealed_sample();
    let mut blocks = map(&sealed.blocks);
    let last_leaf = sealed.blocks.iter().find(|b| b.chunk_index == 38).unwrap().block_id;
    blocks.remove(&last_leaf);

    let (got, _, bytes) = open_logged(sealed.root().unwrap(), |id| Ok(blocks.get(id).cloned()));
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");
    // What a caller that kept the sink is left with: a truncated object.
    assert_eq!(bytes, sample(300)[..37 * 8]);
}

#[test]
fn store_failed_open_drops_the_sink() {
    struct Staged<'a>(&'a RefCell<bool>);
    impl Write for Staged<'_> {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Drop for Staged<'_> {
        fn drop(&mut self) {
            *self.0.borrow_mut() = true;
        }
    }

    let sealed = sealed_sample();
    let root = sealed.root().unwrap();
    let mut blocks = map(&sealed.blocks);
    let dropped = RefCell::new(false);
    let sink = Staged(&dropped);
    let sink =
        open_object_to(&key(), &ctx(), root, &mut blocks, sink, ObjectLimits::default()).unwrap();
    assert!(!*dropped.borrow(), "handed back on success");

    blocks.pop_last();
    blocks.pop_first();
    let got = open_object_to(&key(), &ctx(), root, &mut blocks, sink, ObjectLimits::default());
    assert!(got.is_err());
    assert!(*dropped.borrow(), "discarded on failure");
}

#[test]
fn store_wrong_answers_fail_closed() {
    let sealed = sealed_sample();
    let root = sealed.root().unwrap();
    let blocks = map(&sealed.blocks);

    // The same (genuine) block for every id.
    let leaf = sealed.blocks[1].clone();
    let (got, log, bytes) = open_logged(root, |_| Ok(Some(leaf.clone())));
    assert!(matches!(got, Err(Error::Integrity(_))), "got {got:?}");
    assert_eq!((fetches(&log), bytes.len()), (1, 0));

    // The root for every id: a loop the store tries to create.
    let (got, log, _) = open_logged(root, |_| Ok(Some(root.clone())));
    assert!(matches!(got, Err(Error::Integrity(_))), "got {got:?}");
    assert_eq!(fetches(&log), 1);

    // The right position and id, sealed again under the same key: only the
    // digest in the parent tells it apart.
    let forged = seal_block(
        &key(),
        &ctx(),
        &leaf.object_id,
        &leaf.block_id,
        leaf.chunk_index,
        leaf.chunk_count,
        [0x55; 24],
        b"forged!!",
    )
    .unwrap();
    let (got, _, bytes) = open_logged(root, |id| {
        Ok(Some(if *id == leaf.block_id { forged.clone() } else { blocks[id].clone() }))
    });
    assert!(matches!(got, Err(Error::Integrity(_))), "got {got:?}");
    assert!(bytes.is_empty());

    // Another block of the same object, relabelled with the id asked for.
    let (got, _, _) = open_logged(root, |id| {
        let mut b = blocks[id].clone();
        if *id == leaf.block_id {
            b = sealed.blocks[2].clone();
            b.block_id = *id;
        }
        Ok(Some(b))
    });
    assert!(matches!(got, Err(Error::Integrity(_))), "got {got:?}");
}

#[test]
fn store_and_sink_failures_are_reported_as_such() {
    let sealed = sealed_sample();
    let root = sealed.root().unwrap();
    let (got, log, _) = open_logged(root, |_| Err(Error::Store("offline".into())));
    assert_eq!(got, Err(Error::Store("offline".into())));
    assert_eq!(fetches(&log), 1, "no retry");

    // `&mut [u8]` refuses to write past its end.
    let mut small = [0u8; 20];
    let mut blocks = map(&sealed.blocks);
    let got = open_object_to(
        &key(),
        &ctx(),
        root,
        &mut blocks,
        &mut small[..],
        ObjectLimits::default(),
    );
    assert_eq!(got.err(), Some(Error::Sink(std::io::ErrorKind::WriteZero)));

    // Data accepted into a buffer but lost on flush is not a success.
    struct BadFlush;
    impl Write for BadFlush {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::StorageFull.into())
        }
    }
    let got =
        open_object_to(&key(), &ctx(), root, &mut blocks, BadFlush, ObjectLimits::default());
    assert_eq!(got.err(), Some(Error::Sink(std::io::ErrorKind::StorageFull)));
}

/// A child link: block id, chunk index, digest.
type Link = (BlockId, u64, [u8; 32]);

/// Seal a hand-built level-1 root, as a malicious holder of the read secret can.
fn bad_root(object: &ObjectId, count: u64, links: &[Link], len: u64) -> BlockEnvelope {
    bad_node(object, (0xEE, 0, count), 1, links, len)
}

/// Seal a hand-built node of any level as the block `(id byte, index, count)`.
fn bad_node(
    object: &ObjectId,
    (id, index, count): (u8, u64, u64),
    level: u64,
    links: &[Link],
    len: u64,
) -> BlockEnvelope {
    let links: Vec<Vec<u8>> = links
        .iter()
        .map(|(b, i, d)| {
            enc_map(vec![(1, enc_bytes(b.as_bytes())), (2, enc_uint(*i)), (3, enc_bytes(d))])
        })
        .collect();
    let plaintext = enc_map(vec![
        (1, enc_uint(0)),
        (2, enc_uint(level)),
        (3, enc_array(&links)),
        (4, enc_uint(len)),
    ]);
    let block = BlockId([id; 32]);
    seal_block(&key(), &ctx(), object, &block, index, count, [id; 24], &plaintext).unwrap()
}

/// Trees an insider built to repeat work or to disagree with their own chunk
/// count: rejected by both entry points, without re-fetching a block.
#[test]
fn malicious_trees_fail_closed() {
    let o = ObjectId([9; 32]);
    let leaf = |id: u8, index: u64, count: u64| {
        seal_block(&key(), &ctx(), &o, &BlockId([id; 32]), index, count, [id; 24], b"leaf").unwrap()
    };
    let link = |b: &BlockEnvelope| (b.block_id, b.chunk_index, b.digest());

    let l = leaf(1, 1, 3);
    let l2 = leaf(2, 2, 3);
    let relabelled = (l.block_id, 2, l.digest());
    let same_position = leaf(2, 1, 3);
    let to_root = (BlockId([0xEE; 32]), 2, [0; 32]);
    let (m, m2) = (leaf(1, 1, 2), leaf(2, 2, 2));
    let both = || vec![l.clone(), l2.clone()];
    let beyond = leaf(2, 3, 3);
    type Case = (&'static str, Vec<Link>, Vec<BlockEnvelope>);
    let cases: [Case; 7] = [
        (
            "position outside the chunk count",
            vec![link(&l), link(&beyond)],
            vec![l.clone(), beyond],
        ),
        ("leaf linked twice", vec![link(&l), link(&l)], both()),
        ("leaf at two positions", vec![link(&l), relabelled], both()),
        (
            "two leaves at one position",
            vec![link(&l), link(&same_position)],
            vec![l.clone(), same_position],
        ),
        ("link to the root", vec![link(&l), to_root], both()),
        ("fewer blocks than declared", vec![link(&l)], both()),
        ("more blocks than declared", vec![link(&m), link(&m2)], vec![m, m2]),
    ];
    for (what, links, others) in cases {
        let count = others[0].chunk_count;
        let root = bad_root(&o, count, &links, 4 * links.len() as u64);
        let blocks = map(&others);
        let (got, log, _) = open_logged(&root, |id| Ok(blocks.get(id).cloned()));
        assert!(matches!(got, Err(Error::Schema(_))), "{what}: {got:?}");
        assert!(fetches(&log) < count as usize, "{what}: {log:?}");

        let mut set = vec![root.clone()];
        set.extend(others);
        let got = open_object(&key(), &ctx(), &root, &set, ObjectLimits::default());
        assert!(matches!(got, Err(Error::Schema(_))), "{what} (slice): {got:?}");
    }

    // A node that misstates its subtree length is only caught after its leaves
    // were written.
    let root = bad_root(&o, 3, &[link(&l), link(&l2)], 7);
    let mut blocks = map(&[l.clone(), l2.clone()]);
    let (got, _, bytes) = open_logged(&root, |id| Ok(blocks.get(id).cloned()));
    assert!(matches!(got, Err(Error::Integrity(_))), "got {got:?}");
    assert_eq!(bytes, b"leafleaf");

    // One that declares a length within the limit cannot make the opener write
    // past the limit.
    let limits = ObjectLimits { max_plaintext_len: 7, ..ObjectLimits::default() };
    let mut out = Vec::new();
    let got = open_object_to(&key(), &ctx(), &root, &mut blocks, &mut out, limits);
    assert!(matches!(got, Err(Error::LimitExceeded(_))), "got {got:?}");
    assert_eq!(out, b"leaf");

    // A child node must sit exactly one level below its parent.
    let child = bad_node(&o, (2, 2, 3), 2, &[link(&l)], 4);
    let root = bad_node(&o, (0xEE, 0, 3), 2, &[link(&child)], 4);
    let blocks = map(&[l, child]);
    let (got, _, bytes) = open_logged(&root, |id| Ok(blocks.get(id).cloned()));
    assert!(matches!(got, Err(Error::Integrity(_))), "got {got:?}");
    assert!(bytes.is_empty());

    // An inner node without children, in a tree that is complete otherwise.
    let l = leaf(1, 1, 4);
    let full = bad_node(&o, (2, 2, 4), 1, &[link(&l)], 4);
    let empty = bad_node(&o, (3, 3, 4), 1, &[], 0);
    let root = bad_node(&o, (0xEE, 0, 4), 2, &[link(&full), link(&empty)], 4);
    let set = [root.clone(), l, full, empty];
    let got = open_object(&key(), &ctx(), &root, &set, ObjectLimits::default());
    assert!(matches!(got, Err(Error::Schema(_))), "got {got:?}");
}

// ============================================================================
// Layout + limit validation
// ============================================================================

#[test]
fn object_layout_is_validated() {
    let (k, c) = (key(), ctx());
    let o = ObjectId::random();
    let bad = |layout| seal_object_with(&k, &c, &o, b"x", layout);

    assert!(matches!(
        bad(ObjectLayout { chunk_size: 0, arity: 2 }),
        Err(Error::Schema(_))
    ));
    assert!(matches!(
        bad(ObjectLayout { chunk_size: 8, arity: 1 }),
        Err(Error::Schema(_))
    ));
    assert!(matches!(
        bad(ObjectLayout { chunk_size: 8, arity: 100_000 }),
        Err(Error::LimitExceeded(_))
    ));
    assert!(matches!(
        bad(ObjectLayout { chunk_size: 1 << 30, arity: 2 }),
        Err(Error::LimitExceeded(_))
    ));
    ObjectLayout::default().validate().unwrap();
    // The default fills its blocks: a root and two leaves of 64 KiB.
    let two = vec![0; 2 * (65_536 - 4)];
    let two = seal_object(&key(), &ctx(), &ObjectId::random(), &two).unwrap();
    let classes: Vec<u64> = two.blocks.iter().map(|b| b.pad_class).collect();
    assert_eq!(classes[1..], [65_536; 2]);

    // A chunk goes into its block with a length of four bytes.
    let largest = PAD_CLASSES.last().unwrap() - 4;
    let layout = |chunk_size, arity| ObjectLayout { chunk_size, arity }.validate();
    for (chunk_size, arity) in [(1, 2), (largest, MAX_ARITY)] {
        layout(chunk_size, arity).unwrap();
    }
    for (chunk_size, arity) in [(largest + 1, 2), (1, MAX_ARITY + 1)] {
        assert!(matches!(
            layout(chunk_size, arity),
            Err(Error::LimitExceeded(_))
        ));
    }
}

#[test]
fn object_limits_are_enforced() {
    let (k, c) = (key(), ctx());
    let sealed = sealed_sample();
    let root = sealed.root().unwrap();

    let few_blocks = ObjectLimits { max_blocks: 2, ..ObjectLimits::default() };
    assert!(matches!(
        open_object(&k, &c, root, &sealed.blocks, few_blocks),
        Err(Error::LimitExceeded(_))
    ));

    let short = ObjectLimits { max_plaintext_len: 16, ..ObjectLimits::default() };
    assert!(matches!(
        open_object(&k, &c, root, &sealed.blocks, short),
        Err(Error::LimitExceeded(_))
    ));

    let shallow = ObjectLimits { max_level: 1, ..ObjectLimits::default() };
    assert!(matches!(
        open_object(&k, &c, root, &sealed.blocks, shallow),
        Err(Error::LimitExceeded(_))
    ));

    // The padding classes of all blocks, in total.
    let size = sealed.padded_len();
    let sized = |max_padded_len| {
        let limits = ObjectLimits { max_padded_len, ..ObjectLimits::default() };
        open_object(&k, &c, root, &sealed.blocks, limits)
    };
    assert_eq!(size, sealed.blocks.iter().map(|b| b.pad_class).sum::<u64>());
    assert!(sized(size).is_ok());
    for max in [size - 1, root.pad_class, root.pad_class - 1] {
        assert!(matches!(sized(max), Err(Error::LimitExceeded(_))));
    }

    // The same limits hold against a store, before anything is fetched.
    let small = ObjectLimits { max_padded_len: root.pad_class - 1, ..ObjectLimits::default() };
    for limits in [few_blocks, short, shallow, small] {
        let mut store = |_: &BlockId| -> Result<Option<BlockEnvelope>, Error> {
            panic!("fetched despite an over-limit root")
        };
        let log = RefCell::new(Vec::new());
        let mut store = Logged { log: &log, answer: &mut store };
        assert!(matches!(
            open_object_to(&k, &c, root, &mut store, Vec::new(), limits),
            Err(Error::LimitExceeded(_))
        ));
    }

    // The honest layout is accepted under the defaults, and under limits that it
    // just meets.
    let plaintext = open_object(&k, &c, root, &sealed.blocks, ObjectLimits::default()).unwrap();
    let exact = ObjectLimits {
        max_blocks: sealed.blocks.len() as u64,
        max_plaintext_len: plaintext.len(),
        max_padded_len: size,
        max_level: 6,
        cbor: Limits::default(),
    };
    open_object(&k, &c, root, &sealed.blocks, exact).unwrap();
    let changes: [fn(&mut ObjectLimits); 4] = [
        |l| l.max_blocks -= 1,
        |l| l.max_plaintext_len -= 1,
        |l| l.max_padded_len -= 1,
        |l| l.max_level -= 1,
    ];
    for change in changes {
        let mut limits = exact;
        change(&mut limits);
        assert!(matches!(
            open_object(&k, &c, root, &sealed.blocks, limits),
            Err(Error::LimitExceeded(_))
        ));
    }
}

// ============================================================================
// Randomized round-trip
// ============================================================================

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    /// Any plaintext under any valid layout reassembles byte-for-byte, and the
    /// tree is always exactly `chunk_count` blocks with the root at chunk 0.
    #[test]
    fn object_roundtrip_arbitrary(
        plaintext in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..2000),
        chunk_size in 1usize..64,
        arity in 2usize..8,
    ) {
        let (k, c) = (key(), ctx());
        let layout = ObjectLayout { chunk_size, arity };
        let sealed =
            seal_object_with(&k, &c, &ObjectId::random(), &plaintext, layout).unwrap();
        proptest::prop_assert_eq!(sealed.root().unwrap().chunk_index, ROOT_CHUNK_INDEX);
        proptest::prop_assert_eq!(
            sealed.root().unwrap().chunk_count,
            sealed.block_count() as u64
        );
        proptest::prop_assert_eq!(
            sealed.open(&k, &c, ObjectLimits::default()).unwrap(),
            &plaintext[..]
        );
        let root = sealed.root().unwrap();
        let mut store = map(&sealed.blocks);
        let out =
            open_object_to(&k, &c, root, &mut store, Vec::new(), ObjectLimits::default());
        proptest::prop_assert_eq!(out.unwrap(), plaintext);
    }

    /// One altered store answer never yields an accepted object.
    #[test]
    fn store_single_fault_is_never_accepted(
        len in 1usize..200,
        victim in proptest::prelude::any::<proptest::sample::Index>(),
        other in proptest::prelude::any::<proptest::sample::Index>(),
        byte in proptest::prelude::any::<proptest::sample::Index>(),
        fault in 0u8..4,
    ) {
        let (k, c) = (key(), ctx());
        let sealed =
            seal_object_with(&k, &c, &ObjectId::random(), &sample(len), tiny()).unwrap();
        let mut store = map(&sealed.blocks);
        let id = sealed.blocks[1 + victim.index(sealed.blocks.len() - 1)].block_id;
        match fault {
            0 => { store.remove(&id); }
            1 => {
                let v = store.get_mut(&id).unwrap();
                let i = byte.index(v.ciphertext.len());
                v.ciphertext[i] ^= 1;
            }
            2 => { store.get_mut(&id).unwrap().chunk_index += 1; }
            _ => {
                let o = sealed.blocks[other.index(sealed.blocks.len())].clone();
                proptest::prop_assume!(o.block_id != id);
                store.insert(id, o);
            }
        }
        let root = sealed.root().unwrap();
        let got = open_object_to(&k, &c, root, &mut store, Vec::new(), ObjectLimits::default());
        proptest::prop_assert!(got.is_err());
    }
}
