//! Behavioural tests for the commit DAG: every rejection reason, quarantine
//! under hostile input, epoch transitions, snapshots and pruning, and
//! convergence of generated histories under any order of arrival.

use proptest::prelude::*;
use proptest::sample::Index;
use sha2::{Digest, Sha256};
use sparq_e2ee_ng::capability::{base_grant, Authority, PublicGrant, Validity};
use sparq_e2ee_ng::cbor::{enc_array, enc_bytes, enc_map, enc_text, enc_uint};
use sparq_e2ee_ng::envelope::{
    open_block, seal_block, seal_block_random, BlockContext, BlockEnvelope, Commit, ObjectKind,
    PAD_CLASSES,
};
use sparq_e2ee_ng::epoch::{EpochTransition, HistoryPolicy};
use sparq_e2ee_ng::ids::{
    AuthorKeyId, BlockId, BranchId, CommitId, ContentId, Epoch, ObjectId, ObjectRoot,
    ReadSecretDigest, RepoId, Secret32, TopicId,
};
use sparq_e2ee_ng::keyschedule::{block_key, block_key_commitment, object_key, read_secret_digest};
use sparq_e2ee_ng::object::{seal_object, ObjectLimits, SealedObject};
use sparq_e2ee_ng::repo::*;
use sparq_e2ee_ng::sign::SecretSigningKey;
use sparq_e2ee_ng::suite::{aead_seal, SUITE_V0};
use sparq_e2ee_ng::Error;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

// ----- fixtures ------------------------------------------------------------

const REPO: RepoId = RepoId([1; 32]);
const BRANCH: BranchId = BranchId([2; 32]);

fn admin() -> SecretSigningKey {
    SecretSigningKey::from_seed([9; 32])
}

fn publisher(n: u8) -> SecretSigningKey {
    SecretSigningKey::from_seed([100 + n; 32])
}

fn keys(ns: &[u8]) -> Vec<[u8; 32]> {
    ns.iter()
        .map(|n| publisher(*n).public().to_bytes())
        .collect()
}

fn topic(epoch: u64) -> TopicId {
    TopicId([epoch as u8 + 50; 32])
}

fn k_read(epoch: Epoch) -> Secret32 {
    Secret32([epoch.0 as u8 + 1; 32])
}

fn digest(epoch: u64) -> ReadSecretDigest {
    read_secret_digest(&k_read(Epoch(epoch)), &REPO, &BRANCH, Epoch(epoch))
}

fn trust() -> BranchTrust {
    BranchTrust {
        repo: REPO,
        branch: BRANCH,
        admin: admin().public(),
    }
}

fn first_epoch() -> EpochAuthority {
    let publishers = keys(&[0, 1, 2]).into_iter().collect();
    let read_secret_digest = digest(0);
    EpochAuthority {
        epoch: Epoch(0),
        topic: topic(0),
        publishers,
        read_secret_digest,
    }
}

fn new_repo() -> Repo {
    new_repo_with(RepoLimits::default())
}

fn new_repo_with(limits: RepoLimits) -> Repo {
    Repo::new(trust(), first_epoch(), limits).unwrap()
}

fn scope(epoch: Epoch) -> CommitScope {
    CommitScope {
        repo: REPO,
        branch: BRANCH,
        epoch,
    }
}

/// A sealed commit with the scope that opens it.
#[derive(Clone)]
struct Sealed {
    sealed: SealedCommit,
    scope: CommitScope,
    /// Opened once only: unoptimized cryptography is slow.
    opened: OnceCell<OpenedCommit>,
}

impl Sealed {
    fn new(draft: &CommitDraft, author: &SecretSigningKey) -> Self {
        let sealed = draft.seal(&k_read(draft.scope.epoch), author).unwrap();
        Sealed {
            sealed,
            scope: draft.scope,
            opened: OnceCell::new(),
        }
    }

    fn id(&self) -> CommitId {
        self.sealed.id().unwrap()
    }

    fn open(&self) -> OpenedCommit {
        let k = k_read(self.scope.epoch);
        let open = || self.sealed.open(&k, &self.scope).unwrap();
        self.opened.get_or_init(open).clone()
    }

    fn context(&self, kind: ObjectKind) -> BlockContext {
        BlockContext {
            repo: REPO,
            branch: BRANCH,
            epoch: self.scope.epoch,
            kind,
        }
    }

    /// The same signed commit in a new envelope, so under another id. Any
    /// holder of the read secret can do this.
    fn reseal(&self) -> Self {
        self.edit(|_| {})
    }

    /// Replace the commit object after changing the decoded commit.
    fn edit(&self, change: impl FnOnce(&mut Commit)) -> Self {
        let mut commit = self.open().commit().unwrap().clone();
        change(&mut commit);
        self.with_plaintext(&commit.encode())
    }

    fn with_plaintext(&self, plaintext: &[u8]) -> Self {
        let ctx = self.context(ObjectKind::Commit);
        let k = k_read(self.scope.epoch);
        let mut out = Sealed {
            opened: OnceCell::new(),
            ..self.clone()
        };
        out.sealed.commit = seal_object(&k, &ctx, &ObjectId::random(), plaintext).unwrap();
        out
    }
}

/// Draft on `repo`'s heads, admit, and return the commit.
fn write(repo: &mut Repo, author: u8, payload: &[u8]) -> Sealed {
    let c = Sealed::new(
        &repo.draft(vec![payload.to_vec()]).unwrap(),
        &publisher(author),
    );
    assert_eq!(repo.admit(c.open()).status, Status::Accepted);
    c
}

fn rotation(repo: &Repo, publishers: &[u8]) -> CommitDraft {
    let next = repo.authority().epoch.0 + 1;
    let k = k_read(Epoch(next));
    let policy = HistoryPolicy::ForwardOnly;
    let topic = TopicId::random();
    repo.draft_transition(&admin(), topic, &k, keys(publishers), policy)
        .unwrap()
}

fn rotate(repo: &mut Repo, publishers: &[u8]) -> Sealed {
    let c = Sealed::new(&rotation(repo, publishers), &admin());
    assert_eq!(repo.admit(c.open()).status, Status::Accepted);
    c
}

fn next_missing(repo: &Repo) -> Option<CommitId> {
    let next = repo.missing().next();
    next
}

fn admit_all(repo: &mut Repo, commits: &[&Sealed]) {
    for c in commits {
        repo.admit(c.open());
    }
}

/// An order-sensitive state that refuses payloads starting with `!`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Log(Vec<Vec<u8>>);

impl Apply for Log {
    type Error = &'static str;

    fn restore(&mut self, base: Option<&Snapshot>) -> Result<(), Self::Error> {
        self.0.clear();
        for line in base.map_or(&[][..], |s| s.state()).split(|b| *b == b'\n') {
            if line == b"bad" {
                return Err("bad snapshot");
            }
            if !line.is_empty() {
                self.0.push(line.to_vec());
            }
        }
        Ok(())
    }

    fn apply(&mut self, commit: &ReplayCommit<'_>) -> Result<(), Self::Error> {
        if commit.payloads.iter().any(|p| p.starts_with(b"!")) {
            return Err("refused");
        }
        self.0.extend(commit.payloads.iter().cloned());
        Ok(())
    }

    fn save(&self, _: &FrontierLabel) -> Result<Vec<u8>, Self::Error> {
        Ok(self.0.join(&b'\n'))
    }
}

/// The commutative variant: a set of payloads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Set(Log);

impl Set {
    fn normalize(&mut self) {
        self.0 .0.sort();
        self.0 .0.dedup();
    }
}

impl Apply for Set {
    type Error = &'static str;
    fn restore(&mut self, base: Option<&Snapshot>) -> Result<(), Self::Error> {
        self.0.restore(base)
    }
    fn apply(&mut self, commit: &ReplayCommit<'_>) -> Result<(), Self::Error> {
        self.0.apply(commit)?;
        self.normalize();
        Ok(())
    }
    fn save(&self, label: &FrontierLabel) -> Result<Vec<u8>, Self::Error> {
        self.0.save(label)
    }
}

fn materialize<S>(repo: &Repo) -> Materialized<S>
where
    S: Apply<Error = &'static str> + Default,
{
    let mut m = Materialized::new(S::default());
    m.update(repo).unwrap();
    m
}

fn log(repo: &Repo) -> Vec<Vec<u8>> {
    materialize::<Log>(repo).state().0.clone()
}

fn sorted(mut ids: Vec<CommitId>) -> Vec<CommitId> {
    ids.sort();
    ids
}

// ----- trust ---------------------------------------------------------------

fn publish_grant(n: u8) -> PublicGrant {
    let validity = Validity {
        not_before: 0,
        not_after: 0,
    };
    let mut g = base_grant(REPO, BRANCH, Epoch(0), topic(0), validity, vec![]);
    g.authority = vec![Authority::Read, Authority::Publish];
    g.publisher_pub = Some(publisher(n).public().to_bytes());
    g.read_secret_digests = vec![digest(0)];
    g.sign(&admin());
    g
}

#[test]
fn first_publishers_come_from_checked_grants() {
    let grants = [publish_grant(0), publish_grant(1)];
    let from = |grants: &[PublicGrant], epoch| {
        EpochAuthority::from_grants(&trust(), Epoch(epoch), topic(epoch), grants)
    };
    // An expired validity window does not matter: it is not a replay rule.
    let authority = from(&grants, 0).unwrap();
    assert_eq!(authority.publishers, keys(&[0, 1]).into_iter().collect());
    assert_eq!(authority.read_secret_digest, digest(0));

    let refuse = |change: &dyn Fn(&mut PublicGrant)| {
        let mut g = publish_grant(0);
        change(&mut g);
        g.sign(&admin());
        from(&[publish_grant(1), g], 0).unwrap_err()
    };
    assert!(matches!(
        refuse(&|g| g.repo = RepoId([7; 32])),
        Error::Schema(_)
    ));
    assert!(matches!(
        refuse(&|g| g.branch = BranchId([7; 32])),
        Error::Schema(_)
    ));
    assert!(matches!(refuse(&|g| g.topic = topic(3)), Error::Schema(_)));
    assert!(matches!(
        refuse(&|g| g.epoch = Epoch(1)),
        Error::EpochOutOfRange(_)
    ));
    assert!(matches!(
        refuse(&|g| {
            g.authority = vec![Authority::Read];
            g.publisher_pub = None;
        }),
        Error::Separation(_)
    ));
    // All members of an epoch share one read secret, and one grant has to name it.
    assert!(matches!(
        refuse(&|g| g.read_secret_digests = vec![digest(1)]),
        Error::Schema(_)
    ));
    let mut blind = publish_grant(0);
    blind.authority = vec![Authority::Publish];
    blind.read_secret_digests.clear();
    blind.sign(&admin());
    assert!(from(&[blind.clone()], 0).is_err());
    assert_eq!(from(&[blind, publish_grant(1)], 0), Ok(authority.clone()));
    assert!(from(&[], 0).is_err());
    // An earlier grant can still name a publisher, but not the read secret.
    let mut later = publish_grant(1);
    (later.epoch, later.topic) = (Epoch(1), topic(1));
    later.read_secret_digests = vec![digest(1)];
    later.sign(&admin());
    let second = from(&[publish_grant(0), later], 1).unwrap();
    assert_eq!(second.publishers, authority.publishers);
    assert_eq!(second.read_secret_digest, digest(1));
    assert!(from(&grants, 1).is_err());
    let mut forged = publish_grant(0);
    forged.sign(&publisher(0));
    assert_eq!(from(&[forged], 0), Err(Error::BadSignature));

    // The ceiling is enforced for the epoch in question.
    let mut capped = publish_grant(0);
    capped.max_epoch = Some(Epoch(2));
    capped.sign(&admin());
    assert!(trust().check_grant(&capped, Epoch(2), topic(2)).is_ok());
    assert!(matches!(
        trust().check_grant(&capped, Epoch(3), topic(3)),
        Err(Error::EpochOutOfRange(_))
    ));
}

#[test]
fn a_branch_starts_in_epoch_zero() {
    let later = EpochAuthority {
        epoch: Epoch(1),
        ..first_epoch()
    };
    assert!(Repo::new(trust(), later, RepoLimits::default()).is_err());
}

// ----- one rejection reason at a time ---------------------------------------

/// Admit `bad` next to a good commit: it must be rejected for `why`, the
/// verdict must be remembered, and the good history must be untouched.
fn assert_rejected(repo: &mut Repo, bad: &Sealed, why: impl Fn(&Rejection) -> bool) {
    let (label, before) = (repo.label(), log(repo));
    let report = repo.admit(bad.open());
    let Status::Rejected(got) = &report.status else {
        panic!("{:?}", report.status)
    };
    assert!(why(got), "rejected for {got:?}");
    assert!(!got.to_string().is_empty());
    assert_eq!(report.rejected, vec![(bad.id(), got.clone())]);
    assert!(report.accepted.is_empty());
    assert_eq!((repo.label(), log(repo)), (label, before));

    // Known now, so there is nothing new to report.
    let again = repo.admit(bad.open());
    assert_eq!(again.status, report.status);
    assert!(again.rejected.is_empty());
}

macro_rules! assert_rejects {
    ($repo:expr, $bad:expr, $why:pat) => {
        assert_rejected($repo, $bad, |r| matches!(r, $why))
    };
}

#[test]
fn malformed_commits_are_rejected() {
    let mut repo = new_repo();
    let good = write(&mut repo, 0, b"a");
    let mut bytes = good.open().commit().unwrap().encode();
    bytes.push(0);
    assert_rejects!(
        &mut repo,
        &good.with_plaintext(&bytes),
        Rejection::Malformed(_)
    );
}

/// A commit that names `object` as its only operation, correctly signed.
fn with_object(draft: &CommitDraft, object: SealedObject, author: &SecretSigningKey) -> Sealed {
    let mut c = Sealed::new(draft, author).edit(|commit| {
        commit.operations = vec![ObjectRoot(object.merkle_root().unwrap())];
        commit.sign(author);
    });
    c.sealed.operations = vec![object];
    c
}

/// Objects the author signed that nobody can read.
fn unreadable_objects() -> Vec<SealedObject> {
    let scope = scope(Epoch(0));
    let ctx = |kind| BlockContext {
        repo: REPO,
        branch: BRANCH,
        epoch: scope.epoch,
        kind,
    };
    let k = k_read(Epoch(0));
    let seal =
        |k, kind, payload: &[u8]| seal_object(k, &ctx(kind), &ObjectId::random(), payload).unwrap();
    let id = ObjectId::random();
    // A root block whose plaintext is no Merkle node.
    let garbage = seal_block_random(&k, &ctx(ObjectKind::Operation), &id, 0, 2, b"?").unwrap();
    // A root that claims more blocks than there are.
    let mut short = seal(&k, ObjectKind::Operation, b"x");
    let leaf = short.blocks.pop().unwrap();
    let mut wrong_count = SealedObject {
        object_id: id,
        blocks: vec![garbage.clone(), leaf],
    };
    wrong_count.blocks[0].chunk_count = 1;
    vec![
        seal(&k, ObjectKind::Snapshot, b"x"),
        seal(&k_read(Epoch(5)), ObjectKind::Operation, b"x"),
        seal(&k, ObjectKind::Operation, &vec![0; MAX_OPERATION_LEN + 1]),
        SealedObject {
            object_id: id,
            blocks: vec![garbage],
        },
        wrong_count,
    ]
}

#[test]
fn an_unreadable_operation_is_skipped_and_its_commit_counts() {
    for object in unreadable_objects() {
        let mut writer = new_repo();
        let a = write(&mut writer, 0, b"a");
        let middle = with_object(&writer.draft(vec![]).unwrap(), object, &publisher(1));
        assert!(middle.open().unreadable().is_some());
        assert_eq!(writer.admit(middle.open()).status, Status::Accepted);
        let c = write(&mut writer, 0, b"c");
        assert_eq!(writer.payloads(&middle.id()), None);

        // Another replica gets them in the opposite order.
        let mut reader = new_repo();
        admit_all(&mut reader, &[&c, &middle, &a]);
        assert_eq!(reader.label(), writer.label());
        for repo in [&writer, &reader] {
            let m = materialize::<Log>(repo);
            assert_eq!(m.state().0, [b"a".to_vec(), b"c".to_vec()]);
            assert!(matches!(m.skipped(), [(id, Skipped::Unreadable(_))] if *id == middle.id()));
        }
    }
}

#[test]
fn an_unreadable_transition_record_invalidates_its_commit() {
    let mut repo = new_repo();
    let draft = rotation(&repo, &[0]);
    let bad = with_object(&draft, unreadable_objects().remove(0), &admin());
    assert_rejects!(&mut repo, &bad, Rejection::Malformed(Error::Decrypt));
    assert!(repo.draft(vec![]).is_ok(), "it starts no epoch");
}

const ODD: ObjectId = ObjectId([0xDD; 32]);

/// Seal octets as they are, as a block of the operation object [`ODD`] that declares
/// `class`.
fn seal_padded(index: u64, count: u64, class: u64, padded: &[u8]) -> BlockEnvelope {
    let id = BlockId([index as u8; 32]);
    seal_padded_in(
        ObjectKind::Operation,
        Epoch(0),
        id,
        index,
        count,
        class,
        padded,
    )
}

/// The same for any kind and epoch. This follows the design record, not the crate's
/// own sealing code.
fn seal_padded_in(
    kind: ObjectKind,
    epoch: Epoch,
    id: BlockId,
    index: u64,
    count: u64,
    class: u64,
    padded: &[u8],
) -> BlockEnvelope {
    let nonce = [index as u8; 24];
    let ok = object_key(&k_read(epoch), &REPO, &BRANCH, epoch, &ODD);
    let key_commitment = block_key_commitment(&ok, &id, index);
    let associated_data = enc_map(vec![
        (1, enc_uint(0)),
        (2, enc_text(SUITE_V0)),
        (3, enc_bytes(&REPO.0)),
        (4, enc_bytes(&BRANCH.0)),
        (5, enc_uint(epoch.0)),
        (6, enc_bytes(&ODD.0)),
        (7, enc_bytes(&id.0)),
        (8, enc_uint(index)),
        (9, enc_uint(count)),
        (10, enc_uint(kind as u64)),
        (11, enc_uint(class)),
        (12, enc_bytes(&key_commitment)),
    ]);
    BlockEnvelope {
        block_id: id,
        object_id: ODD,
        chunk_index: index,
        chunk_count: count,
        suite: SUITE_V0.to_string(),
        nonce,
        ciphertext: aead_seal(
            &block_key(&ok, &id, index),
            &nonce,
            &associated_data,
            padded,
        ),
        pad_class: class,
        key_commitment,
    }
}

fn pad(plaintext: &[u8], len: usize, filler: u8) -> Vec<u8> {
    let mut out = (plaintext.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(plaintext);
    out.resize(len, filler);
    out
}

/// The leaf that all objects below have, at `index`.
fn odd_leaf(index: u64, count: u64) -> BlockEnvelope {
    seal_padded(index, count, 256, &pad(b"x", 256, 0))
}

type Link = (BlockId, u64, [u8; 32]);

fn link(b: &BlockEnvelope) -> Link {
    (b.block_id, b.chunk_index, b.digest())
}

/// The plaintext of an inner block, with `ignored` appended after its four fields.
fn node(level: u64, links: &[Link], len: u64, ignored: &[Vec<u8>]) -> Vec<u8> {
    let child = |(id, index, digest): &Link| {
        enc_map(vec![
            (1, enc_bytes(&id.0)),
            (2, enc_uint(*index)),
            (3, enc_bytes(digest)),
        ])
    };
    let children: Vec<Vec<u8>> = links.iter().map(child).collect();
    let mut out = enc_map(vec![
        (1, enc_uint(0)),
        (2, enc_uint(level)),
        (3, enc_array(&children)),
        (4, enc_uint(len)),
    ]);
    let entries = 4 + ignored.len() as u8;
    let head = if entries < 24 {
        vec![0xa0 + entries]
    } else {
        vec![0xb8, entries]
    };
    out.splice(..1, head);
    out.extend(ignored.concat());
    out
}

/// The entry `-1 - n: value`.
fn ignored(n: u8, value: &[u8]) -> Vec<u8> {
    let key = if n < 24 {
        vec![0x20 + n]
    } else {
        vec![0x38, n]
    };
    [&key, value].concat()
}

fn inner(index: u64, count: u64, plaintext: &[u8]) -> BlockEnvelope {
    let fits = |class: &&usize| plaintext.len() + 4 <= **class;
    let class = *PAD_CLASSES.iter().find(fits).unwrap() as u64;
    seal_padded(index, count, class, &pad(plaintext, class as usize, 0))
}

/// One leaf below `levels` inner blocks.
fn chain(levels: u64) -> Vec<BlockEnvelope> {
    let mut blocks = vec![odd_leaf(levels, levels + 1)];
    for level in 1..=levels {
        let below = link(blocks.last().unwrap());
        let plaintext = node(level, &[below], 1, &[]);
        blocks.push(inner(levels - level, levels + 1, &plaintext));
    }
    blocks.reverse();
    blocks
}

/// A root with `plaintext` made from the link to its one leaf.
fn under_root(plaintext: impl Fn(Link) -> Vec<u8>) -> Vec<BlockEnvelope> {
    let leaf = odd_leaf(1, 2);
    vec![inner(0, 2, &plaintext(link(&leaf))), leaf]
}

/// The entry `-1` with a string of `len` octets.
fn ignored_string(len: usize) -> Vec<u8> {
    ignored(0, &enc_bytes(&vec![0; len]))
}

/// How the operation object `blocks` is taken, in any order of arrival: its
/// payload, or `None` if the commit is skipped.
fn taken(what: &str, blocks: Vec<BlockEnvelope>) -> Option<Vec<u8>> {
    let mut repo = new_repo();
    let object = SealedObject {
        object_id: ODD,
        blocks: blocks.clone(),
    };
    let c = with_object(&repo.draft(vec![]).unwrap(), object, &publisher(0));
    let commit = c.sealed.commit.blocks.iter();
    let mut arrive: Vec<_> = commit.chain(&blocks).map(BlockEnvelope::encode).collect();
    for _ in 0..2 {
        let mut inbox = Inbox::new(REPO, BRANCH, 1 << 24);
        inbox.add_read_secret(Epoch(0), k_read(Epoch(0)));
        inbox.want(c.id());
        arrive.iter().for_each(|b| _ = inbox.add_block(b).unwrap());
        let ready = inbox.take_ready();
        assert_eq!(ready.len(), 1, "{what}");
        assert_eq!(ready[0].1.unreadable(), c.open().unreadable(), "{what}");
        // What was kept says the same.
        let again = ready[0].0.open(&k_read(Epoch(0)), &c.scope).unwrap();
        assert_eq!(again.unreadable(), c.open().unreadable(), "{what}");
        arrive.reverse();
    }
    assert_eq!(repo.admit(c.open()).status, Status::Accepted, "{what}");
    let m = materialize::<Log>(&repo);
    assert_eq!(m.skipped().is_empty(), m.state().0.len() == 1, "{what}");
    m.state().0.first().cloned()
}

/// Rules for the sender only: every replica has to take these objects, or an
/// author could make replicas differ.
#[test]
fn odd_operation_objects_are_accepted() {
    let leaf = |padded: &[u8]| {
        let leaf = seal_padded(1, 2, padded.len() as u64, padded);
        vec![inner(0, 2, &node(1, &[link(&leaf)], 1, &[])), leaf]
    };
    let inner_first = {
        let leaf = odd_leaf(2, 3);
        let middle = inner(1, 3, &node(1, &[link(&leaf)], 1, &[]));
        let root = inner(0, 3, &node(2, &[link(&middle)], 1, &[]));
        vec![root, leaf, middle]
    };
    let entries = |n| -> Vec<Vec<u8>> { (0..n).map(|i| ignored(i, &[0])).collect() };
    // Arrays in each other: the innermost item is at depth 16.
    let nested = [vec![0x81; 16], vec![0]].concat();
    let cases = [
        ("smallest class", leaf(&pad(b"x", 256, 0))),
        ("larger class than needed", leaf(&pad(b"x", 4096, 0))),
        ("padding that is not zero", leaf(&pad(b"x", 256, 0xff))),
        ("inner block before the leaf", inner_first),
        ("64 levels", chain(64)),
        (
            "64 map entries",
            under_root(|l| node(1, &[l], 1, &entries(60))),
        ),
        (
            "ignored value 16 deep",
            under_root(|l| node(1, &[l], 1, &[ignored(0, &nested)])),
        ),
        (
            "longest ignored string",
            under_root(|l| node(1, &[l], 1, &[ignored_string(1 << 18)])),
        ),
    ];
    for (what, blocks) in cases {
        assert_eq!(taken(what, blocks), Some(b"x".to_vec()), "{what}");
    }
}

#[test]
fn malformed_operation_objects_are_skipped() {
    let two = |level, links: &dyn Fn(Link) -> Vec<Link>, len| {
        under_root(|l| node(level, &links(l), len, &[]))
    };
    let one = |l| vec![l];
    let entries: Vec<Vec<u8>> = (0..61).map(|i| ignored(i, &[0])).collect();
    let nested = [vec![0x81; 17], vec![0]].concat();
    let good = node(1, &[link(&odd_leaf(1, 2))], 1, &[]);
    let root = |class, padded: &[u8]| vec![seal_padded(0, 2, class, padded), odd_leaf(1, 2)];
    let leaf_class = {
        let leaf = seal_padded(1, 2, 1024, &pad(b"x", 256, 0));
        vec![inner(0, 2, &node(1, &[link(&leaf)], 1, &[])), leaf]
    };
    let fewer = {
        let leaf = odd_leaf(1, 3);
        vec![inner(0, 3, &node(1, &[link(&leaf)], 1, &[])), leaf]
    };
    // The second child of the root is as high as the root, and empty.
    let other_level = {
        let leaf = odd_leaf(2, 6);
        let first = inner(1, 6, &node(1, &[link(&leaf)], 1, &[]));
        let empty = seal_padded(5, 6, 256, &pad(b"", 256, 0));
        let below = inner(4, 6, &node(1, &[link(&empty)], 0, &[]));
        let second = inner(3, 6, &node(2, &[link(&below)], 0, &[]));
        let root = inner(0, 6, &node(2, &[link(&first), link(&second)], 1, &[]));
        vec![root, first, leaf, second, below, empty]
    };
    // The last field: whether the root block alone shows it.
    let cases = [
        (
            "smaller than its class",
            root(1024, &pad(&good, 256, 0)),
            true,
        ),
        (
            "larger than its class",
            root(256, &pad(&good, 1024, 0)),
            true,
        ),
        ("not a class", root(300, &pad(&good, 300, 0)), true),
        ("leaf of another class", leaf_class, false),
        ("65 levels", chain(65), true),
        (
            "65 map entries",
            under_root(|l| node(1, &[l], 1, &entries)),
            true,
        ),
        (
            "ignored string that is too long",
            under_root(|l| node(1, &[l], 1, &[ignored_string((1 << 18) + 1)])),
            true,
        ),
        (
            "ignored value 17 deep",
            under_root(|l| node(1, &[l], 1, &[ignored(0, &nested)])),
            true,
        ),
        ("level 0", two(0, &one, 1), true),
        ("no children", two(1, &|_| vec![], 0), true),
        ("a leaf as a node", two(2, &one, 1), false),
        ("wrong length", two(1, &one, 2), false),
        ("fewer blocks than it says", fewer, false),
        ("inner block of another level", other_level, false),
        (
            "child at position 0",
            two(1, &|l| vec![(l.0, 0, l.2)], 1),
            true,
        ),
        (
            "position not below the count",
            two(1, &|l| vec![(l.0, 2, l.2)], 1),
            true,
        ),
        ("block named twice", two(1, &|l| vec![l, l], 2), true),
        (
            "position used twice",
            under_root(|l| {
                let other = (BlockId([9; 32]), 1, [9; 32]);
                node(1, &[l, other], 2, &[])
            }),
            true,
        ),
    ];
    // Blocks that do not fit their link, or that no tree can have. They settle the
    // object although it names a block that never arrives.
    let absent = (BlockId([9; 32]), 2, [9; 32]);
    let fits = odd_leaf(1, 3);
    let (id, position, digest) = link(&fits);
    let (k, ctx) = (k_read(Epoch(0)), scope(Epoch(0)));
    let ctx = BlockContext {
        repo: ctx.repo,
        branch: ctx.branch,
        epoch: ctx.epoch,
        kind: ObjectKind::Operation,
    };
    let of_another = seal_block(&k, &ctx, &ObjectId([1; 32]), &id, 1, 3, [1; 24], b"x").unwrap();
    let childless = inner(1, 3, &node(1, &[], 0, &[]));
    let early = [
        (
            "another id",
            1,
            fits.clone(),
            (BlockId([8; 32]), position, digest),
        ),
        (
            "another position",
            1,
            odd_leaf(2, 3),
            (BlockId([2; 32]), 1, odd_leaf(2, 3).digest()),
        ),
        ("another count", 1, odd_leaf(1, 4), link(&odd_leaf(1, 4))),
        ("another object", 1, of_another.clone(), link(&of_another)),
        (
            "inner block without children",
            2,
            childless.clone(),
            link(&childless),
        ),
    ]
    .map(|(what, level, block, link)| {
        let root = inner(0, 3, &node(level, &[link, absent], 2, &[]));
        (what, vec![root, block], false)
    });
    let twice = {
        let other = (BlockId([8; 32]), 2, digest);
        let root = inner(0, 3, &node(1, &[link(&fits), other], 2, &[]));
        ("one block for two links", vec![root, fits], false)
    };
    for (what, blocks, root_alone) in cases.into_iter().chain(early).chain([twice]) {
        if root_alone {
            assert_eq!(taken(what, blocks[..1].to_vec()), None, "{what}");
        }
        assert_eq!(taken(what, blocks), None, "{what}");
    }
}

/// An object of one leaf with `plaintext`, empty leaves, and a root, whose padding
/// classes add up to `size`.
fn of_size(kind: ObjectKind, epoch: Epoch, plaintext: &[u8], size: u64) -> SealedObject {
    const ROOT: u64 = 4096;
    let mut classes = Vec::new();
    let mut rest = size - ROOT;
    for class in PAD_CLASSES.map(|c| c as u64).into_iter().rev() {
        classes.extend((0..rest / class).map(|_| class));
        rest %= class;
    }
    assert_eq!(rest, 0);
    let count = classes.len() as u64 + 1;
    // Objects with another plaintext have other block ids.
    let unique: [u8; 24] = std::array::from_fn(|i| *plaintext.iter().rev().nth(i).unwrap_or(&0));
    let seal = |index: u64, class: u64, plaintext: &[u8]| {
        let padded = pad(plaintext, class as usize, 0);
        let mut id = BlockId([index as u8; 32]);
        id.0[8..].copy_from_slice(&unique);
        seal_padded_in(kind, epoch, id, index, count, class, &padded)
    };
    let leaf = |(i, class): (usize, &u64)| {
        let plaintext = if i == 0 { plaintext } else { &[] };
        seal(i as u64 + 1, *class, plaintext)
    };
    let mut blocks: Vec<BlockEnvelope> = classes.iter().enumerate().map(leaf).collect();
    let links: Vec<Link> = blocks.iter().map(link).collect();
    let root = node(1, &links, plaintext.len() as u64, &[]);
    blocks.insert(0, seal(0, ROOT, &root));
    let object = SealedObject {
        object_id: ODD,
        blocks,
    };
    assert_eq!(object.padded_len(), size);
    object
}

/// Give the commit object or the operation object another size.
fn resized(c: &Sealed, kind: ObjectKind, size: u64, author: &SecretSigningKey) -> Sealed {
    let epoch = c.scope.epoch;
    let (k, ctx) = (k_read(epoch), c.context(kind));
    let limits = ObjectLimits::default();
    if kind == ObjectKind::Commit {
        let mut out = c.clone();
        let plaintext = c.sealed.commit.open(&k, &ctx, limits).unwrap();
        out.sealed.commit = of_size(kind, epoch, &plaintext, size);
        out.opened = OnceCell::new();
        return out;
    }
    let payload = c.sealed.operations[0].open(&k, &ctx, limits).unwrap();
    let object = of_size(kind, epoch, &payload, size);
    let mut out = c.edit(|commit| {
        commit.operations = vec![ObjectRoot(object.merkle_root().unwrap())];
        commit.sign(author);
    });
    out.sealed.operations = vec![object];
    out
}

/// What an [`Inbox`] makes of a commit whose blocks arrive like this, and how many of
/// them it took.
fn from_inbox(c: &Sealed, blocks: &[Vec<u8>]) -> (OpenedCommit, usize) {
    let mut inbox = inbox(40 << 20);
    inbox.want(c.id());
    for (i, block) in blocks.iter().enumerate() {
        inbox.add_block(block).unwrap();
        if let Some((sealed, opened)) = inbox.take_ready().pop() {
            // What was kept says the same.
            let again = sealed.open(&k_read(c.scope.epoch), &c.scope).unwrap();
            assert_eq!(again.rejection(), opened.rejection());
            assert_eq!(again.unreadable(), opened.unreadable());
            return (opened, i + 1);
        }
    }
    panic!("nothing was handed out");
}

/// The limit counts padding, whatever the plaintext. It has the same consequence as
/// every other limit on the object: the commit or transition is invalid, or the
/// operation is skipped.
#[test]
fn the_size_of_an_object_is_limited() {
    let too_large = Error::LimitExceeded("object blocks exceed the size limit");
    let repo = new_repo();
    let write = Sealed::new(&repo.draft(vec![b"a".to_vec()]).unwrap(), &publisher(0));
    let start = Sealed::new(&rotation(&repo, &[0]), &admin());
    let cases = [
        (&write, ObjectKind::Commit, publisher(0)),
        (&write, ObjectKind::Operation, publisher(0)),
        (&start, ObjectKind::Operation, admin()),
    ];
    for (c, kind, author) in cases {
        for (size, fits) in [(MAX_OBJECT_SIZE, true), (MAX_OBJECT_SIZE + 256, false)] {
            let c = resized(c, kind, size, &author);
            let mut arrive = blocks(&c);
            shuffle(&mut arrive, size);
            let mut results = vec![c.open()];
            // Once is enough for a valid one: unoptimized cryptography is slow.
            if !fits || (kind, c.scope.epoch) == (ObjectKind::Operation, Epoch(0)) {
                results.push(from_inbox(&c, &arrive).0);
            }
            for opened in results {
                let is_transition = opened.transition().is_some();
                if fits {
                    assert_eq!((opened.rejection(), opened.unreadable()), (None, None));
                    assert_eq!(is_transition, author.public() == admin().public());
                } else if kind == ObjectKind::Operation && author.public() != admin().public() {
                    assert_eq!(opened.unreadable(), Some(&too_large));
                } else {
                    let why = Rejection::Malformed(too_large.clone());
                    assert_eq!(opened.rejection(), Some(&why));
                }
                let status = new_repo().admit(opened.clone()).status;
                let counts = opened.rejection().is_none();
                assert_eq!(status == Status::Accepted, counts, "{status:?}");
            }
        }
    }
}

#[test]
fn a_snapshot_object_may_be_larger() {
    let size = MAX_OBJECT_SIZE + 256;
    let object = of_size(ObjectKind::Snapshot, Epoch(0), b"s", size);
    let ctx = Sealed::new(&new_repo().draft(vec![]).unwrap(), &publisher(0));
    let ctx = ctx.context(ObjectKind::Snapshot);
    let opened = object.open(&k_read(Epoch(0)), &ctx, ObjectLimits::default());
    assert_eq!(opened.unwrap(), b"s");
}

/// The verdict is there as soon as the blocks at hand are too large together, and is
/// the same for every order.
#[test]
fn an_object_that_is_too_large_is_refused_before_all_of_it_is_here() {
    let draft = new_repo().draft(vec![b"a".to_vec()]).unwrap();
    let c = Sealed::new(&draft, &publisher(0));
    // A root and three leaves of 4 MiB: any two of them are too much.
    let size = (12 << 20) + 4096;
    let c = resized(&c, ObjectKind::Operation, size, &publisher(0));
    let first: Vec<Vec<u8>> = c.sealed.commit.blocks.iter().map(|b| b.encode()).collect();
    let object = &c.sealed.operations[0].blocks;
    for order in [
        [0, 1, 2, 3],
        [0, 3, 2, 1],
        [0, 2, 1, 3],
        [1, 2, 0, 3],
        [3, 0, 1, 2],
    ] {
        let mut arrive = first.clone();
        arrive.extend(order.map(|i| object[i].encode()));
        let (opened, used) = from_inbox(&c, &arrive);
        assert_eq!(used, first.len() + 3, "{order:?}");
        assert!(opened.unreadable().is_some());
        assert_eq!(opened.unreadable(), c.open().unreadable());
    }
}

/// 40 MiB hold every valid commit twice, as the documentation of [`Inbox::new`] says.
#[test]
fn an_inbox_has_room_for_the_largest_commit() {
    let repo = new_repo();
    let payload = vec![b'x'; MAX_OPERATION_LEN];
    let c = Sealed::new(&repo.draft(vec![payload]).unwrap(), &publisher(0));
    let c = c.edit(|commit| {
        commit.parents = (0..MAX_PARENTS).map(wide).collect();
        commit.sign(&publisher(0));
    });
    let c = resized(&c, ObjectKind::Operation, MAX_OBJECT_SIZE, &publisher(0));
    let c = resized(&c, ObjectKind::Commit, MAX_OBJECT_SIZE, &publisher(0));

    let waits = &sharing_an_operation(1, 0, b"y")[0];
    let mut inbox = inbox(40 << 20);
    for commit in [waits, &c] {
        inbox.want(commit.id());
        add(&mut inbox, &commit.sealed.commit);
    }
    add(&mut inbox, &c.sealed.operations[0]);
    assert_eq!(dropped(&mut inbox), 0, "the older one is still there");
    let ready = inbox.take_ready();
    assert_eq!(ready.len(), 1);
    assert_eq!(
        (ready[0].1.rejection(), ready[0].1.unreadable()),
        (None, None)
    );
}

/// A delta commit names at most one operation object and a transition exactly one.
/// Everyone can tell before fetching any.
#[test]
fn the_number_of_operations_is_checked_before_they_are_fetched() {
    let mut repo = new_repo();
    let draft = repo.draft(vec![b"a".to_vec()]).unwrap();
    let two = CommitDraft {
        payloads: vec![b"a".to_vec(), b"b".to_vec()],
        ..draft.clone()
    };
    assert!(two.seal(&k_read(Epoch(0)), &publisher(0)).is_err());
    let delta = Sealed::new(&draft, &publisher(0));
    let transition = Sealed::new(&rotation(&repo, &[0]), &admin());
    let naming = |c: &Sealed, n: usize, by: &SecretSigningKey| {
        let mut c = c.edit(|commit| {
            commit.operations = vec![commit.operations[0]; n];
            commit.sign(by);
        });
        c.sealed.operations.clear();
        c
    };
    let bad = [
        naming(&delta, 2, &publisher(0)),
        naming(&delta, 4096, &publisher(0)),
        naming(&transition, 0, &admin()),
        naming(&transition, 2, &admin()),
    ];
    for (n, bad) in bad.iter().enumerate() {
        let mut inbox = inbox(1 << 30);
        inbox.want(bad.id());
        for block in &bad.sealed.commit.blocks {
            inbox.add_block(&block.encode()).unwrap();
        }
        assert_eq!(inbox.take_ready().len(), 1, "nothing else is asked for");
        assert_rejected(&mut repo, bad, |why| match why {
            Rejection::TooManyOperations => n < 2,
            Rejection::BadTransition(_) => n >= 2,
            _ => false,
        });
    }
}

/// A commit without an operation counts and has no effect.
#[test]
fn an_empty_commit_counts() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let c = Sealed::new(&repo.draft(vec![]).unwrap(), &publisher(0));
    assert_eq!(repo.admit(c.open()).status, Status::Accepted);
    assert_eq!(
        (log(&repo), repo.heads()),
        (vec![b"a".to_vec()], vec![c.id()])
    );
}

#[test]
fn commits_signed_for_elsewhere_are_rejected() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let c = Sealed::new(&repo.draft(vec![]).unwrap(), &publisher(0));
    let changes: [&dyn Fn(&mut Commit); 3] = [
        &|c| c.repo = RepoId([7; 32]),
        &|c| c.branch = BranchId([7; 32]),
        &|c| c.epoch = Epoch(1),
    ];
    for change in changes {
        let bad = c.edit(|commit| {
            change(commit);
            commit.sign(&publisher(0));
        });
        assert_rejects!(&mut repo, &bad, Rejection::WrongScope);
    }
    // Consistently sealed for another branch, then handed to this one.
    let mut draft = repo.draft(vec![]).unwrap();
    draft.scope.branch = BranchId([7; 32]);
    let other = Sealed::new(&draft, &publisher(0));
    assert_rejects!(&mut repo, &other, Rejection::WrongScope);
}

#[test]
fn unknown_kinds_are_rejected() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let draft = CommitDraft {
        kind: "or-set-quads-v0".into(),
        ..repo.draft(vec![]).unwrap()
    };
    assert_rejects!(
        &mut repo,
        &Sealed::new(&draft, &publisher(0)),
        Rejection::UnknownKind
    );
}

#[test]
fn unsigned_and_forged_commits_are_rejected() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let c = Sealed::new(&repo.draft(vec![]).unwrap(), &publisher(0));
    assert_rejects!(
        &mut repo,
        &c.edit(|c| c.author_sig = None),
        Rejection::BadSignature
    );
    // Changing any signed field breaks it: here, the claimed author.
    let other = AuthorKeyId(publisher(1).public().to_bytes());
    assert_rejects!(
        &mut repo,
        &c.edit(|c| c.author = other),
        Rejection::BadSignature
    );
    // The untouched original is unaffected by the verdicts on its forgeries.
    assert_eq!(repo.admit(c.open()).status, Status::Accepted);
}

#[test]
fn too_many_parents_are_rejected() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let ids = |n| (0..n).map(|i: usize| wide(i)).collect::<Vec<_>>();
    let most = CommitDraft {
        parents: ids(MAX_PARENTS),
        ..repo.draft(vec![]).unwrap()
    };
    let more = CommitDraft {
        parents: ids(MAX_PARENTS + 1),
        ..most.clone()
    };
    assert!(
        more.seal(&k_read(Epoch(0)), &publisher(0)).is_err(),
        "caught when sealing, too"
    );
    let most = Sealed::new(&most, &publisher(0));
    let more = most.edit(|c| {
        c.parents = ids(MAX_PARENTS + 1);
        c.sign(&publisher(0));
    });
    assert_rejects!(&mut repo, &more, Rejection::TooManyParents);
    assert_eq!(repo.admit(most.open()).status, Status::Quarantined);
    assert_eq!(repo.missing().count(), MAX_PARENTS);
}

#[test]
fn records_beyond_the_fixed_limits_are_rejected() {
    let mut repo = new_repo();
    let c = Sealed::new(&repo.draft(vec![]).unwrap(), &publisher(0));
    let with_operations = |n: usize| {
        c.edit(|c| {
            c.operations = vec![ObjectRoot([0; 32]); n];
            c.sign(&publisher(0));
        })
    };
    let most = with_operations(MAX_OPERATIONS);
    let header = CommitHeader::open(&k_read(Epoch(0)), &most.scope, &most.sealed.commit);
    assert!(header.unwrap().commit().is_ok());
    let more = with_operations(MAX_OPERATIONS + 1);
    assert_rejects!(&mut repo, &more, Rejection::TooManyOperations);

    let huge = c.with_plaintext(&vec![0; MAX_RECORD_LEN + 1]);
    assert_rejects!(
        &mut repo,
        &huge,
        Rejection::Malformed(Error::LimitExceeded(_))
    );

    // The transition record, bounded in the same way.
    let publishers = |n: usize| (0..n).map(|i| wide(i).0).collect::<Vec<_>>();
    let k = k_read(Epoch(1));
    let transition = |n| {
        let policy = HistoryPolicy::ForwardOnly;
        repo.draft_transition(&admin(), topic(1), &k, publishers(n), policy)
            .unwrap()
    };
    let (most_draft, more) = (transition(MAX_PUBLISHERS), transition(MAX_PUBLISHERS + 1));
    assert!(more.seal(&k, &admin()).is_err());
    let most = Sealed::new(&most_draft, &admin());
    let ctx = most.context(ObjectKind::Operation);
    let record = seal_object(&k, &ctx, &ObjectId::random(), &more.payloads[0]).unwrap();
    let bad = with_object(&most_draft, record, &admin());
    assert_rejects!(
        &mut repo,
        &bad,
        Rejection::Malformed(Error::LimitExceeded(_))
    );
    assert_eq!(repo.admit(most.open()).status, Status::Accepted);

    // The number of octets counts with what a reader ignores.
    let with_len = |len: usize| {
        let mut record = most_draft.payloads[0].clone();
        record[0] += 1;
        record.extend(ignored_string(len - record.len() - 6));
        assert_eq!(record.len(), len);
        let record = seal_object(&k, &ctx, &ObjectId::random(), &record).unwrap();
        with_object(&most_draft, record, &admin())
    };
    let mut repo = new_repo();
    for more in [1, 2] {
        assert_rejects!(
            &mut repo,
            &with_len(MAX_RECORD_LEN + more),
            Rejection::Malformed(Error::LimitExceeded(_))
        );
    }
    let exact = with_len(MAX_RECORD_LEN);
    assert_eq!(repo.admit(exact.open()).status, Status::Accepted);
}

#[test]
fn a_commit_is_not_sealed_if_no_reader_accepts_its_record() {
    let mut draft = new_repo().draft(vec![]).unwrap();
    let commit = Sealed::new(&draft, &publisher(0)).open();
    let mut commit = commit.commit().unwrap().clone();
    // Long enough that the length itself takes as many octets as it will below.
    commit.crdt_kind = "k".repeat(100_000);
    let rest = commit.encode().len() - commit.crdt_kind.len();
    let mut seal = |kind_len: usize| {
        draft.kind = "k".repeat(kind_len);
        draft.seal(&k_read(Epoch(0)), &publisher(0))
    };
    assert!(seal(MAX_RECORD_LEN - rest).is_ok());
    for more in [1, 2] {
        let sealed = seal(MAX_RECORD_LEN - rest + more);
        assert!(matches!(sealed, Err(Error::LimitExceeded(_))));
    }
    let long = vec![0; MAX_OPERATION_LEN + 2];
    let draft = new_repo().draft(vec![long]).unwrap();
    let sealed = draft.seal(&k_read(Epoch(0)), &publisher(0));
    assert!(matches!(sealed, Err(Error::LimitExceeded(_))));
}

fn wide(i: usize) -> CommitId {
    let mut id = [0xee; 32];
    id[..8].copy_from_slice(&(i as u64).to_be_bytes());
    CommitId(id)
}

#[test]
fn only_publishers_of_the_epoch_can_commit() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let draft = repo.draft(vec![b"x".to_vec()]).unwrap();
    assert_rejects!(
        &mut repo,
        &Sealed::new(&draft, &publisher(3)),
        Rejection::NotAPublisher
    );
    // Admin authority is not publish authority.
    assert_rejects!(
        &mut repo,
        &Sealed::new(&draft, &admin()),
        Rejection::NotAPublisher
    );

    rotate(&mut repo, &[1, 3]);
    let draft = repo.draft(vec![b"y".to_vec()]).unwrap();
    assert_rejects!(
        &mut repo,
        &Sealed::new(&draft, &publisher(0)),
        Rejection::NotAPublisher
    );
    write(&mut repo, 3, b"y");
}

#[test]
fn clocks_must_follow_the_parents() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    write(&mut repo, 0, b"b");
    for clock in [0, 1, 2, 4, u64::MAX] {
        let draft = CommitDraft {
            clock,
            ..repo.draft(vec![]).unwrap()
        };
        assert_rejects!(
            &mut repo,
            &Sealed::new(&draft, &publisher(0)),
            Rejection::BadClock
        );
    }
    let root = CommitDraft {
        clock: 2,
        parents: vec![],
        ..repo.draft(vec![]).unwrap()
    };
    assert_rejects!(
        &mut repo,
        &Sealed::new(&root, &publisher(0)),
        Rejection::BadClock
    );
}

#[test]
fn parents_must_be_in_the_same_epoch() {
    let mut repo = new_repo();
    let a = write(&mut repo, 0, b"a");
    // Old-epoch commit that claims the new epoch without a transition.
    let skip = CommitDraft {
        scope: scope(Epoch(1)),
        ..repo.draft(vec![]).unwrap()
    };
    assert_rejects!(
        &mut repo,
        &Sealed::new(&skip, &publisher(0)),
        Rejection::ParentEpoch
    );

    let t = rotate(&mut repo, &[0]);
    // A new-epoch commit cannot pull an old-epoch commit in by itself.
    let both = CommitDraft {
        parents: vec![a.id(), t.id()],
        ..repo.draft(vec![]).unwrap()
    };
    assert_rejects!(
        &mut repo,
        &Sealed::new(&both, &publisher(0)),
        Rejection::ParentEpoch
    );
    // Nor may an old-epoch commit sit on top of the transition.
    let back = CommitDraft {
        scope: scope(Epoch(0)),
        ..repo.draft(vec![]).unwrap()
    };
    assert_rejects!(
        &mut repo,
        &Sealed::new(&back, &publisher(0)),
        Rejection::ParentEpoch
    );
    let orphan = CommitDraft {
        parents: vec![],
        clock: 1,
        ..repo.draft(vec![]).unwrap()
    };
    assert_rejects!(
        &mut repo,
        &Sealed::new(&orphan, &publisher(0)),
        Rejection::MissingParents
    );
}

#[test]
fn transitions_are_checked() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let good = rotation(&repo, &[0]);
    let record = EpochTransition::decode(&good.payloads[0], Default::default()).unwrap();
    // A changed record, for a commit of `epoch`.
    let with = |epoch, change: &dyn Fn(&mut EpochTransition), signer: &SecretSigningKey| {
        let mut t = record.clone();
        change(&mut t);
        t.new_read_secret_digest =
            read_secret_digest(&k_read(epoch), &t.repo, &t.branch, t.new_epoch);
        t.sign(signer, &k_read(epoch)).unwrap();
        CommitDraft {
            payloads: vec![t.encode()],
            scope: scope(epoch),
            ..good.clone()
        }
    };
    let admin_seal = |d: CommitDraft| Sealed::new(&d, &admin());

    // The commit is the publisher's: then its parents are not the admin's word.
    let bad = Sealed::new(&good, &publisher(0));
    assert_rejects!(&mut repo, &bad, Rejection::BadTransition(_));
    let bad = admin_seal(with(Epoch(1), &|_| {}, &publisher(0)));
    assert_rejects!(&mut repo, &bad, Rejection::BadTransition(_));
    let bad = admin_seal(with(Epoch(1), &|t| t.old_topic = topic(7), &admin()));
    assert_rejects!(&mut repo, &bad, Rejection::BadTransition(_));
    let rekeyed = |t: &mut EpochTransition| t.history_policy = HistoryPolicy::HistoryRekeyed;
    let bad = admin_seal(with(Epoch(1), &rekeyed, &admin()));
    assert_rejects!(&mut repo, &bad, Rejection::BadTransition(_));
    let garbage = CommitDraft {
        payloads: vec![vec![0]],
        ..good.clone()
    };
    assert!(garbage.seal(&k_read(Epoch(1)), &admin()).is_err());
    let bad = admin_seal(with(Epoch(1), &|t| t.new_epoch = Epoch(2), &admin()));
    assert_rejects!(&mut repo, &bad, Rejection::WrongScope);
    let bad = admin_seal(with(Epoch(1), &|t| t.repo = RepoId([7; 32]), &admin()));
    assert_rejects!(&mut repo, &bad, Rejection::WrongScope);

    // Epoch 1 -> 2 on top of epoch-0 parents.
    let later = |t: &mut EpochTransition| (t.old_epoch, t.new_epoch) = (Epoch(1), Epoch(2));
    let mut skip = with(Epoch(2), &later, &admin());
    assert_rejects!(&mut repo, &admin_seal(skip.clone()), Rejection::ParentEpoch);
    skip.parents.clear();
    skip.clock = 1;
    assert_rejects!(&mut repo, &admin_seal(skip), Rejection::MissingParents);

    assert_eq!(repo.admit(admin_seal(good).open()).status, Status::Accepted);
    let next = |by: &SecretSigningKey, topic, k: u64| {
        repo.draft_transition(
            by,
            topic,
            &k_read(Epoch(k)),
            vec![],
            HistoryPolicy::ForwardOnly,
        )
    };
    assert!(next(&publisher(0), topic(2), 2).is_err());
    assert!(
        next(&admin(), repo.authority().topic, 2).is_err(),
        "topic of the epoch that ends"
    );
    assert!(
        next(&admin(), topic(2), 1).is_err(),
        "read secret of the epoch that ends"
    );
    let draft = next(&admin(), topic(2), 2).unwrap();
    assert!(
        draft.seal(&k_read(Epoch(3)), &admin()).is_err(),
        "not the secret it names"
    );
}

/// No commit can name more parents, so an epoch cannot end at more heads.
#[test]
fn many_heads_are_merged_before_an_epoch_ends() {
    let mut repo = new_repo();
    let first = repo.draft(vec![]).unwrap();
    let mut branch_off = |n: usize| {
        let payloads = vec![n.to_be_bytes().to_vec()];
        let draft = CommitDraft {
            payloads,
            ..first.clone()
        };
        let c = Sealed::new(&draft, &publisher(0));
        assert_eq!(repo.admit(c.open()).status, Status::Accepted);
        let policy = HistoryPolicy::ForwardOnly;
        repo.draft_transition(&admin(), topic(1), &k_read(Epoch(1)), vec![], policy)
    };
    (0..MAX_PARENTS - 1).for_each(|n| drop(branch_off(n)));
    let all = branch_off(MAX_PARENTS).unwrap();
    assert_eq!(all.parents.len(), MAX_PARENTS);
    assert!(matches!(
        branch_off(MAX_PARENTS + 1),
        Err(Error::LimitExceeded(_))
    ));
    let merge = repo.draft(vec![]).unwrap();
    assert_eq!(merge.parents.len(), MAX_PARENTS);
    let merge = Sealed::new(&merge, &publisher(0));
    assert_eq!(repo.admit(merge.open()).status, Status::Accepted);
    assert_eq!(repo.heads().len(), 2);
    assert_eq!(rotation(&repo, &[0]).parents.len(), 2);
}

#[test]
fn a_rejection_takes_the_descendants_along() {
    let mut writer = new_repo();
    write(&mut writer, 0, b"a");
    let bad = CommitDraft {
        clock: 9,
        ..writer.draft(vec![]).unwrap()
    };
    let bad = Sealed::new(&bad, &publisher(0));
    let mut chain = vec![bad.clone()];
    for clock in 10..13 {
        let parents = vec![chain.last().unwrap().id()];
        let draft = CommitDraft {
            clock,
            parents,
            ..writer.draft(vec![]).unwrap()
        };
        chain.push(Sealed::new(&draft, &publisher(0)));
    }
    let mut repo = new_repo();
    for c in chain[1..].iter().rev() {
        assert_eq!(repo.admit(c.open()).status, Status::Quarantined);
    }
    // Its own parent is unknown here, so the verdict waits for that.
    assert_eq!(repo.admit(bad.open()).status, Status::Quarantined);
    let root = CommitDraft {
        clock: 5,
        parents: vec![],
        ..writer.draft(vec![]).unwrap()
    };
    let root = Sealed::new(&root, &publisher(0));
    assert_eq!(repo.quarantined(), 4);
    assert_rejects!(&mut repo, &root, Rejection::BadClock);
    assert_eq!(repo.quarantined(), 4);

    let mut repo = writer;
    for c in &chain[1..] {
        repo.admit(c.open());
    }
    assert_eq!(repo.missing().collect::<Vec<_>>(), vec![bad.id()]);
    let report = repo.admit(bad.open());
    assert_eq!(report.status, Status::Rejected(Rejection::BadClock));
    assert_eq!(report.rejected.len(), 4);
    assert_eq!((repo.quarantined(), repo.missing().count()), (0, 0));

    // Later descendants need no refetch of the bad commit to be turned away.
    let late = CommitDraft {
        clock: 10,
        parents: vec![bad.id()],
        ..repo.draft(vec![b"z".to_vec()]).unwrap()
    };
    let late = Sealed::new(&late, &publisher(0));
    assert_rejects!(&mut repo, &late, Rejection::RejectedParent(_));
}

// ----- opening ---------------------------------------------------------------

#[test]
fn commit_contents_are_bound_by_digest() {
    let mut repo = new_repo();
    let c = Sealed::new(&repo.draft(vec![b"a".to_vec()]).unwrap(), &publisher(0));
    let k = k_read(Epoch(0));
    let open = |s: &SealedCommit| s.open(&k, &c.scope);

    // Another object under the signed commit, even one with the same object id.
    let mut swapped = c.sealed.clone();
    let ctx = c.context(ObjectKind::Operation);
    let id = swapped.operations[0].object_id;
    swapped.operations[0] = seal_object(&k, &ctx, &id, b"evil").unwrap();
    assert!(matches!(open(&swapped), Err(Error::Integrity(_))));

    // What the commit does not name is ignored.
    let mut more = c.sealed.clone();
    more.operations.insert(0, swapped.operations[0].clone());
    assert_eq!(repo.admit(open(&more).unwrap()).status, Status::Accepted);
    assert_eq!(repo.payloads(&c.id()).unwrap(), [b"a".to_vec()]);
    let mut short = c.sealed.clone();
    short.operations.pop();
    assert!(open(&short).is_err());

    // A block lost or damaged on the way is no verdict on the commit.
    for object in [0, 1] {
        let mut damaged = c.sealed.clone();
        let blocks = if object == 0 {
            &mut damaged.commit.blocks
        } else {
            &mut damaged.operations[0].blocks
        };
        blocks[1].ciphertext[0] ^= 1;
        assert!(matches!(open(&damaged), Err(Error::Integrity(_))));
    }
    assert!(c.sealed.open(&k_read(Epoch(1)), &c.scope).is_err());
    let elsewhere = CommitScope {
        epoch: Epoch(1),
        ..c.scope
    };
    assert!(c.sealed.open(&k, &elsewhere).is_err());
}

#[test]
fn a_header_names_the_objects_to_fetch() {
    let repo = new_repo();
    let c = Sealed::new(&repo.draft(vec![b"a".to_vec()]).unwrap(), &publisher(0));
    let k = k_read(Epoch(0));
    let header = CommitHeader::open(&k, &c.scope, &c.sealed.commit).unwrap();
    assert_eq!(header.id(), c.id());
    let root = c.sealed.operations[0].merkle_root().unwrap();
    assert_eq!(header.commit().unwrap().operations, [ObjectRoot(root)]);
    assert!(header.attach(&k, &[]).is_err());
    let opened = header.attach(&k, &c.sealed.operations).unwrap();
    assert!(opened.rejection().is_none() && opened.transition().is_none());

    // For an invalid commit there is nothing to fetch.
    let bad = c.edit(|c| c.author_sig = None);
    let header = CommitHeader::open(&k, &c.scope, &bad.sealed.commit).unwrap();
    assert_eq!(header.commit(), Err(&Rejection::BadSignature));
    let opened = header.attach(&k, &[]).unwrap();
    assert_eq!(opened.rejection(), Some(&Rejection::BadSignature));
}

// ----- blocks in any order -----------------------------------------------------

/// An inbox that has the read secrets of the first two epochs.
fn inbox(max_bytes: usize) -> Inbox {
    let mut inbox = Inbox::new(REPO, BRANCH, max_bytes);
    for epoch in [Epoch(0), Epoch(1)] {
        inbox.add_read_secret(epoch, k_read(epoch));
    }
    inbox
}

fn blocks(c: &Sealed) -> Vec<Vec<u8>> {
    let SealedCommit {
        commit,
        operations,
        snapshot,
    } = &c.sealed;
    let objects = [commit].into_iter().chain(operations).chain(snapshot);
    objects
        .flat_map(|o| &o.blocks)
        .map(|b| b.encode())
        .collect()
}

fn assert_same_blocks(a: &SealedCommit, b: &SealedCommit) {
    assert_eq!(a.id(), b.id());
    assert_eq!(a.operations.len(), b.operations.len());
    let pairs = a
        .operations
        .iter()
        .zip(&b.operations)
        .chain([(&a.commit, &b.commit)]);
    for (a, b) in pairs {
        assert_eq!((a.object_id, a.root()), (b.object_id, b.root()));
        let digests = |o: &SealedObject| -> BTreeSet<[u8; 32]> {
            o.blocks.iter().map(|b| b.digest()).collect()
        };
        assert_eq!((a.blocks.len(), digests(a)), (b.blocks.len(), digests(b)));
    }
}

#[test]
fn blocks_arrive_in_any_order() {
    let mut writer = new_repo();
    let a = write(&mut writer, 0, b"a");
    let big = vec![b'x'; 200_000];
    let b = write(&mut writer, 0, &big);
    let t = rotate(&mut writer, &[0]);
    let c = write(&mut writer, 0, b"c");
    let commits = [&a, &b, &t, &c];
    let mut all: Vec<Vec<u8>> = commits.iter().flat_map(|c| blocks(c)).collect();
    all.extend(all.clone());

    for seed in 0..6 {
        shuffle(&mut all, seed);
        let mut repo = new_repo();
        let mut inbox = Inbox::new(REPO, BRANCH, 1 << 30);
        inbox.want(c.id());
        assert_eq!(inbox.missing(), [Missing::Commit(c.id())]);
        for epoch in [Epoch(0), Epoch(1)] {
            inbox.add_read_secret(epoch, k_read(epoch));
        }
        let mut blocks = all.iter();
        loop {
            for (sealed, commit) in inbox.take_ready() {
                let original = commits.iter().find(|c| c.id() == commit.id()).unwrap();
                assert_same_blocks(&sealed, &original.sealed);
                repo.admit(commit);
            }
            repo.missing().for_each(|id| inbox.want(id));
            match blocks.next() {
                Some(block) => _ = inbox.add_block(block).unwrap(),
                None if repo.label() == writer.label() => break,
                None => assert!(!inbox.take_ready().is_empty() || repo.missing().count() > 0),
            }
        }
        assert_eq!(inbox.missing(), []);
        assert_eq!(log(&repo), log(&writer));
    }
}

#[test]
fn an_inbox_names_what_is_missing() {
    let repo = new_repo();
    let c = Sealed::new(
        &repo.draft(vec![vec![b'x'; 200_000]]).unwrap(),
        &publisher(0),
    );
    let mut inbox = Inbox::new(REPO, BRANCH, 1 << 30);
    let (commit, operation) = (&c.sealed.commit, &c.sealed.operations[0]);
    inbox.want(c.id());
    inbox.add_block(&commit.blocks[0].encode()).unwrap();
    assert_eq!(inbox.missing(), [Missing::ReadSecret(c.id())]);
    inbox.add_read_secret(Epoch(1), k_read(Epoch(1)));
    assert_eq!(inbox.missing(), [Missing::ReadSecret(c.id())]);
    inbox.add_read_secret(Epoch(0), k_read(Epoch(0)));
    assert_eq!(inbox.missing(), [Missing::Block(commit.blocks[1].block_id)]);
    inbox.add_block(&commit.blocks[1].encode()).unwrap();
    let root = ObjectRoot(operation.merkle_root().unwrap());
    assert_eq!(inbox.missing(), [Missing::Object(root)]);
    inbox.add_block(&operation.blocks[0].encode()).unwrap();
    assert_eq!(inbox.missing().len(), operation.block_count() - 1);

    // A damaged block is not the one that is missing.
    let mut damaged = operation.blocks[1].clone();
    damaged.ciphertext[0] ^= 1;
    inbox.add_block(&damaged.encode()).unwrap();
    assert!(inbox.add_block(b"no block").is_err());
    assert_eq!(inbox.missing().len(), operation.block_count() - 1);

    let mut other = Inbox::new(REPO, BRANCH, 1 << 30);
    other.want(c.id());
    other.forget(&c.id());
    assert_eq!(other.missing(), []);
    for block in &operation.blocks[1..] {
        assert!(inbox.take_ready().is_empty());
        inbox.add_block(&block.encode()).unwrap();
    }
    assert_eq!(inbox.missing(), []);
    assert_eq!(inbox.take_ready()[0].1.id(), c.id());
}

/// Otherwise a publisher could hold back everything built on such a commit at
/// replicas that do not fetch all of it.
#[test]
fn an_unusable_object_is_settled_without_its_other_blocks() {
    let repo = new_repo();
    let k = k_read(Epoch(0));
    let draft = repo.draft(vec![]).unwrap();
    let large = Sealed::new(&draft, &publisher(0)).context(ObjectKind::Operation);
    let large = seal_object(
        &k,
        &large,
        &ObjectId::random(),
        &vec![0; MAX_OPERATION_LEN + 1],
    );
    let large = large.unwrap();
    // One signed leaf that was sealed under another secret.
    let mut leaf = SealedObject {
        object_id: ObjectId::random(),
        blocks: vec![],
    };
    let ctx = Sealed::new(&draft, &publisher(0)).context(ObjectKind::Operation);
    let payload = vec![0; 200_000];
    leaf.blocks = seal_object(&k, &ctx, &leaf.object_id, &payload)
        .unwrap()
        .blocks;
    // The same tree with a root that announces more blocks than an object may have.
    let mut many = leaf.clone();
    let (id, root) = (many.object_id, &leaf.blocks[0]);
    let node = open_block(&k, &ctx, root).unwrap();
    let n = MAX_OBJECT_BLOCKS + 1;
    many.blocks[0] = seal_block(&k, &ctx, &id, &root.block_id, 0, n, [7; 24], &node).unwrap();
    let bad = relink_leaf(&k, &ctx, &mut leaf);

    for (object, enough) in [(large, 0), (many, 0), (leaf, bad)] {
        let c = with_object(&draft, object, &publisher(0));
        let mut inbox = Inbox::new(REPO, BRANCH, 1 << 30);
        inbox.add_read_secret(Epoch(0), k_read(Epoch(0)));
        inbox.want(c.id());
        for block in c
            .sealed
            .commit
            .blocks
            .iter()
            .chain([&c.sealed.operations[0].blocks[0]])
        {
            inbox.add_block(&block.encode()).unwrap();
        }
        inbox
            .add_block(&c.sealed.operations[0].blocks[enough].encode())
            .unwrap();
        let (sealed, opened) = inbox.take_ready().remove(0);
        assert!(opened.unreadable().is_some());
        // What was kept is enough to come to the same result later.
        let again = sealed.open(&k, &c.scope).unwrap();
        assert_eq!(again.unreadable(), opened.unreadable());
        assert_eq!(inbox.missing(), []);
    }
}

/// Replace the last leaf of a one-level object by one under another secret, and
/// sign for it: rebuild the root with the new digest. Returns its index.
fn relink_leaf(k: &Secret32, ctx: &BlockContext, object: &mut SealedObject) -> usize {
    let at = object.blocks.len() - 1;
    let old = object.blocks[at].clone();
    let (id, n) = (object.object_id, old.chunk_count);
    let wrong = k_read(Epoch(9));
    let nonce = [7; 24];
    let new = seal_block(
        &wrong,
        ctx,
        &id,
        &old.block_id,
        old.chunk_index,
        n,
        nonce,
        b"x",
    )
    .unwrap();
    let root = &object.blocks[0];
    let mut node = open_block(k, ctx, root).unwrap();
    let digest = node.windows(32).position(|w| w == old.digest()).unwrap();
    node[digest..digest + 32].copy_from_slice(&new.digest());
    object.blocks[0] = seal_block(k, ctx, &id, &root.block_id, 0, n, nonce, &node).unwrap();
    object.blocks[at] = new;
    at
}

#[test]
fn an_inbox_is_bounded_and_asks_again() {
    let repo = new_repo();
    let draft = repo.draft(vec![vec![b'x'; 100_000]]).unwrap();
    let commits = [0, 1, 2].map(|n| Sealed::new(&draft, &publisher(n)));
    let mut inbox = Inbox::new(REPO, BRANCH, 400_000);
    inbox.add_read_secret(Epoch(0), k_read(Epoch(0)));
    commits.iter().for_each(|c| inbox.want(c.id()));
    // Everything but one block each: too much to keep.
    let parts: Vec<Vec<Vec<u8>>> = commits.iter().map(blocks).collect();
    for part in &parts {
        part[1..]
            .iter()
            .for_each(|b| _ = inbox.add_block(b).unwrap());
    }
    for part in &parts {
        inbox.add_block(&part[0]).unwrap();
    }
    let mut done = inbox.take_ready().len();
    assert!(done < 3);
    for part in &parts {
        part.iter().for_each(|b| _ = inbox.add_block(b).unwrap());
        done += inbox.take_ready().len();
    }
    assert_eq!((done, inbox.missing().len()), (3, 0));
}

/// Commits that name one operation object, each in a commit object of its own.
fn sharing_an_operation(n: usize, parents: usize, payload: &[u8]) -> Vec<Sealed> {
    let draft = CommitDraft {
        parents: (0..parents).map(wide).collect(),
        ..new_repo().draft(vec![payload.to_vec()]).unwrap()
    };
    let c = Sealed::new(&draft, &publisher(0));
    (0..n).map(|_| c.reseal()).collect()
}

/// How many commits an inbox has to start over with.
fn dropped(inbox: &mut Inbox) -> usize {
    let missing = inbox.missing().into_iter();
    missing.filter(|m| matches!(m, Missing::Commit(_))).count()
}

fn add(inbox: &mut Inbox, object: &SealedObject) {
    for block in &object.blocks {
        inbox.add_block(&block.encode()).unwrap();
    }
}

/// A commit that was dropped can be read again, even if its root block came again
/// unasked and is newer than what was known of the commit.
#[test]
fn an_inbox_starts_over_with_a_root_block_it_has() {
    let commits = sharing_an_operation(1, MAX_PARENTS, b"x");
    let (c, root) = (&commits[0], &commits[0].sealed.commit.blocks[0]);
    let others = sharing_an_operation(100, 0, b"y");
    let mut inbox = inbox(300_000);
    others.iter().for_each(|other| inbox.want(other.id()));
    inbox.want(c.id());
    add(&mut inbox, &c.sealed.commit);
    for other in &others {
        inbox.add_block(&root.encode()).unwrap();
        add(&mut inbox, &other.sealed.commit);
    }
    others.iter().for_each(|other| inbox.forget(&other.id()));
    assert_eq!(inbox.missing().len(), 1);
    add(&mut inbox, &c.sealed.commit);
    add(&mut inbox, &c.sealed.operations[0]);
    assert_eq!(inbox.take_ready().len(), 1);
}

/// What a broker has, by the name under which an [`Inbox`] asks for it.
struct Store(BTreeMap<Missing, Vec<u8>>);

impl Store {
    fn new<'a>(commits: impl IntoIterator<Item = &'a Sealed>) -> Self {
        let mut blocks = BTreeMap::new();
        for c in commits {
            let (commit, operation) = (&c.sealed.commit, &c.sealed.operations[0]);
            let root = ObjectRoot(operation.merkle_root().unwrap());
            for (object, name) in [
                (commit, Missing::Commit(c.id())),
                (operation, Missing::Object(root)),
            ] {
                blocks.insert(name, object.blocks[0].encode());
                for b in &object.blocks[1..] {
                    blocks.insert(Missing::Block(b.block_id), b.encode());
                }
            }
        }
        Store(blocks)
    }

    fn size(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }
}

/// How the blocks that an [`Inbox`] asks for reach it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Arrival {
    InOrder,
    Reversed,
    /// Ask again after each block that was of use.
    OneAtATime,
}

/// Fetch as the documentation of [`Inbox`] says. Returns the commits in the order in
/// which they came through, and the bytes that were sent.
fn fetch_all(inbox: &mut Inbox, store: &Store, arrival: Arrival) -> (Vec<CommitId>, usize) {
    let (mut done, mut sent) = (Vec::new(), 0);
    for _ in 0..100_000 {
        let names = inbox.missing();
        let mut blocks: Vec<_> = names.iter().filter_map(|name| store.0.get(name)).collect();
        if arrival == Arrival::Reversed {
            blocks.reverse();
        }
        let mut progress = false;
        for block in blocks {
            sent += block.len();
            progress |= inbox.add_block(block).unwrap();
            done.extend(inbox.take_ready().iter().map(|(_, c)| c.id()));
            if arrival == Arrival::OneAtATime && progress {
                break;
            }
        }
        if !progress && !inbox.postpone() {
            return (done, sent);
        }
    }
    panic!("this does not end: {} came through", done.len());
}

/// One publisher asks for much more than fits, and a small commit still gets through,
/// as do all others. Nothing is sent over and over.
#[test]
fn an_inbox_gets_through_more_than_fits() {
    let honest = &sharing_an_operation(1, 0, b"honest")[0];
    let draft = new_repo().draft(vec![vec![b'x'; 100_000]]).unwrap();
    let large: Vec<Sealed> = (0..60)
        .map(|_| Sealed::new(&draft, &publisher(1)))
        .collect();
    let small: Vec<Sealed> = (0..300u32)
        .map(|n| {
            let draft = new_repo().draft(vec![n.to_be_bytes().to_vec()]).unwrap();
            Sealed::new(&draft, &publisher(1))
        })
        .collect();
    for (others, limit) in [(&large, 1_500_000), (&small, 200_000)] {
        let store = Store::new(others.iter().chain([honest]));
        for arrival in [Arrival::InOrder, Arrival::Reversed, Arrival::OneAtATime] {
            let mut inbox = inbox(limit);
            others.iter().for_each(|c| inbox.want(c.id()));
            inbox.want(honest.id());
            let (done, sent) = fetch_all(&mut inbox, &store, arrival);
            assert_eq!(done.len(), others.len() + 1);
            assert_eq!(inbox.missing(), []);
            let most = if arrival == Arrival::Reversed { 2 } else { 1 };
            let size = store.size();
            assert!(sent <= most * size, "{arrival:?}: {sent} of {size}");
        }
    }
}

/// Padding can make a block much larger than anything says before it arrives. Not many
/// of them are fetched in vain.
#[test]
fn an_inbox_learns_how_much_fits() {
    let commits: Vec<Sealed> = (0..40u8)
        .map(|n| {
            let draft = new_repo().draft(vec![vec![n]]).unwrap();
            let c = Sealed::new(&draft, &publisher(1));
            resized(&c, ObjectKind::Commit, 1 << 18, &publisher(1))
        })
        .collect();
    let store = Store::new(&commits);
    for arrival in [Arrival::InOrder, Arrival::Reversed, Arrival::OneAtATime] {
        let mut inbox = inbox(1_500_000);
        commits.iter().for_each(|c| inbox.want(c.id()));
        let (done, sent) = fetch_all(&mut inbox, &store, arrival);
        assert_eq!(done.len(), commits.len());
        assert!(
            sent <= 3 * store.size(),
            "{arrival:?}: {sent} of {}",
            store.size()
        );
    }
}

/// Commits that never complete do not hold up the others for good, wherever they are in
/// the order, and each is asked for again only when the caller says so.
#[test]
fn commits_that_never_complete_let_the_others_pass() {
    let draft = new_repo().draft(vec![vec![b'x'; 100_000]]).unwrap();
    let commits: Vec<Sealed> = (0..40)
        .map(|_| Sealed::new(&draft, &publisher(1)))
        .collect();
    let (stuck, good) = commits.split_at(30);
    let mut store = Store::new(&commits);
    for (i, c) in stuck.iter().enumerate() {
        // Everything but one block, or nothing at all, or a wrong block instead of one.
        let last = c.sealed.operations[0].blocks.last().unwrap();
        store.0.remove(&Missing::Block(last.block_id)).unwrap();
        match i % 3 {
            0 => drop(store.0.remove(&Missing::Commit(c.id())).unwrap()),
            1 => {}
            _ => {
                let other = good[0].sealed.commit.blocks[0].encode();
                store.0.insert(Missing::Block(last.block_id), other);
            }
        }
    }
    for arrival in [Arrival::InOrder, Arrival::Reversed, Arrival::OneAtATime] {
        // Room for a few of them only.
        let mut inbox = inbox(1_500_000);
        commits.iter().for_each(|c| inbox.want(c.id()));
        let (done, sent) = fetch_all(&mut inbox, &store, arrival);
        assert_eq!(sorted(done), sorted(good.iter().map(Sealed::id).collect()));
        assert!(sent <= 2 * store.size(), "{arrival:?}: {sent}");
        // More commits do not give them another turn.
        for n in 0..5 {
            let new = &sharing_an_operation(1, 0, &[n])[0];
            inbox.want(new.id());
            let store = Store(
                store
                    .0
                    .clone()
                    .into_iter()
                    .chain(Store::new([new]).0)
                    .collect(),
            );
            let (done, sent) = fetch_all(&mut inbox, &store, arrival);
            assert_eq!((done, sent), (vec![new.id()], Store::new([new]).size()));
        }
        assert_eq!(inbox.missing(), []);
        inbox.retry();
        assert_ne!(inbox.missing(), []);
        // Later, one of the blocks can be had after all.
        let mut store = Store(store.0.clone());
        let last = stuck[1].sealed.operations[0].blocks.last().unwrap();
        store.0.insert(Missing::Block(last.block_id), last.encode());
        let (done, _) = fetch_all(&mut inbox, &store, arrival);
        assert_eq!(done, [stuck[1].id()]);
    }
}

/// The first commit is not to be had, and a relay answers with blocks of other wanted
/// commits instead. This is not taken for progress, so the honest one has its turn.
#[test]
fn blocks_that_were_not_asked_for_are_no_progress() {
    let draft = new_repo().draft(vec![vec![b'x'; 100_000]]).unwrap();
    let commits: Vec<Sealed> = (0..120)
        .map(|_| Sealed::new(&draft, &publisher(1)))
        .collect();
    let honest = &sharing_an_operation(1, 0, b"honest")[0];
    let store = Store::new([honest]);
    let mut inbox = inbox(750_000);
    let all = commits.iter().chain([honest]);
    all.clone().for_each(|c| inbox.want(c.id()));
    let mut others = commits[60..].iter().cycle();
    let mut done = Vec::new();
    for _ in 0..2 * all.count() {
        let mut progress = false;
        let names = inbox.missing();
        let mut answer: Vec<Vec<u8>> = names
            .iter()
            .filter_map(|name| store.0.get(name).cloned())
            .collect();
        // All but the last block of each: they never complete.
        for other in others.by_ref().take(4) {
            answer.extend(blocks(other));
            answer.pop();
        }
        for block in answer {
            progress |= inbox.add_block(&block).unwrap();
            done.extend(inbox.take_ready().iter().map(|(_, c)| c.id()));
        }
        if !progress && !inbox.postpone() {
            assert_eq!(done, [honest.id()]);
            return;
        }
    }
    panic!("this does not end");
}

/// Large commits make an inbox careful. Small ones after them do not suffer for long.
#[test]
fn an_inbox_asks_for_more_again() {
    let large: Vec<Sealed> = (0..6u8)
        .map(|n| {
            let c = &sharing_an_operation(1, 0, &[n])[0];
            resized(c, ObjectKind::Commit, 1 << 18, &publisher(0))
        })
        .collect();
    let small = sharing_an_operation(40, 0, b"y");
    let mut inbox = inbox(700_000);
    large.iter().for_each(|c| inbox.want(c.id()));
    let (done, _) = fetch_all(&mut inbox, &Store::new(&large), Arrival::InOrder);
    assert_eq!(done.len(), large.len());
    small.iter().for_each(|c| inbox.want(c.id()));
    let mut named = Vec::new();
    for c in &small {
        named.push(inbox.missing().len());
        add(&mut inbox, &c.sealed.commit);
        add(&mut inbox, &c.sealed.operations[0]);
        assert_eq!(inbox.take_ready().len(), 1);
    }
    let most = named.iter().max().unwrap();
    assert!(*most > large.len(), "{named:?}");
}

/// What is dropped are the last ones, also if a small one among them would still fit:
/// the room is for those that come before it.
#[test]
fn an_inbox_drops_from_the_back() {
    let part = |c: &Sealed| -> Vec<Vec<u8>> {
        let mut blocks = blocks(c);
        blocks.pop();
        blocks
    };
    let [a, b] = [80_000, 300_000].map(|len| {
        let draft = new_repo().draft(vec![vec![b'x'; len]]).unwrap();
        Sealed::new(&draft, &publisher(1))
    });
    let c = &sharing_an_operation(1, 0, b"c")[0];
    let mut inbox = inbox(500_000);
    [&a, &b, c].iter().for_each(|c| inbox.want(c.id()));
    for block in [c, &a, &b].into_iter().flat_map(part) {
        inbox.add_block(&block).unwrap();
    }
    inbox.forget(&a.id());
    assert_eq!(inbox.missing(), [Missing::Commit(b.id())]);
    inbox.forget(&b.id());
    assert_eq!(inbox.missing(), [Missing::Commit(c.id())]);
}

/// What arrives does not change which commits come first.
#[test]
fn an_inbox_asks_in_the_order_in_which_commits_were_wanted() {
    let commits = sharing_an_operation(8, 0, b"x");
    let mut inbox = inbox(1 << 30);
    commits.iter().for_each(|c| inbox.want(c.id()));
    let mut names: Vec<Missing> = commits.iter().map(|c| Missing::Commit(c.id())).collect();
    assert_eq!(inbox.missing(), names);
    for i in [5, 0, 7] {
        let blocks = &commits[i].sealed.commit.blocks;
        inbox.add_block(&blocks[0].encode()).unwrap();
        names[i] = Missing::Block(blocks[1].block_id);
        assert_eq!(inbox.missing(), names);
    }
    inbox.want(commits[0].id());
    assert_eq!(inbox.missing(), names, "wanted already");
    inbox.forget(&commits[0].id());
    inbox.want(commits[0].id());
    names.rotate_left(1);
    assert_eq!(inbox.missing(), names, "now the last");
}

/// An object that several commits name needs room only once.
#[test]
fn a_shared_operation_does_not_keep_the_next_commit_waiting() {
    let commits = sharing_an_operation(12, 0, &vec![b'x'; 200_000]);
    let next = &sharing_an_operation(1, 0, b"next")[0];
    let mut inbox = inbox(1_500_000);
    commits.iter().for_each(|c| inbox.want(c.id()));
    inbox.want(next.id());
    commits
        .iter()
        .for_each(|c| add(&mut inbox, &c.sealed.commit));
    let root = &commits[0].sealed.operations[0].blocks[0];
    inbox.add_block(&root.encode()).unwrap();
    let missing = inbox.missing();
    assert!(missing.len() > 1);
    assert_eq!(missing.last(), Some(&Missing::Commit(next.id())));
    let names: BTreeSet<Missing> = missing.iter().copied().collect();
    assert_eq!(names.len(), missing.len(), "each once");
}

/// Commits that are complete and wait to be taken count, too: one block can complete many.
#[test]
fn an_inbox_bounds_what_is_ready() {
    let commits = sharing_an_operation(12, 0, &vec![b'x'; 200_000]);
    let by_id: HashMap<CommitId, &Sealed> = commits.iter().map(|c| (c.id(), c)).collect();
    let mut inbox = inbox(1_500_000);
    for c in &commits {
        inbox.want(c.id());
        add(&mut inbox, &c.sealed.commit);
    }
    add(&mut inbox, &commits[0].sealed.operations[0]);
    let ready: Vec<CommitId> = inbox.take_ready().iter().map(|(_, c)| c.id()).collect();
    let mut done = ready.len();
    // Each has the payload and its block of 256 KiB.
    let most = 1_500_000 / (200_000 + (256 << 10));
    assert!((1..=most).contains(&done), "{done} are ready");
    let first: Vec<CommitId> = commits[..done].iter().map(Sealed::id).collect();
    assert_eq!(ready, first);
    assert!(dropped(&mut inbox) > 0);
    assert!(inbox.take_ready().is_empty());
    // The others are asked for again. Taken one by one, all get through.
    while let Some(missing) = inbox.missing().first().copied() {
        match missing {
            Missing::Commit(id) => add(&mut inbox, &by_id[&id].sealed.commit),
            _ => add(&mut inbox, &commits[0].sealed.operations[0]),
        }
        done += inbox.take_ready().len();
    }
    assert_eq!(done, commits.len());

    // One alone is handed out however large it is.
    let mut inbox = Inbox::new(REPO, BRANCH, 300_000);
    inbox.want(commits[0].id());
    blocks(&commits[0])
        .iter()
        .for_each(|b| _ = inbox.add_block(b).unwrap());
    inbox.add_read_secret(Epoch(0), k_read(Epoch(0)));
    while inbox.take_ready().is_empty() {
        assert_ne!(inbox.missing(), []);
        blocks(&commits[0])
            .iter()
            .for_each(|b| _ = inbox.add_block(b).unwrap());
    }
}

/// What was taken leaves its room to others.
#[test]
fn a_commit_that_was_taken_no_longer_counts() {
    let commits = sharing_an_operation(12, 0, &vec![b'x'; 200_000]);
    let waits = &sharing_an_operation(1, 0, b"y")[0];
    let mut inbox = inbox(1_500_000);
    inbox.want(waits.id());
    add(&mut inbox, &waits.sealed.commit);
    add(&mut inbox, &commits[0].sealed.operations[0]);
    for c in &commits {
        inbox.want(c.id());
        add(&mut inbox, &c.sealed.commit);
        assert_eq!(inbox.take_ready().len(), 1);
    }
    assert_eq!(dropped(&mut inbox), 0);
    add(&mut inbox, &waits.sealed.operations[0]);
    assert_eq!(inbox.take_ready().len(), 1);
}

// ----- quarantine --------------------------------------------------------------

#[test]
fn a_deep_chain_repairs_from_the_tip_down() {
    let mut writer = new_repo();
    let chain: Vec<Sealed> = (0..400u32)
        .map(|i| write(&mut writer, 0, &i.to_be_bytes()))
        .collect();
    let opened: Vec<OpenedCommit> = chain.iter().rev().map(Sealed::open).collect();
    // A small stack, because nothing may recurse along the chain.
    let admit = move || {
        let mut repo = new_repo();
        let mut report = None;
        for (held, c) in opened.into_iter().enumerate() {
            assert_eq!(
                (repo.quarantined(), repo.missing().count()),
                (held, held.min(1))
            );
            report = Some(repo.admit(c));
        }
        (repo, report.unwrap())
    };
    let thread = std::thread::Builder::new()
        .stack_size(160 << 10)
        .spawn(admit)
        .unwrap();
    let (repo, report) = thread.join().unwrap();
    assert_eq!(report.accepted.len(), chain.len());
    assert_eq!((repo.quarantined(), repo.missing().count()), (0, 0));
    assert_eq!((repo.label(), log(&repo)), (writer.label(), log(&writer)));
}

#[test]
fn a_full_quarantine_still_makes_progress() {
    let mut writer = new_repo();
    let chain: Vec<Sealed> = (0..40u8).map(|i| write(&mut writer, 0, &[i])).collect();
    let by_id: HashMap<CommitId, &Sealed> = chain.iter().map(|c| (c.id(), c)).collect();
    let limits = RepoLimits {
        max_quarantined: 8,
        ..RepoLimits::default()
    };
    let mut repo = new_repo_with(limits);
    let head = chain.last().unwrap();
    let (mut rounds, mut most) = (0, 0);
    while repo.label() != writer.label() {
        repo.admit(head.open());
        while let Some(id) = next_missing(&repo) {
            repo.admit(by_id[&id].open());
            most = most.max(repo.quarantined());
        }
        rounds += 1;
        assert!(rounds < 10, "no progress");
    }
    assert_eq!(most, limits.max_quarantined);
}

#[test]
fn quarantine_is_bounded_in_bytes_and_against_missing_parents() {
    let limits = RepoLimits {
        max_quarantined_bytes: 40_000,
        ..RepoLimits::default()
    };
    let mut repo = new_repo_with(limits);
    let base = repo.draft(vec![vec![b'x'; 10_000]]).unwrap();
    let bogus = |i| CommitDraft {
        parents: vec![wide(i)],
        ..base.clone()
    };
    let ids: Vec<CommitId> = (0..10)
        .map(|i| {
            let c = Sealed::new(&bogus(i), &publisher(0));
            assert_eq!(repo.admit(c.open()).status, Status::Quarantined);
            assert!(repo.quarantined() <= 3);
            assert_eq!(repo.missing().count(), repo.quarantined());
            c.id()
        })
        .collect();
    assert_eq!(repo.quarantined(), 3);
    // A commit that never fits is not held, and does not stay on the books.
    let huge = CommitDraft {
        payloads: vec![vec![b'x'; 50_000]],
        ..bogus(99)
    };
    let huge = Sealed::new(&huge, &publisher(0));
    let report = repo.admit(huge.open());
    assert_eq!(report.status, Status::Evicted);
    assert_eq!(report.evicted, [&ids[7..], &[huge.id()]].concat());
    assert_eq!((repo.quarantined(), repo.missing().count()), (0, 0));
    // In-order commits never pass through the quarantine.
    write(&mut repo, 0, &[b'y'; 50_000]);
}

/// The names in a commit take up space, too.
#[test]
fn quarantine_counts_parents_and_publishers() {
    let limits = RepoLimits {
        max_quarantined_bytes: 1 << 20,
        ..RepoLimits::default()
    };
    let mut repo = new_repo_with(limits);
    for c in sharing_an_operation(8, MAX_PARENTS, b"x") {
        assert_eq!(repo.admit(c.open()).status, Status::Quarantined);
    }
    assert!(repo.quarantined() <= 4, "{} are held", repo.quarantined());

    let mut repo = new_repo_with(limits);
    let k = k_read(Epoch(1));
    let publishers = (0..MAX_PUBLISHERS).map(|i| wide(i).0).collect();
    let t = repo.draft_transition(
        &admin(),
        topic(1),
        &k,
        publishers,
        HistoryPolicy::ForwardOnly,
    );
    let t = CommitDraft {
        parents: vec![wide(0)],
        ..t.unwrap()
    };
    let t = Sealed::new(&t, &admin());
    for _ in 0..8 {
        assert_eq!(repo.admit(t.reseal().open()).status, Status::Quarantined);
    }
    assert!(repo.quarantined() <= 4, "{} are held", repo.quarantined());
}

/// Anyone with the read secret can seal commits on parents that do not exist.
#[test]
fn commits_of_outsiders_do_not_wait_for_parents() {
    let mut writer = new_repo();
    let a = write(&mut writer, 0, b"a");
    let by = |n| Sealed::new(&writer.draft(vec![]).unwrap(), &publisher(n));
    let (outsider, member) = (by(7), by(1));
    let mut repo = new_repo();
    let report = repo.admit(outsider.open());
    assert_eq!(report.status, Status::Evicted);
    assert_eq!(
        (report.evicted, report.rejected),
        (vec![outsider.id()], vec![])
    );
    assert_eq!((repo.quarantined(), repo.missing().count()), (0, 0));
    assert_eq!(repo.admit(member.open()).status, Status::Quarantined);

    // It is held if another commit waits for it: that one has to settle, too.
    let child = Sealed::new(
        &CommitDraft {
            parents: vec![outsider.id()],
            clock: 3,
            ..writer.draft(vec![]).unwrap()
        },
        &publisher(1),
    );
    repo.admit(child.open());
    assert_eq!(repo.admit(outsider.open()).status, Status::Quarantined);
    let report = repo.admit(a.open());
    assert_eq!(report.accepted, sorted(vec![a.id(), member.id()]));
    let rejected: BTreeMap<_, _> = report.rejected.into_iter().collect();
    let expected = [
        (outsider.id(), Rejection::NotAPublisher),
        (child.id(), Rejection::RejectedParent(outsider.id())),
    ];
    assert_eq!(rejected, expected.into());

    // Of an epoch that is not known yet, nobody can say who its publishers are.
    rotate(&mut writer, &[1]);
    let draft = writer.draft(vec![]).unwrap();
    let later = Sealed::new(&draft, &publisher(0));
    assert_eq!(repo.admit(later.open()).status, Status::Quarantined);
    // Nor if one with the same number is known, but has another read secret.
    let unknown = CommitDraft {
        parents: vec![wide(0)],
        ..draft
    };
    let secret = Secret32([0x77; 32]);
    let other = unknown.seal(&secret, &publisher(0)).unwrap();
    let other = other.open(&secret, &unknown.scope).unwrap();
    assert_eq!(writer.admit(other).status, Status::Quarantined);
    let same = Sealed::new(&unknown, &publisher(0));
    assert_eq!(writer.admit(same.open()).status, Status::Evicted);

    // Of two that share a secret, it can be either.
    let (first, [one, two]) = rivals();
    let mut repo = new_repo();
    admit_all(&mut repo, &[&first, &one[0], &two[0], &one[1], &two[1]]);
    for (n, held) in [(0, false), (1, true), (2, true)] {
        let c = Sealed::new(&unknown, &publisher(n));
        let status = repo.admit(c.open()).status;
        assert_eq!(status == Status::Quarantined, held, "{n}: {status:?}");
    }
}

#[test]
fn the_memory_of_rejections_is_bounded_and_only_a_cache() {
    let limits = RepoLimits {
        max_remembered: 2,
        ..RepoLimits::default()
    };
    let mut repo = new_repo_with(limits);
    let c = Sealed::new(&repo.draft(vec![]).unwrap(), &publisher(0));
    let bad: Vec<Sealed> = (0..4).map(|_| c.edit(|c| c.author_sig = None)).collect();
    for b in &bad {
        repo.admit(b.open());
    }
    // The last two are known, and stay so. The others were forgotten, so they are judged again.
    for (n, news) in [(3, 0), (2, 0), (0, 1), (1, 1)] {
        let report = repo.admit(bad[n].open());
        assert!(matches!(report.status, Status::Rejected(_)));
        assert_eq!(report.rejected.len(), news, "{n}");
    }
}

#[test]
fn resealed_commits_are_one_commit() {
    let mut writer = new_repo();
    assert_eq!((writer.len(), writer.is_empty()), (0, true));
    let a = write(&mut writer, 0, b"a");
    let b = write(&mut writer, 0, b"b");
    assert_eq!((writer.len(), writer.is_empty()), (2, false));
    let mut repo = new_repo();
    // The reader's copy arrives first, then a child of the original.
    let copy = a.reseal();
    assert_ne!(copy.id(), a.id());
    assert_eq!(repo.admit(copy.open()).status, Status::Accepted);
    assert_eq!(repo.admit(b.open()).status, Status::Quarantined);
    let known = |repo: &Repo| [&copy, &a, &b].map(|c| repo.contains(&c.id()));
    assert_eq!(known(&repo), [true, false, false]);
    let report = repo.admit(a.open());
    assert_eq!(
        (report.status, report.accepted),
        (Status::Duplicate, vec![b.id()])
    );
    assert_eq!(known(&repo), [true; 3]);
    for _ in 0..3 {
        assert_eq!(repo.admit(a.reseal().open()).status, Status::Duplicate);
    }
    assert_eq!((repo.label(), log(&repo)), (writer.label(), log(&writer)));
    assert_eq!(repo.len(), 2);
}

// ----- epochs --------------------------------------------------------------------

#[test]
fn a_late_commit_does_not_count_whenever_it_arrives() {
    let mut writer = new_repo();
    let a = write(&mut writer, 0, b"a");
    let mut removed = new_repo();
    admit_all(&mut removed, &[&a]);
    let late = write(&mut removed, 2, b"late");
    let later = write(&mut removed, 2, b"later");
    let t = rotate(&mut writer, &[0, 1]);
    let c = write(&mut writer, 1, b"c");

    let mut first = new_repo();
    admit_all(&mut first, &[&a, &late, &later]);
    assert_eq!(log(&first).len(), 3);
    let report = first.admit(t.open());
    assert_eq!(report.accepted, vec![t.id()]);
    assert_eq!(
        sorted(report.superseded),
        sorted(vec![late.id(), later.id()])
    );
    assert_eq!(first.admit(late.open()).status, Status::Duplicate);
    // Still readable, so that an honest author can issue it again.
    assert_eq!(first.payloads(&late.id()).unwrap(), [b"late".to_vec()]);
    first.admit(c.open());

    let mut last = new_repo();
    admit_all(&mut last, &[&a, &t, &c]);
    assert_eq!(last.admit(late.open()).status, Status::Superseded);
    assert_eq!(last.payloads(&late.id()), None, "not stored");
    assert_eq!(last.admit(late.open()).status, Status::Superseded);
    // Its descendants are turned away without fetching it again.
    assert_eq!(last.admit(later.open()).status, Status::Superseded);
    assert_eq!(last.missing().count(), 0);

    assert_eq!((first.label(), log(&first)), (writer.label(), log(&writer)));
    assert_eq!((last.label(), log(&last)), (writer.label(), log(&writer)));
    assert_eq!(log(&last), [b"a".to_vec(), b"c".to_vec()]);

    // A reader who seals the transition again does not make it forget that.
    assert_eq!(last.admit(t.reseal().open()).status, Status::Duplicate);
    assert_eq!(last.admit(later.open()).status, Status::Superseded);
    assert_eq!(last.quarantined(), 0);
    assert!(last.draft(vec![]).is_ok());
}

#[test]
fn an_empty_first_epoch_can_be_closed() {
    let mut repo = new_repo();
    rotate(&mut repo, &[1]);
    write(&mut repo, 1, b"a");
    rotate(&mut repo, &[2]);
    rotate(&mut repo, &[2]);
    write(&mut repo, 2, b"b");
    assert_eq!(repo.authority().epoch, Epoch(3));
    assert_eq!(log(&repo), [b"a".to_vec(), b"b".to_vec()]);
}

#[test]
fn nothing_is_written_once_a_later_epoch_is_known() {
    let mut writer = new_repo();
    let a = write(&mut writer, 0, b"a");
    let t = rotate(&mut writer, &[0]);
    let mut late = new_repo();
    assert_eq!(late.admit(t.open()).status, Status::Quarantined);
    assert!(late.draft(vec![]).is_err());
    let k = k_read(Epoch(1));
    let policy = HistoryPolicy::ForwardOnly;
    let second = late.draft_transition(&admin(), topic(1), &k, vec![], policy);
    assert!(second.is_err());
    late.admit(a.open());
    write(&mut late, 0, b"b");

    // Being evicted from quarantine does not make it unknown.
    let mut tiny = new_repo_with(RepoLimits {
        max_quarantined: 0,
        ..RepoLimits::default()
    });
    assert_eq!(tiny.admit(t.open()).status, Status::Evicted);
    assert!(tiny.draft(vec![]).is_err());
    admit_all(&mut tiny, &[&a, &t]);
    assert!(tiny.draft(vec![]).is_ok());

    // One into an epoch that is known already does not stop writes, only transitions.
    let (first, [win, lose]) = rivals();
    let mut repo = new_repo();
    admit_all(&mut repo, &[&first, &lose[0], &lose[1], &win[1]]);
    assert_eq!(repo.quarantined(), 1);
    assert!(repo.draft(vec![]).is_ok());
    let third = repo.draft_transition(&admin(), topic(2), &k_read(Epoch(2)), vec![], policy);
    assert!(third.is_err());

    // One that turns out to be invalid is no reason to stop.
    let mut repo = new_repo();
    let bad = CommitDraft {
        clock: 9,
        ..new_repo().draft(vec![]).unwrap()
    };
    let bad = Sealed::new(&bad, &publisher(0));
    let mut on_bad = rotation(&repo, &[0]);
    on_bad.parents = vec![bad.id()];
    repo.admit(Sealed::new(&on_bad, &admin()).open());
    assert!(repo.draft(vec![]).is_err());
    repo.admit(bad.open());
    assert!(repo.draft(vec![]).is_ok());

    // A grant for a later epoch says the same, if it is authentic.
    let mut g = publish_grant(0);
    g.epoch = Epoch(2);
    g.sign(&publisher(0));
    assert_eq!(repo.note_grant(&g), Err(Error::BadSignature));
    repo.note_grant(&publish_grant(0)).unwrap();
    assert!(repo.draft(vec![]).is_ok());
    g.sign(&admin());
    repo.note_grant(&g).unwrap();
    assert!(repo.draft(vec![]).is_err());
    rotate(&mut repo, &[0]);
    assert!(repo.draft(vec![]).is_err());
    rotate(&mut repo, &[0]);
    assert!(repo.draft(vec![]).is_ok());
}

#[test]
fn a_received_read_secret_is_checked_against_the_admins_signature() {
    let mut repo = new_repo();
    let ok = publish_grant(0);
    let confirm = |repo: &Repo, grant: &PublicGrant, k: u64| {
        repo.confirm_read_secret(grant, &k_read(Epoch(k)))
    };
    // No commit is needed.
    confirm(&repo, &ok, 0).unwrap();
    assert!(matches!(confirm(&repo, &ok, 1), Err(Error::Integrity(_))));
    let mut forged = ok.clone();
    forged.sign(&publisher(0));
    assert_eq!(confirm(&repo, &forged, 0), Err(Error::BadSignature));

    // The transition decides about a later epoch, whatever the older grant names.
    rotate(&mut repo, &[0]);
    confirm(&repo, &ok, 1).unwrap();
    assert!(confirm(&repo, &ok, 0).is_err(), "of an earlier epoch");
    let mut capped = ok.clone();
    capped.max_epoch = Some(Epoch(0));
    capped.sign(&admin());
    assert!(confirm(&repo, &capped, 1).is_err());

    // A pruned replica can still tell.
    write(&mut repo, 0, b"a");
    let snapshot = materialize::<Set>(&repo).snapshot(&repo).unwrap().unwrap();
    let authority = repo.authority().clone();
    let back = Repo::restore(trust(), authority, snapshot, RepoLimits::default()).unwrap();
    confirm(&back, &ok, 1).unwrap();
    assert!(confirm(&back, &ok, 0).is_err());

    let mut later = ok.clone();
    later.epoch = Epoch(2);
    later.sign(&admin());
    repo.note_grant(&later).unwrap();
    assert!(confirm(&repo, &ok, 1).is_err(), "a later epoch is known");
}

/// Whoever holds a commit can seal its commit object again, also under a secret
/// of its own. The operation objects are signed, so they do not open under it.
#[test]
fn a_copy_under_another_secret_does_not_condemn_the_commit() {
    let mut writer = new_repo();
    let t = rotate(&mut writer, &[0]);
    let after = write(&mut writer, 0, b"a");
    let made_up = k_read(Epoch(7));
    let ctx = t.context(ObjectKind::Commit);
    let plaintext = t.open().commit().unwrap().encode();
    let commit = seal_object(&made_up, &ctx, &ObjectId::random(), &plaintext).unwrap();
    let copy = SealedCommit {
        commit,
        ..t.sealed.clone()
    };
    assert_ne!(copy.id().unwrap(), t.id());

    let mut repo = new_repo();
    let status = repo.admit(copy.open(&made_up, &t.scope).unwrap()).status;
    assert!(matches!(status, Status::Rejected(Rejection::Malformed(_))));
    admit_all(&mut repo, &[&t, &after]);
    assert_eq!(repo.label(), writer.label());
}

/// `CommitDraft::seal` refuses to make such a transition; admission has to refuse
/// one all the same.
#[test]
fn a_transition_under_another_secret_than_it_names_is_rejected() {
    let mut repo = new_repo();
    let t = Sealed::new(&rotation(&repo, &[0]), &admin());
    let (named, used) = (k_read(Epoch(1)), k_read(Epoch(7)));
    let seal = |kind, plaintext: &[u8]| {
        seal_object(&used, &t.context(kind), &ObjectId::random(), plaintext).unwrap()
    };
    let ctx = t.context(ObjectKind::Operation);
    let record = t.sealed.operations[0]
        .open(&named, &ctx, ObjectLimits::default())
        .unwrap();
    let operation = seal(ObjectKind::Operation, &record);
    let mut commit = t.open().commit().unwrap().clone();
    commit.operations = vec![ObjectRoot(operation.merkle_root().unwrap())];
    commit.sign(&admin());
    let commit = seal(ObjectKind::Commit, &commit.encode());
    let bad = SealedCommit {
        commit,
        operations: vec![operation],
        snapshot: None,
    };
    let status = repo.admit(bad.open(&used, &t.scope).unwrap()).status;
    assert_eq!(status, Status::Rejected(Rejection::WrongReadSecret));
    assert_eq!(repo.authority().epoch, Epoch(0));
    assert_eq!(repo.admit(t.open()).status, Status::Accepted);
}

/// Two transitions compete for epoch 1, each with its own read secret, and a
/// member holds both. A copy of a commit under the wrong one of the two is not
/// that commit, whenever it arrives.
#[test]
fn a_commit_is_read_under_the_secret_of_its_own_transition() {
    let mut base = new_repo();
    let a = write(&mut base, 0, b"a");
    let secrets = [k_read(Epoch(1)), k_read(Epoch(7))];
    let mut sides = [0u8, 1].map(|n| {
        let k = &secrets[n as usize];
        let mut repo = new_repo();
        admit_all(&mut repo, &[&a]);
        let policy = HistoryPolicy::ForwardOnly;
        let publishers = keys(&[n]);
        let t = repo.draft_transition(&admin(), topic(n as u64 + 1), k, publishers, policy);
        let t = t.unwrap().seal(k, &admin()).unwrap();
        let opened = t.open(k, &scope(Epoch(1))).unwrap();
        let content = opened.commit().unwrap().content_id();
        assert_eq!(repo.admit(opened).status, Status::Accepted);
        let x = repo.draft(vec![vec![n]]).unwrap();
        (content, k, t, x.seal(k, &publisher(n)).unwrap(), n)
    });
    sides.sort_by_key(|side| side.0);
    let [(_, k, t1, x1, n), (_, other, t2, x2, _)] = sides;

    let ctx = BlockContext {
        repo: REPO,
        branch: BRANCH,
        epoch: Epoch(1),
        kind: ObjectKind::Commit,
    };
    let limits = ObjectLimits::default();
    let plaintext = x1.commit.open(k, &ctx, limits).unwrap();
    let commit = seal_object(other, &ctx, &ObjectId::random(), &plaintext).unwrap();
    let copy = SealedCommit {
        commit,
        ..x1.clone()
    };
    let rejected = vec![(copy.id().unwrap(), Rejection::WrongReadSecret)];

    let all = [&copy, &x1, &x2, &t1, &t2, &a.sealed];
    let orders = [
        [0, 1, 2, 3, 4, 5],
        [5, 4, 3, 2, 1, 0],
        [3, 5, 0, 4, 2, 1],
        [5, 3, 1, 0, 2, 4],
    ];
    for order in orders {
        for keys_first in [[k, other], [other, k]] {
            let mut inbox = Inbox::new(REPO, BRANCH, 1 << 30);
            inbox.add_read_secret(Epoch(0), k_read(Epoch(0)));
            for k in keys_first {
                inbox.add_read_secret(Epoch(1), k.clone());
            }
            let mut repo = new_repo();
            let mut got = Vec::new();
            for commit in order.map(|i| all[i]) {
                inbox.want(commit.id().unwrap());
                for block in commit
                    .commit
                    .blocks
                    .iter()
                    .chain(&commit.operations[0].blocks)
                {
                    inbox.add_block(&block.encode()).unwrap();
                }
                for (_, opened) in inbox.take_ready() {
                    got.extend(repo.admit(opened).rejected);
                }
            }
            assert!(inbox.missing().is_empty());
            assert_eq!(got, rejected);
            let m = materialize::<Log>(&repo);
            assert_eq!(m.state().0, [b"a".to_vec(), vec![n]]);
            assert!(m.skipped().is_empty());
        }
    }

    // Everything a commit names is read under the commit's own secret.
    let header = CommitHeader::open(other, &scope(Epoch(1)), &copy.commit).unwrap();
    assert!(matches!(
        header.attach(k, &copy.operations),
        Err(Error::Integrity(_))
    ));
    header.attach(other, &copy.operations).unwrap();
}

/// Two commits name the same second id of a known commit, and the one that waited
/// for it first is still waiting for something else.
#[test]
fn a_second_id_reaches_everyone_who_waits_for_it() {
    let mut writer = new_repo();
    let a = write(&mut writer, 0, b"a");
    let b = write(&mut writer, 0, b"b");
    let again = a.reseal();
    let on = |by, parents: Vec<CommitId>, clock| {
        let draft = CommitDraft {
            parents,
            clock,
            ..new_repo().draft(vec![]).unwrap()
        };
        Sealed::new(&draft, &publisher(by))
    };
    let c = on(1, vec![again.id(), b.id()], 3);
    let d = on(1, vec![again.id()], 2);

    let mut repo = new_repo();
    admit_all(&mut repo, &[&a, &c, &again, &d]);
    assert_eq!(repo.quarantined(), 2);
    let report = repo.admit(b.open());
    assert_eq!(report.accepted, sorted(vec![b.id(), c.id(), d.id()]));
    assert_eq!((repo.quarantined(), repo.missing().count()), (0, 0));
    // Nobody has to fetch the copy again.
    let e = on(2, vec![again.id()], 2);
    assert_eq!(repo.admit(e.open()).status, Status::Accepted);
}

/// The order that lets a repair end however small the quarantine is.
#[test]
fn the_first_missing_commit_is_an_ancestor_of_the_newest() {
    let mut writer = new_repo();
    let a = write(&mut writer, 0, b"a");
    let b = write(&mut writer, 0, b"b");
    let c = write(&mut writer, 0, b"c");
    let mut other = new_repo();
    let x = write(&mut other, 1, b"x");
    let y = write(&mut other, 1, b"y");

    // Often enough that no other order gives this by chance.
    let orders = [([&c, &b], [&y, &x]), ([&y, &x], [&c, &b])];
    for (one, two) in orders.into_iter().cycle().take(40) {
        let mut repo = new_repo();
        repo.admit(one[0].open());
        assert_eq!(next_missing(&repo), Some(one[1].id()));
        repo.admit(two[0].open());
        assert_eq!(next_missing(&repo), Some(two[1].id()));
        assert_eq!(repo.missing().count(), 2);
    }
    // Through a parent that is in quarantine itself.
    let mut repo = new_repo();
    admit_all(&mut repo, &[&b, &y, &c]);
    assert_eq!(next_missing(&repo), Some(a.id()));
    let missing: BTreeSet<_> = repo.missing().collect();
    assert_eq!(missing, BTreeSet::from([a.id(), x.id()]));
}

/// Two transitions out of epoch 0, each naming a commit the other does not.
/// Returned as (shared, [(own commit, transition, child); 2]), winner first.
fn rivals() -> (Sealed, [[Sealed; 3]; 2]) {
    let mut base = new_repo();
    let a = write(&mut base, 0, b"a");
    let mut sides = [1u8, 2].map(|n| {
        let mut repo = new_repo();
        admit_all(&mut repo, &[&a]);
        [
            write(&mut repo, n, &[n]),
            rotate(&mut repo, &[n]),
            write(&mut repo, n, &[n, n]),
        ]
    });
    sides.sort_by_key(|side| side[1].open().commit().unwrap().content_id());
    (a, sides)
}

#[test]
fn writes_below_a_losing_transition_are_reported() {
    let (a, [win, lose]) = rivals();
    let mut repo = new_repo();
    admit_all(&mut repo, &[&a, &lose[0], &lose[1], &lose[2]]);
    assert_eq!(repo.admit(win[0].open()).status, Status::Superseded);
    // It counts after all, so it is asked for again.
    assert_eq!(repo.admit(win[1].open()).status, Status::Quarantined);
    assert_eq!(next_missing(&repo), Some(win[0].id()));
    let report = repo.admit(win[0].open());
    let lost = sorted(lose.iter().map(Sealed::id).collect());
    assert_eq!(sorted(report.superseded), lost);
    assert_eq!(
        sorted(report.accepted),
        sorted(vec![win[0].id(), win[1].id()])
    );
    assert_eq!(repo.payloads(&lose[2].id()).unwrap().len(), 1);
}

/// Also a whole chain of commits that were late for the loser, in either order.
#[test]
fn late_commits_can_count_after_all() {
    let mut base = new_repo();
    let a = write(&mut base, 0, b"a");
    let mut sides = [1u8, 2].map(|n| {
        let mut repo = new_repo();
        admit_all(&mut repo, &[&a]);
        let writes = [0, 1, 2].map(|i| write(&mut repo, n, &[n, i]));
        let t = rotate(&mut repo, &[n]);
        (t, writes, repo.label())
    });
    sides.sort_by_key(|(t, ..)| t.open().commit().unwrap().content_id());
    let [(win, writes, label), (lose, before, _)] = &sides;
    for reverse in [false, true] {
        let mut repo = new_repo();
        admit_all(&mut repo, &[&a, &before[0], &before[1], &before[2], lose]);
        let mut late: Vec<&Sealed> = writes.iter().collect();
        if reverse {
            late.reverse();
        }
        admit_all(&mut repo, &late);
        for c in &late {
            assert_eq!(repo.admit(c.open()).status, Status::Superseded);
        }
        repo.admit(win.open());
        while let Some(id) = next_missing(&repo) {
            let c = writes.iter().find(|c| c.id() == id).unwrap();
            repo.admit(c.open());
        }
        assert_eq!(&repo.label(), label);
    }
}

/// What lies below a losing transition does not compete, however small its
/// digest: only instances are compared, not epoch numbers.
#[test]
fn transitions_compete_only_below_the_same_transition() {
    let digest = |c: &Sealed| c.open().commit().unwrap().content_id();
    let (a, [win, lose]) = rivals();
    let mut winning = new_repo();
    admit_all(&mut winning, &[&a, &win[0], &win[1]]);
    let next = rotate(&mut winning, &[0]);
    let mut losing = new_repo();
    admit_all(&mut losing, &[&a, &lose[0], &lose[1]]);
    // Vary the topic until the losing side's second transition is the smaller.
    let smaller = (0..=255u8)
        .map(|n| {
            let policy = HistoryPolicy::ForwardOnly;
            let mut topic = TopicId([0; 32]);
            topic.0[0] = n;
            let k = k_read(losing.authority().epoch.next());
            let t = losing.draft_transition(&admin(), topic, &k, vec![], policy);
            Sealed::new(&t.unwrap(), &admin())
        })
        .find(|c| digest(c) < digest(&next));
    let Some(smaller) = smaller else { return };
    losing.admit(smaller.open());
    for repo in [&mut winning, &mut losing] {
        admit_all(
            repo,
            &[&a, &lose[0], &lose[1], &smaller, &win[0], &win[1], &next],
        );
        repo.admit(win[0].open());
        assert_eq!(repo.heads(), [next.id()]);
        assert_eq!(repo.label().epoch, Epoch(2));
    }
}

#[test]
fn competing_transitions_settle_the_same_way_in_any_order() {
    let (a, [win, lose]) = rivals();
    let all: Vec<&Sealed> = [&a].into_iter().chain(&win).chain(&lose).collect();
    let mut expected = new_repo();
    admit_all(&mut expected, &[&a, &win[0], &win[1], &win[2]]);
    for turn in 0..all.len() {
        for reverse in [false, true] {
            let mut order = all.clone();
            order.rotate_left(turn);
            if reverse {
                order.reverse();
            }
            let mut repo = new_repo();
            // A commit by someone the first transition removed is not held, and has to
            // be offered again.
            for _ in 0..2 {
                admit_all(&mut repo, &order);
                // The winner may need a commit that was too late for the loser.
                while let Some(id) = next_missing(&repo) {
                    repo.admit(all.iter().find(|c| c.id() == id).unwrap().open());
                }
            }
            assert_eq!(repo.label(), expected.label());
            assert_eq!(log(&repo), log(&expected));
            assert_eq!(
                repo.conflicting_transitions(),
                &BTreeSet::from([lose[1].id()])
            );
            assert_eq!(repo.rebuild_required(), None);
        }
    }
}

// ----- replay ------------------------------------------------------------------------

#[test]
fn refused_payloads_are_skipped_and_reported() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let bad = write(&mut repo, 0, b"!bad");
    write(&mut repo, 0, b"b");
    let m = materialize::<Log>(&repo);
    assert_eq!(m.state().0, [b"a".to_vec(), b"b".to_vec()]);
    assert_eq!(m.skipped(), [(bad.id(), Skipped::Refused("refused"))]);
    assert_eq!(m.label(), Some(&repo.label()));
}

/// Counts what replay does.
#[derive(Default)]
struct Counting {
    restored: usize,
    applied: usize,
}

impl Apply for Counting {
    type Error = ();
    fn restore(&mut self, _: Option<&Snapshot>) -> Result<(), ()> {
        self.restored += 1;
        Ok(())
    }
    fn apply(&mut self, _: &ReplayCommit<'_>) -> Result<(), ()> {
        self.applied += 1;
        Ok(())
    }
    fn save(&self, _: &FrontierLabel) -> Result<Vec<u8>, ()> {
        Ok(vec![])
    }
}

#[test]
fn an_update_applies_only_what_is_new() {
    let mut repo = new_repo();
    let mut m = Materialized::new(Counting::default());
    for i in 0..10 {
        write(&mut repo, 0, &[i]);
        m.update(&repo).unwrap();
        m.update(&repo).unwrap();
    }
    rotate(&mut repo, &[0]);
    m.update(&repo).unwrap();
    let snapshot = m.snapshot(&repo).unwrap().unwrap();
    write(&mut repo, 0, b"z");
    m.update(&repo).unwrap();
    // Pruning below the state does not start it over either.
    repo.prune(&snapshot).unwrap();
    m.update(&repo).unwrap();
    write(&mut repo, 0, b"zz");
    m.update(&repo).unwrap();
    assert_eq!((m.state().restored, m.state().applied), (1, 13));
}

#[test]
fn a_state_moves_between_repos_correctly() {
    let mut one = new_repo();
    write(&mut one, 0, b"a");
    let mut two = new_repo();
    write(&mut two, 0, b"b");
    let mut m = materialize::<Log>(&one);
    m.update(&two).unwrap();
    assert_eq!(m.state().0, [b"b".to_vec()]);
    assert!(m.snapshot(&one).is_err(), "not a frontier of that repo");
}

/// Everything the state applied lies below the base, but not the other way round.
#[test]
fn a_state_behind_the_base_starts_over_from_the_snapshot() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let mut m = materialize::<Set>(&repo);
    write(&mut repo, 0, b"b");
    let (authority, base) = (repo.authority().clone(), snapshot(&repo));
    let back = Repo::restore(trust(), authority, base, RepoLimits::default()).unwrap();
    m.update(&back).unwrap();
    assert_eq!(m.state(), &set(&repo));
}

/// The base of the new repo was applied here, but on top of a base that the new repo does
/// not contain.
#[test]
fn a_state_with_an_older_base_of_its_own_starts_over() {
    let mut mine = new_repo();
    let x = write(&mut mine, 1, b"x");
    let draft = new_repo().draft(vec![b"f".to_vec()]).unwrap();
    let f = Sealed::new(&draft, &publisher(0));
    mine.prune(&snapshot(&mine)).unwrap();
    let mut m = materialize::<Set>(&mine);
    mine.admit(f.open());
    m.update(&mine).unwrap();

    let mut other = new_repo();
    other.admit(f.open());
    let base = snapshot(&other);
    let t = rotate(&mut other, &[0]);
    let mut next = Repo::restore(trust(), first_epoch(), base, RepoLimits::default()).unwrap();
    m.update(&next).unwrap();
    assert_eq!(m.state(), &set(&next));
    // The transition does not count `x`.
    admit_all(&mut next, &[&t, &x]);
    m.update(&next).unwrap();
    assert_eq!(m.state(), &set(&next));
    assert_eq!(m.state().0 .0, [b"f".to_vec()]);
}

/// The same in a later epoch: a base is only older than the new one if its epoch is.
#[test]
fn a_base_of_the_same_epoch_is_not_taken_for_an_older_one() {
    let mut mine = new_repo();
    let t = rotate(&mut mine, &[0, 1]);
    write(&mut mine, 1, b"x");
    mine.prune(&snapshot(&mine)).unwrap();
    let mut m = materialize::<Set>(&mine);

    let mut other = new_repo();
    admit_all(&mut other, &[&t]);
    let f = write(&mut other, 0, b"f");
    mine.admit(f.open());
    m.update(&mine).unwrap();
    m.update(&restart(&other, RepoLimits::default())).unwrap();
    assert_eq!(m.state(), &set(&other));
}

/// The same after a rebuild: the new history has no base, and the old one is not a
/// part of it.
#[test]
fn a_state_with_a_base_starts_over_without_one() {
    let mut repo = new_repo();
    let a = write(&mut repo, 0, b"a");
    let mut admin_side = new_repo();
    admit_all(&mut admin_side, &[&a]);
    let t = rotate(&mut admin_side, &[0]);
    let unseen = write(&mut repo, 1, b"unseen by the admin");
    let mut m = materialize::<Set>(&repo);
    repo.prune(&snapshot(&repo)).unwrap();
    m.update(&repo).unwrap();
    repo.admit(t.open());
    assert_eq!(repo.rebuild_required(), Some(t.id()));

    let mut fresh = new_repo();
    admit_all(&mut fresh, &[&a, &t, &unseen]);
    m.update(&fresh).unwrap();
    assert_eq!(m.label(), Some(&fresh.label()));
    assert_eq!(m.state().0 .0, [b"a".to_vec()]);
}

// ----- snapshots and pruning --------------------------------------------------------------

/// What a replica has after a restart from a snapshot it took.
fn restart(repo: &Repo, limits: RepoLimits) -> Repo {
    let s = Snapshot::decode(&snapshot(repo).encode()).unwrap();
    Repo::restore(trust(), repo.authority().clone(), s, limits).unwrap()
}

fn snapshot(repo: &Repo) -> Snapshot {
    materialize::<Set>(repo).snapshot(repo).unwrap().unwrap()
}

fn set(repo: &Repo) -> Set {
    materialize::<Set>(repo).state().clone()
}

/// After one restart, and after two.
fn restarts(repo: &Repo) -> [Repo; 2] {
    let once = restart(repo, RepoLimits::default());
    let twice = restart(&once, RepoLimits::default());
    [once, twice]
}

#[test]
fn snapshot_encoding_round_trips_and_rejects_everything_else() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    write(&mut repo, 0, b"b");
    let s = snapshot(&repo);
    assert_eq!(s.label(), &repo.label());
    assert_eq!(s.state(), b"a\nb");
    let bytes = s.encode();
    assert_eq!(Snapshot::decode(&bytes).unwrap(), s);

    for cut in 0..bytes.len() {
        assert!(Snapshot::decode(&bytes[..cut]).is_err());
    }
    assert!(Snapshot::decode(&[&bytes[..], &[0]].concat()).is_err());

    // The covered list: two 72-byte entries, ascending. Swap them; drop part of
    // one; give a commit clock 0; unlink the frontier.
    let at = bytes.windows(2).position(|w| w == [0x58, 144]).unwrap() + 2;
    let mut swapped = bytes.clone();
    swapped[at..at + 144].rotate_left(72);
    assert!(matches!(
        Snapshot::decode(&swapped),
        Err(Error::NonCanonical(_))
    ));
    let mut zero = bytes.clone();
    zero[at + 64..at + 72].fill(0);
    assert!(Snapshot::decode(&zero).is_err());
    let mut unlinked = bytes.clone();
    for entry in 0..2 {
        unlinked[at + 72 * entry + 32] ^= 1;
    }
    assert!(Snapshot::decode(&unlinked).is_err());
    let mut short = bytes.clone();
    short.remove(at + 143);
    short[at - 1] = 143;
    assert!(matches!(Snapshot::decode(&short), Err(Error::Malformed(_))));
}

/// The content of a snapshot, put together from the rules in the spec.
#[test]
fn a_snapshot_lists_the_transitions_before_it() {
    let topic_digest = |topic: TopicId| {
        let label = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 epoch-topic v0";
        Sha256::digest([&label[..], &topic.0].concat())
    };
    let mut repo = new_repo();
    let mut closed = Vec::new();
    let mut root = None;
    for epoch in 0..3u64 {
        write(&mut repo, 0, &[b'a' + epoch as u8]);
        let topic = topic_digest(repo.authority().topic);
        let t = rotate(&mut repo, &[0]);
        let content = t.open().commit().unwrap().content_id();
        closed.extend([&epoch.to_be_bytes()[..], &topic, &content.0].concat());
        root = Some([t.id().0, content.0].concat());
    }
    let last = write(&mut repo, 0, b"d");
    let content = last.open().commit().unwrap().content_id();
    let mut covered = [
        [&root.unwrap()[..], &6u64.to_be_bytes()].concat(),
        [&last.id().0[..], &content.0, &7u64.to_be_bytes()].concat(),
    ];
    covered.sort();
    let expected = enc_map(vec![
        (1, enc_uint(0)),
        (2, enc_bytes(&REPO.0)),
        (3, enc_bytes(&BRANCH.0)),
        (4, enc_uint(3)),
        (5, enc_bytes(&content.0)),
        (6, enc_bytes(&covered.concat())),
        (7, enc_bytes(b"a\nb\nc\nd")),
        (8, enc_bytes(&closed)),
    ]);
    let s = snapshot(&repo);
    assert_eq!(s.encode(), expected);
    // Neither pruning nor a restart changes it.
    for repo in restarts(&repo) {
        assert_eq!(snapshot(&repo), s);
    }

    // The one a transition carries covers nothing and stops one epoch earlier.
    let m = materialize::<Set>(&repo);
    let expected = enc_map(vec![
        (1, enc_uint(0)),
        (2, enc_bytes(&REPO.0)),
        (3, enc_bytes(&BRANCH.0)),
        (4, enc_uint(4)),
        (5, enc_bytes(&content.0)),
        (6, enc_bytes(&[])),
        (7, enc_bytes(b"a\nb\nc\nd")),
        (8, enc_bytes(&closed)),
    ]);
    let carried = m.transition_snapshot(&repo).unwrap().unwrap();
    assert_eq!(carried.encode(), expected);
    write(&mut repo, 0, b"e");
    assert!(
        m.transition_snapshot(&repo).is_err(),
        "not current any more"
    );
}

/// Also for the snapshot that a transition carries, whoever checks it.
#[test]
fn a_transitions_snapshot_lists_the_epochs_before_the_one_it_closes() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    rotate(&mut repo, &[0]);
    let good = materialize::<Set>(&repo).transition_snapshot(&repo);
    let good = good.unwrap().unwrap();
    let bytes = good.encode();
    let entry = &bytes[bytes.len() - 72..];
    let second = [&1u64.to_be_bytes()[..], &entry[8..]].concat();
    let with = |bytes: &[u8], old: usize, closed: &[u8]| {
        let head = &bytes[..bytes.len() - 2 - old];
        Snapshot::decode(&[head, &enc_bytes(closed)].concat()).unwrap()
    };
    assert_eq!(with(&bytes, 72, entry), good);
    // It cannot cover commits either.
    let mut later = new_repo();
    rotate(&mut later, &[0]);
    rotate(&mut later, &[0]);
    let covering = with(&snapshot(&later).encode(), 144, entry);
    let (none, two) = (
        with(&bytes, 72, &[]),
        with(&bytes, 72, &[entry, &second].concat()),
    );
    for (s, ok) in [(none, false), (two, false), (covering, false), (good, true)] {
        let draft = CommitDraft {
            snapshot: Some(s.clone()),
            ..rotation(&repo, &[0])
        };
        let t = Sealed::new(&draft, &admin());
        let object = t.sealed.snapshot.as_ref().unwrap();
        let opened = t
            .open()
            .open_snapshot(&k_read(Epoch(2)), object, ObjectLimits::default());
        assert_eq!(opened.is_ok(), ok);
        let joined = Repo::join_transition(trust(), &t.open(), s, RepoLimits::default());
        assert_eq!(joined.is_ok(), ok);
        // Whoever joins knows what the others know, and takes the same snapshots.
        if let Ok(joined) = joined {
            repo.admit(t.open());
            assert_eq!(snapshot(&joined), snapshot(&repo));
        }
    }
}

/// A snapshot in epoch 2 with other epochs before it.
#[test]
fn the_closed_epochs_have_to_lead_to_the_snapshot() {
    let mut repo = new_repo();
    rotate(&mut repo, &[0]);
    rotate(&mut repo, &[0]);
    let write = write(&mut repo, 0, b"a");
    let bytes = snapshot(&repo).encode();
    let (head, closed) = bytes.split_at(bytes.len() - 144);
    let entry = |epoch: u64| [&epoch.to_be_bytes()[..], &closed[8..72]].concat();
    let with = |epochs: &[u64]| {
        let closed: Vec<u8> = epochs.iter().flat_map(|e| entry(*e)).collect();
        // Without the head of the byte string: 0x58 and one octet of length.
        Snapshot::decode(&[&head[..head.len() - 2], &enc_bytes(&closed)].concat())
    };
    assert!(with(&[0, 1]).is_ok());
    // An admin can skip a number.
    assert!(with(&[0]).is_ok());
    for bad in [&[][..], &[1], &[0, 2], &[0, 1, 2]] {
        assert!(matches!(with(bad), Err(Error::Schema(_))), "{bad:?}");
    }
    for bad in [[0, 0], [1, 0]] {
        assert!(matches!(with(&bad), Err(Error::NonCanonical(_))));
    }
    let short = [&head[..head.len() - 1], &[143], &closed[..143]].concat();
    assert!(matches!(Snapshot::decode(&short), Err(Error::Malformed(_))));
    let mut without = head[..head.len() - 3].to_vec();
    without[0] -= 1;
    assert!(matches!(Snapshot::decode(&without), Err(Error::Schema(_))));

    // One that follows another transition is not of this history.
    let mut lying = bytes.clone();
    *lying.last_mut().unwrap() ^= 1;
    let lying = Snapshot::decode(&lying).unwrap();
    assert!(matches!(repo.prune(&lying), Err(Error::Integrity(_))));
    assert_eq!(repo.payloads(&write.id()).unwrap(), [b"a".to_vec()]);
}

#[test]
fn pruning_keeps_state_label_and_late_children() {
    let mut full = new_repo();
    let a = write(&mut full, 0, b"a");
    let b = write(&mut full, 0, b"b");
    // Concurrent with b, and only delivered after b is pruned.
    let mut other = new_repo();
    admit_all(&mut other, &[&a]);
    let fork = write(&mut other, 1, b"fork");

    let mut pruned = new_repo();
    admit_all(&mut pruned, &[&a, &b]);
    let s = snapshot(&pruned);
    pruned.prune(&s).unwrap();
    assert!(pruned.is_empty());
    assert_eq!(pruned.payloads(&a.id()), None);
    assert_eq!((pruned.label(), set(&pruned)), (full.label(), set(&full)));
    assert_eq!(pruned.heads(), full.heads());
    assert_eq!(pruned.admit(a.open()).status, Status::Duplicate);
    assert_eq!(pruned.admit(b.reseal().open()).status, Status::Duplicate);

    for repo in [&mut full, &mut pruned] {
        assert_eq!(repo.admit(fork.open()).status, Status::Accepted);
    }
    let c = write(&mut pruned, 0, b"c");
    assert_eq!(full.admit(c.open()).status, Status::Accepted);
    assert_eq!(set(&pruned), set(&full));
    assert_eq!(pruned.label(), full.label());
    let s = snapshot(&pruned);
    assert_eq!(s, snapshot(&full), "a snapshot does not depend on pruning");
    pruned.prune(&s).unwrap();
    assert_eq!(set(&pruned), set(&full));
}

#[test]
fn only_a_covering_snapshot_prunes() {
    let mut repo = new_repo();
    let a = write(&mut repo, 0, b"a");
    let before = materialize::<Set>(&repo);
    let old = before.snapshot(&repo).unwrap().unwrap();
    write(&mut repo, 0, b"b");
    let new = snapshot(&repo);

    let mut behind = new_repo();
    admit_all(&mut behind, &[&a]);
    assert!(behind.prune(&new).is_err(), "frontier is unknown here");
    assert!(
        materialize::<Set>(&new_repo())
            .snapshot(&new_repo())
            .is_err(),
        "nothing to cover"
    );
    assert!(
        Materialized::new(Set::default()).snapshot(&repo).is_err(),
        "no state yet"
    );

    // A snapshot that misstates what it covers.
    let mut bytes = new.encode();
    let at = bytes.windows(2).position(|w| w == [0x58, 144]).unwrap() + 2;
    let a_entry = (0..2)
        .find(|e| bytes[at + 72 * e..][..32] == a.id().0)
        .unwrap();
    bytes[at + 72 * a_entry + 71] = 7;
    let lying = Snapshot::decode(&bytes).unwrap();
    assert!(matches!(repo.prune(&lying), Err(Error::Integrity(_))));
    assert_eq!(repo.len(), 2);

    repo.prune(&new).unwrap();
    assert!(repo.prune(&old).is_err(), "older than the base");
    assert!(before.snapshot(&repo).is_err(), "older than the base");
    repo.prune(&new).unwrap();

    // One that does not count (any more).
    let mut stale = new_repo();
    write(&mut stale, 0, b"x");
    let mut elsewhere = new_repo();
    let t = rotate(&mut elsewhere, &[0]);
    let s = snapshot(&stale);
    stale.admit(t.open());
    assert!(stale.prune(&s).is_err());
}

#[test]
fn a_restart_continues_from_its_own_snapshot() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    rotate(&mut repo, &[0, 1]);
    let b = write(&mut repo, 0, b"b");
    let s = Snapshot::decode(&snapshot(&repo).encode()).unwrap();
    let c = write(&mut repo, 1, b"c");

    let restore = |authority| Repo::restore(trust(), authority, s.clone(), RepoLimits::default());
    assert!(restore(first_epoch()).is_err(), "wrong epoch");
    let mut back = restore(repo.authority().clone()).unwrap();
    assert_eq!(back.admit(b.open()).status, Status::Duplicate);
    assert_eq!(back.admit(c.open()).status, Status::Accepted);
    assert_eq!((back.label(), set(&back)), (repo.label(), set(&repo)));
}

#[test]
fn a_newcomer_joins_at_a_transition_or_a_published_snapshot() {
    let mut old = new_repo();
    let a = write(&mut old, 0, b"a");
    let m = materialize::<Set>(&old);
    let k = k_read(Epoch(1));
    let policy = HistoryPolicy::HistoryRekeyed;
    let mut draft = old
        .draft_transition(&admin(), topic(1), &k, keys(&[1]), policy)
        .unwrap();
    draft.snapshot = Some(m.transition_snapshot(&old).unwrap().unwrap());
    let t = Sealed::new(&draft, &admin());
    old.admit(t.open());
    let b = write(&mut old, 1, b"b");

    let limits = ObjectLimits::default();
    let snapshot_of = |c: &Sealed| {
        c.open()
            .open_snapshot(&k, c.sealed.snapshot.as_ref().unwrap(), limits)
    };
    let s = snapshot_of(&t).unwrap();
    let len = s.encode().len();
    let mut inbox = Inbox::new(REPO, BRANCH, 1 << 30);
    inbox.add_read_secret(Epoch(1), k_read(Epoch(1)));
    let object = t.sealed.snapshot.as_ref().unwrap();
    let missing = [
        Missing::Object(ObjectRoot(object.merkle_root().unwrap())),
        Missing::Block(object.blocks[1].block_id),
    ];
    for (block, missing) in object.blocks.iter().zip(missing) {
        assert_eq!(
            inbox.snapshot(&t.open(), limits).unwrap(),
            Err(vec![missing])
        );
        inbox.add_block(&block.encode()).unwrap();
    }
    let wrong = t.open().open_snapshot(&k_read(Epoch(7)), object, limits);
    assert!(matches!(wrong, Err(Error::Integrity(_))));
    let (sealed_snapshot, read) = inbox.snapshot(&t.open(), limits).unwrap().unwrap();
    assert_eq!(read, s);
    for (max_plaintext_len, allowed) in [(len, true), (len - 1, false), (len - 2, false)] {
        let limits = ObjectLimits {
            max_plaintext_len,
            ..limits
        };
        assert_eq!(inbox.snapshot(&t.open(), limits).is_ok(), allowed);
        let opened = t.open().open_snapshot(&k, object, limits);
        assert_eq!(opened.is_ok(), allowed);
    }
    // What is handed out can be stored and opened again: the exact signed blocks.
    let digests = |o: &SealedObject| -> Vec<_> { o.blocks.iter().map(|b| b.digest()).collect() };
    assert_eq!(digests(&sealed_snapshot), digests(object));
    assert_eq!(
        t.open()
            .open_snapshot(&k, &sealed_snapshot, limits)
            .unwrap(),
        s
    );
    let join = |t: &Sealed, s| Repo::join_transition(trust(), &t.open(), s, RepoLimits::default());
    assert!(join(&b, s.clone()).is_err(), "not a transition");
    let other = BranchTrust {
        admin: publisher(0).public(),
        ..trust()
    };
    assert!(Repo::join_transition(other, &t.open(), s.clone(), RepoLimits::default()).is_err());
    let mut new = join(&t, s).unwrap();
    assert_eq!(new.authority(), old.authority());
    assert_eq!(new.admit(t.open()).status, Status::Duplicate);
    let report = new.admit(a.open());
    assert_eq!(report.status, Status::BeforeBase, "its epoch is closed");
    assert_eq!(
        (report.before_base, report.superseded),
        (vec![a.id()], vec![])
    );
    assert_eq!(new.admit(b.open()).status, Status::Accepted);
    assert_eq!((new.label(), set(&new)), (old.label(), set(&old)));

    // An ordinary commit that publishes a snapshot of its parents.
    let mut draft = old.draft(vec![b"c".to_vec()]).unwrap();
    draft.snapshot = Some(snapshot(&old));
    let c = Sealed::new(&draft, &publisher(1));
    old.admit(c.open());
    let s = snapshot_of(&c).unwrap();
    let join = |authority, commit: &Sealed| {
        let limits = RepoLimits::default();
        Repo::join_snapshot(trust(), authority, commit.open(), s.clone(), limits)
    };
    let newest = join(old.authority().clone(), &c).unwrap();
    assert_eq!((newest.label(), set(&newest)), (old.label(), set(&old)));
    // The commit it started from has to count, also in hindsight.
    let mut other = new_repo();
    admit_all(&mut other, &[&a, &t, &b]);
    let without = rotate(&mut other, &[1]);
    let mut joined = join(old.authority().clone(), &c).unwrap();
    assert_eq!(joined.admit(without.open()).status, Status::Accepted);
    assert_eq!(joined.label(), other.label(), "b counts, c does not");
    let s2 = snapshot(&joined);
    assert_eq!(s2.label(), &other.label());

    let nobody = EpochAuthority {
        publishers: BTreeSet::new(),
        ..old.authority().clone()
    };
    assert!(join(nobody, &c).is_err());

    // A snapshot of something else than the commit's parents.
    draft.snapshot = Some(snapshot(&old));
    assert!(snapshot_of(&Sealed::new(&draft, &publisher(1))).is_err());
    // An object the commit does not name.
    assert!(c
        .open()
        .open_snapshot(&k, t.sealed.snapshot.as_ref().unwrap(), limits)
        .is_err());
}

#[test]
fn a_transition_that_drops_pruned_commits_needs_a_rebuild() {
    let mut repo = new_repo();
    let a = write(&mut repo, 0, b"a");
    let mut admin_side = new_repo();
    admit_all(&mut admin_side, &[&a]);
    let t = rotate(&mut admin_side, &[0]);
    let c = write(&mut admin_side, 0, b"c");

    write(&mut repo, 1, b"unseen by the admin");
    repo.prune(&snapshot(&repo)).unwrap();
    let before = (repo.label(), set(&repo));
    assert_eq!(repo.admit(t.open()).status, Status::Superseded);
    assert_eq!(repo.rebuild_required(), Some(t.id()));
    repo.admit(c.open());
    assert_eq!((repo.label(), set(&repo)), before, "never silently merged");
}

#[test]
fn a_transition_below_the_base_is_reported() {
    let (a, [win, lose]) = rivals();
    // The loser arrives after the winner was pruned: nothing to do but report.
    let mut repo = new_repo();
    admit_all(&mut repo, &[&a, &win[0], &win[1], &win[2]]);
    repo.prune(&snapshot(&repo)).unwrap();
    assert_eq!(repo.admit(lose[1].open()).status, Status::Superseded);
    assert_eq!(
        repo.conflicting_transitions(),
        &BTreeSet::from([lose[1].id()])
    );
    assert_eq!(repo.rebuild_required(), None);
    // The other way round this replica is on the wrong side.
    let mut repo = new_repo();
    admit_all(&mut repo, &[&a, &lose[0], &lose[1], &lose[2]]);
    repo.prune(&snapshot(&repo)).unwrap();
    repo.admit(win[1].open());
    assert_eq!(repo.rebuild_required(), Some(win[1].id()));
}

/// A replica on the losing side finds out, also after a restart and however many
/// epochs have passed since.
#[test]
fn a_late_winner_is_recognized_across_restarts_and_epochs() {
    let (a, [win, lose]) = rivals();
    let mut repo = new_repo();
    admit_all(&mut repo, &[&a, &lose[0], &lose[1], &lose[2]]);
    for epoch in 1..4 {
        assert_eq!(repo.label().epoch, Epoch(epoch));
        for mut repo in restarts(&repo) {
            assert_eq!(repo.rebuild_required(), None);
            // The loser itself is no news.
            assert_ne!(repo.admit(lose[1].open()).status, Status::Superseded);
            assert!(repo.conflicting_transitions().is_empty());
            let report = repo.admit(win[1].open());
            assert_eq!(report.superseded, [win[1].id()]);
            assert_eq!(repo.rebuild_required(), Some(win[1].id()));
            assert!(repo.draft(vec![]).is_err());
        }
        rotate(&mut repo, &[0]);
        repo.prune(&snapshot(&repo)).unwrap();
    }
}

/// And one on the winning side is left alone, whatever is offered to it.
#[test]
fn a_late_loser_or_its_descendant_asks_for_no_rebuild() {
    let (a, [win, lose]) = rivals();
    let mut losing = new_repo();
    admit_all(&mut losing, &[&a, &lose[0], &lose[1]]);
    let mut repo = new_repo();
    admit_all(&mut repo, &[&a, &win[0], &win[1]]);
    let rotations = |repo: &Repo, n| -> Vec<Sealed> {
        let new = || Sealed::new(&rotation(repo, &[0]), &admin());
        std::iter::repeat_with(new).take(n).collect()
    };
    let content = |c: &Sealed| c.open().commit().unwrap().content_id();
    // The largest of a few, so that some of the others are smaller.
    let next = rotations(&repo, 8).into_iter().max_by_key(content).unwrap();
    assert_eq!(repo.admit(next.open()).status, Status::Accepted);
    let below = rotations(&losing, 32);
    assert!(below.iter().any(|c| content(c) < content(&next)));
    for mut repo in restarts(&repo) {
        for c in &below {
            assert_eq!(repo.admit(c.open()).status, Status::BeforeBase);
        }
        assert!(repo.conflicting_transitions().is_empty());
        for c in [&win[1], &win[0], &a] {
            let report = repo.admit(c.open());
            assert_eq!(report.status, Status::BeforeBase);
            assert_eq!(
                (report.before_base, report.superseded),
                (vec![c.id()], vec![])
            );
            assert_eq!(
                repo.admit(c.open()).status,
                Status::BeforeBase,
                "remembered"
            );
        }
        // What builds on one is in the base's epoch, but does not count.
        let draft = CommitDraft {
            parents: vec![below[0].id()],
            ..repo.draft(vec![]).unwrap()
        };
        let child = Sealed::new(&draft, &publisher(0));
        assert_eq!(repo.admit(child.open()).status, Status::Superseded);

        assert_eq!(repo.admit(lose[1].open()).status, Status::Superseded);
        let conflicts = BTreeSet::from([lose[1].id()]);
        assert_eq!(repo.conflicting_transitions(), &conflicts);
        assert_eq!(repo.rebuild_required(), None);
        assert!(repo.draft(vec![]).is_ok());
    }
}

/// Whatever comes first, the rebuild is for the transition that all others follow.
#[test]
fn the_smallest_of_several_late_winners_is_named() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let content = |c: &Sealed| c.open().commit().unwrap().content_id();
    let rotations = |repo: &Repo| -> Vec<Sealed> {
        let new = || Sealed::new(&rotation(repo, &[0]), &admin());
        let mut all: Vec<Sealed> = std::iter::repeat_with(new).take(6).collect();
        all.sort_by_key(content);
        all
    };
    let mut late = rotations(&repo);
    repo.admit(late.pop().unwrap().open());
    for reverse in [false, true] {
        let mut repo = restart(&repo, RepoLimits::default());
        let mut order: Vec<&Sealed> = late.iter().collect();
        if reverse {
            order.reverse();
        }
        admit_all(&mut repo, &order);
        assert_eq!(repo.rebuild_required(), Some(late[0].id()));
        let ids: BTreeSet<CommitId> = late.iter().map(Sealed::id).collect();
        assert_eq!(repo.conflicting_transitions(), &ids);

        // One into the next epoch competes with none of them.
        let mut other = restart(&repo, RepoLimits::default());
        let next = rotations(&other).pop().unwrap();
        for repo in [&mut other, &mut repo] {
            assert_eq!(repo.admit(next.open()).status, Status::Accepted);
        }
        assert_eq!(repo.conflicting_transitions(), &ids);
        assert_eq!(repo.rebuild_required(), Some(late[0].id()));
    }
}

/// The adopted transition loses as soon as a smaller one is there, even if this replica
/// cannot adopt that one.
#[test]
fn an_adopted_transition_can_lose_to_one_that_needs_a_rebuild() {
    let mut repo = new_repo();
    let rotations = |repo: &Repo| -> Vec<Sealed> {
        let new = || Sealed::new(&rotation(repo, &[0]), &admin());
        std::iter::repeat_with(new).take(8).collect()
    };
    let content = |c: &Sealed| c.open().commit().unwrap().content_id();
    // These do not count the write that is pruned next.
    let early = rotations(&repo);
    let small = early.iter().min_by_key(|c| content(c)).unwrap();
    write(&mut repo, 0, b"a");
    let mut repo = restart(&repo, RepoLimits::default());
    let adopted = rotations(&repo).into_iter().max_by_key(content).unwrap();
    assert!(content(small) < content(&adopted));
    assert_eq!(repo.admit(adopted.open()).status, Status::Accepted);
    assert!(repo.conflicting_transitions().is_empty());
    assert_eq!(repo.admit(small.open()).status, Status::Superseded);
    assert_eq!(repo.rebuild_required(), Some(small.id()));
    let lost = BTreeSet::from([adopted.id()]);
    assert_eq!(repo.conflicting_transitions(), &lost);
}

/// Topics should be fresh, but an admin could go back to an old one. The epoch number
/// then says which transition a late one is compared with.
#[test]
fn a_topic_that_returns_does_not_confuse_the_epochs() {
    let mut repo = new_repo();
    let all: Vec<Sealed> = [1, 0, 1, 0]
        .into_iter()
        .map(|n| {
            let k = k_read(repo.authority().epoch.next());
            let policy = HistoryPolicy::ForwardOnly;
            let draft = repo.draft_transition(&admin(), topic(n), &k, keys(&[0]), policy);
            let c = Sealed::new(&draft.unwrap(), &admin());
            assert_eq!(repo.admit(c.open()).status, Status::Accepted);
            c
        })
        .collect();
    let mut repo = restart(&repo, RepoLimits::default());
    for c in &all[..3] {
        assert_eq!(repo.admit(c.open()).status, Status::BeforeBase);
    }
}

/// Anyone who can read a transition can seal it again and again.
#[test]
fn copies_of_a_losing_transition_are_one_conflict() {
    let (a, [win, lose]) = rivals();
    let mut full = new_repo();
    admit_all(&mut full, &[&a, &win[0], &win[1], &lose[0]]);
    let limits = RepoLimits {
        max_remembered: 2,
        ..RepoLimits::default()
    };
    for mut repo in [restart(&full, limits), full] {
        for _ in 0..5 {
            // The write below it counts after all if the transition wins, so it is
            // needed again.
            admit_all(&mut repo, &[&lose[1].reseal(), &lose[0]]);
        }
        assert_eq!(repo.conflicting_transitions().len(), 1);
    }
}

/// The same for one that wins but cannot be adopted: it is no rival of itself.
#[test]
fn a_copy_of_a_late_winner_is_no_conflict() {
    let mut repo = new_repo();
    let t = Sealed::new(&rotation(&repo, &[0]), &admin());
    write(&mut repo, 1, b"not counted by the transition");
    repo.prune(&snapshot(&repo)).unwrap();
    for c in [t.clone(), t.reseal(), t.reseal()] {
        repo.admit(c.open());
        assert_eq!(repo.rebuild_required(), Some(t.id()));
        assert!(repo.conflicting_transitions().is_empty());
    }
}

/// An invalid transition that the admin signed by mistake: only a replica with the full
/// history can tell. The others are asked to start again each time, as documented.
#[test]
fn an_invalid_transition_from_before_the_base_asks_again() {
    let mut full = new_repo();
    write(&mut full, 0, b"a");
    let content = |c: &Sealed| c.open().commit().unwrap().content_id();
    let rotations = |clock: Option<u64>| -> Vec<Sealed> {
        let new = || {
            let mut draft = rotation(&full, &[0]);
            draft.clock = clock.unwrap_or(draft.clock);
            Sealed::new(&draft, &admin())
        };
        std::iter::repeat_with(new).take(6).collect()
    };
    let bad = rotations(Some(9)).into_iter().min_by_key(content).unwrap();
    let good = rotations(None).into_iter().max_by_key(content).unwrap();
    assert!(content(&bad) < content(&good));
    admit_all(&mut full, &[&good]);
    assert_rejects!(&mut full, &bad, Rejection::BadClock);
    assert!(full.draft(vec![]).is_ok());
    for _ in 0..2 {
        let mut next = restart(&full, RepoLimits::default());
        next.admit(bad.open());
        assert_eq!(next.rebuild_required(), Some(bad.id()));
        assert!(next.draft(vec![]).is_err());
    }
}

/// Several transitions that lost for good do not make each other news. Otherwise a
/// replica with little room would judge them, and what builds on them, for ever.
#[test]
fn transitions_that_lost_stay_known() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"a");
    let mut rivals: Vec<Sealed> = (0..3)
        .map(|_| Sealed::new(&rotation(&repo, &[0]), &admin()))
        .collect();
    rivals.sort_by_key(|c| c.open().commit().unwrap().content_id());
    assert_eq!(repo.admit(rivals[0].open()).status, Status::Accepted);
    let mut repo = restart(&repo, RepoLimits::default());
    let below = CommitDraft {
        parents: vec![rivals[1].id()],
        ..repo.draft(vec![]).unwrap()
    };
    let below = Sealed::new(&below, &publisher(0));
    for round in 0..3 {
        for c in [&rivals[1], &below, &rivals[2]] {
            let report = repo.admit(c.open());
            assert_eq!(report.status, Status::Superseded);
            assert_eq!(report.superseded.len(), usize::from(round == 0));
        }
    }
}

/// A transition that wins while it waits for its ancestors is not lost by pruning,
/// whatever arrived first.
#[test]
fn pruning_reports_a_winner_in_quarantine() {
    let mut base = new_repo();
    let a = write(&mut base, 0, b"a");
    let mut sides = [1u8, 2].map(|n| {
        let mut repo = new_repo();
        admit_all(&mut repo, &[&a]);
        let writes = [0, 1, 2].map(|i| write(&mut repo, n, &[n, i]));
        (rotate(&mut repo, &[n]), writes)
    });
    sides.sort_by_key(|(t, _)| t.open().commit().unwrap().content_id());
    let [(win, [first, second, third]), (lose, before)] = &sides;
    for turn in 0..3 {
        for reverse in [false, true] {
            let mut repo = new_repo();
            admit_all(&mut repo, &[&a, &before[0], &before[1], &before[2], lose]);
            // `first` is still on its way.
            let mut held = [win, second, third];
            held.rotate_left(turn);
            if reverse {
                held.reverse();
            }
            admit_all(&mut repo, &held);
            assert_eq!(repo.quarantined(), 3);
            let report = repo.prune(&snapshot(&repo)).unwrap();
            assert_eq!(report.superseded, [win.id()]);
            // In the order they arrived.
            let writes = held.iter().map(|c| c.id()).filter(|id| *id != win.id());
            assert_eq!(report.before_base, writes.collect::<Vec<_>>());
            assert_eq!(repo.rebuild_required(), Some(win.id()));
            assert_eq!(repo.conflicting_transitions(), &BTreeSet::from([win.id()]));
            admit_all(&mut repo, &[first, second, third, win]);
            assert_eq!(repo.heads(), [lose.id()]);
            assert!(repo.draft(vec![]).is_err());
        }
    }
}

/// Of several transitions out of the base's epoch, the ones that cannot be adopted
/// take part, too: whether to rebuild depends on the winner alone.
#[test]
fn a_rebuild_is_needed_exactly_if_the_winner_cannot_be_adopted() {
    let mut full = new_repo();
    let a = write(&mut full, 0, b"a");
    let without: Vec<Sealed> = (0..5)
        .map(|_| Sealed::new(&rotation(&full, &[0]), &admin()))
        .collect();
    write(&mut full, 1, b"unseen by the admin");
    let with: Vec<Sealed> = (0..5)
        .map(|_| Sealed::new(&rotation(&full, &[0]), &admin()))
        .collect();
    let content = |c: &&Sealed| c.open().commit().unwrap().content_id();
    full.prune(&snapshot(&full)).unwrap();
    for turn in [0, 3, 5, 8] {
        let mut order: Vec<&Sealed> = without.iter().chain(&with).collect();
        order.rotate_left(turn);
        for n in 1..=order.len() {
            let mut repo = restart(&full, RepoLimits::default());
            admit_all(&mut repo, &order[..n]);
            let winner = order[..n].iter().min_by_key(|c| content(c)).unwrap();
            if with.iter().any(|c| c.id() == winner.id()) {
                assert_eq!(repo.rebuild_required(), None);
                assert_eq!(repo.heads(), [winner.id()]);
            } else {
                assert_eq!(repo.rebuild_required(), Some(winner.id()));
            }
            let losers = order[..n].iter().map(|c| c.id());
            let losers = losers.filter(|id| *id != winner.id()).collect();
            assert_eq!(repo.conflicting_transitions(), &losers);
        }
    }
    assert_eq!(full.payloads(&a.id()), None);
}

#[test]
fn pruning_settles_quarantined_commits_of_closed_epochs() {
    let mut writer = new_repo();
    let a = write(&mut writer, 0, b"a");
    let mut side = new_repo();
    admit_all(&mut side, &[&a]);
    write(&mut side, 1, b"lost");
    let orphan = write(&mut side, 1, b"orphan");
    rotate(&mut writer, &[0]);
    assert_eq!(writer.admit(orphan.open()).status, Status::Quarantined);
    let report = writer.prune(&snapshot(&writer)).unwrap();
    assert_eq!(report.before_base, vec![orphan.id()]);
    assert_eq!(report.superseded, vec![]);
    assert_eq!((writer.quarantined(), writer.missing().count()), (0, 0));
}

#[test]
fn a_failing_snapshot_leaves_no_label() {
    let mut repo = new_repo();
    write(&mut repo, 0, b"bad");
    let s = materialize::<Log>(&repo).snapshot(&repo).unwrap().unwrap();
    repo.prune(&s).unwrap();
    let mut m = Materialized::new(Log::default());
    assert_eq!(m.update(&repo), Err("bad snapshot"));
    assert_eq!(m.label(), None);
    assert_eq!(
        m.update(&repo),
        Err("bad snapshot"),
        "and it is not trusted later"
    );
}

// ----- generated histories ----------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Op {
    /// `actor` writes on its heads.
    Write(usize),
    /// `actor` fetches a commit and its history.
    Sync(usize, Index),
    /// The admin starts an epoch from `actor`'s point of view.
    Rotate(usize, u8),
    /// A reader re-seals a commit.
    Reseal(Index),
}

fn op() -> impl Strategy<Value = Op> {
    let actor = 0..3usize;
    prop_oneof![
        5 => actor.clone().prop_map(Op::Write),
        6 => (actor.clone(), any::<Index>()).prop_map(|(a, i)| Op::Sync(a, i)),
        1 => (actor, 1..8u8).prop_map(|(a, m)| Op::Rotate(a, m)),
        1 => any::<Index>().prop_map(Op::Reseal),
    ]
}

/// Everything ever published, and the replicas that published it.
struct World {
    all: Vec<Sealed>,
    by_id: HashMap<CommitId, usize>,
    replicas: Vec<Repo>,
}

impl World {
    fn run(ops: &[Op]) -> Self {
        let replicas = (0..3).map(|_| new_repo()).collect();
        let mut w = World {
            all: vec![],
            by_id: HashMap::new(),
            replicas,
        };
        for op in ops {
            match op {
                Op::Write(actor) => {
                    let repo = &mut w.replicas[*actor];
                    let key = publisher(*actor as u8);
                    if repo
                        .authority()
                        .publishers
                        .contains(&key.public().to_bytes())
                    {
                        // Never the line feed that separates payloads in a snapshot.
                        let n = w.all.len() as u8 | 0x80;
                        // Some payloads are refused by the state.
                        let payload = if n % 7 == 3 {
                            vec![b'!', n]
                        } else {
                            vec![b'p', n]
                        };
                        let c = write(repo, *actor as u8, &payload);
                        w.publish(c);
                    }
                }
                Op::Rotate(actor, mask) => {
                    let repo = &mut w.replicas[*actor];
                    if repo.authority().epoch < Epoch(4) {
                        let set: Vec<u8> = (0..3).filter(|n| mask & (1 << n) != 0).collect();
                        let c = Sealed::new(&rotation(repo, &set), &admin());
                        repo.admit(c.open());
                        w.publish(c);
                    }
                }
                Op::Sync(actor, index) if !w.all.is_empty() => {
                    let c = w.all[index.index(w.all.len())].clone();
                    w.replicas[*actor].admit(c.open());
                    w.fetch(*actor);
                }
                Op::Reseal(index) if !w.all.is_empty() => {
                    let c = w.all[index.index(w.all.len())].reseal();
                    w.publish(c);
                }
                _ => {}
            }
        }
        w
    }

    fn publish(&mut self, c: Sealed) {
        self.by_id.insert(c.id(), self.all.len());
        self.all.push(c);
    }

    fn fetch(&mut self, actor: usize) {
        repair(&mut self.replicas[actor], &self.all, &self.by_id);
    }

    /// Which signed commits count, straight from the rules and without any
    /// notion of arrival. Every generated commit is valid.
    fn oracle(&self) -> Oracle {
        struct C {
            parents: BTreeSet<ContentId>,
            closes: Option<Epoch>,
            key: (u64, ContentId),
            payload: Option<Vec<u8>>,
        }
        let opened: Vec<OpenedCommit> = self.all.iter().map(Sealed::open).collect();
        let content: HashMap<CommitId, ContentId> = opened
            .iter()
            .map(|o| (o.id(), o.commit().unwrap().content_id()))
            .collect();
        let mut commits: BTreeMap<ContentId, C> = BTreeMap::new();
        for (sealed, o) in self.all.iter().zip(&opened) {
            let commit = o.commit().unwrap();
            let closes = o.transition().map(|t| t.old_epoch);
            let ctx = sealed.context(ObjectKind::Operation);
            let payload = sealed.sealed.operations[0]
                .open(&k_read(commit.epoch), &ctx, ObjectLimits::default())
                .unwrap();
            let id = commit.content_id();
            commits.insert(
                id,
                C {
                    parents: commit.parents.iter().map(|p| content[p]).collect(),
                    closes,
                    key: (commit.clock, id),
                    payload: closes.is_none().then_some(payload),
                },
            );
        }
        let past = |from: ContentId| {
            let mut seen = BTreeSet::from([from]);
            loop {
                let more: BTreeSet<ContentId> = seen
                    .iter()
                    .flat_map(|c| commits[c].parents.clone())
                    .collect();
                let before = seen.len();
                seen.extend(more);
                if seen.len() == before {
                    return seen;
                }
            }
        };
        // Follow the smallest transition that descends from the current one.
        let mut root: Option<ContentId> = None;
        loop {
            let last = |t: &ContentId| {
                // The latest transition strictly before `t`.
                let mut p = past(*t);
                p.remove(t);
                p.into_iter()
                    .filter(|c| commits[c].closes.is_some())
                    .max_by_key(|c| commits[c].key)
            };
            let next = commits
                .iter()
                .filter(|(_, c)| c.closes.is_some())
                .map(|(id, _)| *id)
                .find(|t| last(t) == root);
            match next {
                Some(t) => root = Some(t),
                None => break,
            }
        }
        let counts: BTreeSet<ContentId> = commits
            .keys()
            .filter(|c| match root {
                None => past(**c).iter().all(|p| commits[p].closes.is_none()),
                Some(root) => past(root).contains(c) || past(**c).contains(&root),
            })
            .copied()
            .collect();
        let inner: BTreeSet<ContentId> = counts
            .iter()
            .flat_map(|c| commits[c].parents.clone())
            .collect();
        let mut order: Vec<&C> = counts.iter().map(|c| &commits[c]).collect();
        order.sort_by_key(|c| c.key);
        let log = order.iter().filter_map(|c| c.payload.clone());
        let log = log.filter(|p| !p.starts_with(b"!")).collect();
        Oracle {
            frontier: counts.difference(&inner).copied().collect(),
            log,
            counts,
        }
    }
}

struct Oracle {
    counts: BTreeSet<ContentId>,
    frontier: BTreeSet<ContentId>,
    log: Vec<Vec<u8>>,
}

/// Fisher-Yates with a small deterministic generator.
fn shuffle<T>(items: &mut [T], mut seed: u64) {
    for i in (1..items.len()).rev() {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        items.swap(i, (seed >> 33) as usize % (i + 1));
    }
}

/// Fetch what is missing until nothing is, which takes at most one walk down the
/// history for each commit that settles.
fn repair(repo: &mut Repo, all: &[Sealed], by_id: &HashMap<CommitId, usize>) {
    let mut fetched = 0;
    while let Some(id) = next_missing(repo) {
        repo.admit(all[by_id[&id]].open());
        fetched += 1;
        assert!(fetched <= all.len() * all.len(), "the repair does not end");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, failure_persistence: None, ..ProptestConfig::default() })]

    /// Any order of arrival, with duplicates, gives the history the rules
    /// describe, and a state that was updated along the way equals a fresh one.
    #[test]
    fn arrival_order_does_not_matter(
        ops in prop::collection::vec(op(), 1..40),
        seeds in prop::collection::vec(any::<u64>(), 3),
    ) {
        let w = World::run(&ops);
        let Oracle { frontier, log: expected, .. } = w.oracle();
        for (n, seed) in seeds.into_iter().enumerate() {
            let mut arrivals: Vec<usize> = (0..w.all.len()).chain(0..w.all.len()).collect();
            shuffle(&mut arrivals, seed);
            // Two replicas have almost no quarantine.
            let max_quarantined = [1, 2, 4096][n];
            let mut repo = new_repo_with(RepoLimits { max_quarantined, ..RepoLimits::default() });
            let mut along = Materialized::new(Log::default());
            for i in arrivals {
                repo.admit(w.all[i].open());
                along.update(&repo).unwrap();
            }
            // Evicted commits have to be offered again.
            for _ in 0..w.all.len() {
                repair(&mut repo, &w.all, &w.by_id);
                for c in &w.all {
                    repo.admit(c.open());
                }
            }
            repair(&mut repo, &w.all, &w.by_id);
            along.update(&repo).unwrap();
            prop_assert_eq!(&repo.label().frontier, &frontier);
            prop_assert_eq!(&log(&repo), &expected);
            prop_assert_eq!(&along.state().0, &expected);
            prop_assert_eq!(repo.quarantined(), 0);
        }
    }
}

/// What a replica does between two arrivals.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Upkeep {
    Nothing,
    Prune,
    /// Continue from a snapshot, without anything that arrived since or did not count.
    Restart,
}

fn upkeep() -> impl Strategy<Value = Upkeep> {
    prop_oneof![
        8 => Just(Upkeep::Nothing),
        1 => Just(Upkeep::Prune),
        1 => Just(Upkeep::Restart),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 40, failure_persistence: None, ..ProptestConfig::default() })]

    /// A replica that prunes and restarts at any time ends with the history the rules
    /// describe or, exactly if it pruned something that does not count, asks to be
    /// built again and names a transition that does count.
    #[test]
    fn pruning_and_restarts_lose_nothing_unnoticed(
        ops in prop::collection::vec(op(), 1..40),
        upkeep in prop::collection::vec(upkeep(), 80),
        seed in any::<u64>(),
        max_quarantined in prop::sample::select(vec![1, 4096]),
    ) {
        let w = World::run(&ops);
        let oracle = w.oracle();
        let limits = RepoLimits { max_quarantined, ..RepoLimits::default() };
        let mut arrivals: Vec<usize> = (0..w.all.len()).chain(0..w.all.len()).collect();
        shuffle(&mut arrivals, seed);
        let mut repo = new_repo_with(limits);
        let mut along = Materialized::new(Set::default());
        // The heads of everything that was ever dropped.
        let mut pruned = BTreeSet::new();
        for (i, upkeep) in arrivals.into_iter().zip(upkeep.into_iter().cycle()) {
            repo.admit(w.all[i].open());
            if upkeep != Upkeep::Nothing && !repo.label().frontier.is_empty() {
                pruned.extend(repo.label().frontier);
                if upkeep == Upkeep::Prune {
                    repo.prune(&snapshot(&repo)).unwrap();
                } else {
                    repo = restart(&repo, limits);
                }
            }
            along.update(&repo).unwrap();
            prop_assert_eq!(along.state(), &set(&repo));
        }
        // Whatever a restart forgot or a full quarantine dropped is offered again.
        for _ in 0..w.all.len() {
            repair(&mut repo, &w.all, &w.by_id);
            for c in &w.all {
                repo.admit(c.open());
            }
        }
        repair(&mut repo, &w.all, &w.by_id);
        prop_assert_eq!(repo.quarantined(), 0);
        let content = |c: &Sealed| c.open().commit().unwrap().content_id();
        if pruned.is_subset(&oracle.counts) {
            prop_assert_eq!(repo.rebuild_required(), None);
            prop_assert_eq!(&repo.label().frontier, &oracle.frontier);
            let mut expected = oracle.log;
            expected.sort();
            prop_assert_eq!(set(&repo).0.0, expected);
            for c in &w.all {
                let counts = oracle.counts.contains(&content(c));
                let status = repo.admit(c.open()).status;
                prop_assert_eq!(counts && status == Status::Superseded, false);
            }
        } else {
            let winner = repo.rebuild_required().expect("the replica is on the wrong side");
            prop_assert!(oracle.counts.contains(&content(&w.all[w.by_id[&winner]])));
            prop_assert!(repo.draft(vec![]).is_err());
        }
    }
}

/// The spec is the one list of what decides which commits count, so its numbers
/// and labels are compared with the ones the crate uses.
#[test]
fn the_spec_has_the_same_fixed_limits() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../site/specs/e2ee-sparql.typ"
    );
    let spec = std::fs::read_to_string(path).unwrap();
    let spec = spec.split_whitespace().collect::<Vec<_>>().join(" ");
    for statement in [
        format!("invalid if it is longer than {MAX_RECORD_LEN} octets"),
        format!("names more than {MAX_PARENTS} parents"),
        format!("{MAX_OPERATIONS} operation object or {MAX_PUBLISHERS} publishers"),
        format!("skipped (`ED-5`) if it is longer than {MAX_OPERATION_LEN} octets"),
        format!("has at most {MAX_OBJECT_BLOCKS} blocks"),
        format!("add up to at most {MAX_OBJECT_SIZE} octets"),
        format!("The content token is `{DELTA_KIND}`, or `{EPOCH_TRANSITION_KIND}`"),
        "`urn:jeswr:w3id:e2ee-ng:draft:2026-07 epoch-topic v0` followed by the topic".into(),
    ] {
        assert!(spec.contains(&statement), "{statement}");
    }
}
