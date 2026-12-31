//! Sealing commits, and opening them again as far as that needs no history.

use super::read::{read_object, Digest, Find, Found, Opened, Read, Under};
use super::Snapshot;
use crate::cbor::Limits;
use crate::envelope::{BlockContext, BlockEnvelope, Commit, ObjectKind};
use crate::epoch::{EpochTransition, HistoryPolicy};
use crate::error::{Error, Result};
use crate::ids::{
    AuthorKeyId, BranchId, CommitId, ContentId, Epoch, ObjectId, ObjectRoot, ReadSecretDigest,
    RepoId, Secret32,
};
use crate::keyschedule::read_secret_digest;
use crate::object::{seal_object, ObjectLimits, SealedObject};
use crate::sign::SecretSigningKey;
use std::collections::{BTreeSet, HashMap};

/// `crdt_kind` of a commit whose operation object, if it names one, is a CRDT delta. It equals
/// the format token of `sparq-crdt`, which this module otherwise knows nothing
/// about: the payload is opaque here.
pub const DELTA_KIND: &str = "sparq-crdt-delta/1";

/// `crdt_kind` of a commit whose one operation object is an encoded
/// [`EpochTransition`].
pub const EPOCH_TRANSITION_KIND: &str = "urn:jeswr:w3id:e2ee-ng:draft:2026-07#epoch-transition-v0";

/// The most parents one commit may name.
///
/// This and the other `MAX_*` constants are part of the format. They decide
/// whether a commit is valid, so replicas that disagreed on one would keep
/// different histories. Every other limit is local ([`ObjectLimits`],
/// [`super::RepoLimits`]): exceeding it means "not processed yet", never
/// "invalid".
pub const MAX_PARENTS: usize = 1024;

/// The most operation objects one commit may name. A merge names none, and an epoch
/// transition exactly one. With the limits on an object this bounds the bytes that a
/// reader has to fetch, and it is checked before anything is.
pub const MAX_OPERATIONS: usize = 1;

/// The most publishers one epoch transition may name.
pub const MAX_PUBLISHERS: usize = 4096;

/// The largest encoded commit record or transition record, in bytes.
pub const MAX_RECORD_LEN: usize = 256 * 1024;

/// The most payload bytes in an operation object. A commit with a larger one
/// counts, but its operation does not ([`OpenedCommit::unreadable`]).
pub const MAX_OPERATION_LEN: usize = 1024 * 1024;

/// The most blocks in a commit object or an operation object, with the same
/// consequences as too many bytes.
pub const MAX_OBJECT_BLOCKS: u64 = 512;

/// The most bytes that the blocks of a commit object or an operation object may have
/// together, counting the padding class of each. Exceeding it has the same
/// consequences as too many blocks. The number of blocks alone would allow a few
/// bytes of plaintext to take up two gibibytes. Snapshot objects have local limits
/// only.
pub const MAX_OBJECT_SIZE: u64 = 8 * 1024 * 1024;

/// How the two records and the blocks are decoded. Spelled out, so that a change to
/// `Limits::default` cannot change which commits are valid. The bounds on map
/// entries and nesting concern extension fields, which decoders ignore.
pub(super) const RECORD_LIMITS: Limits = Limits {
    max_str_len: MAX_RECORD_LEN,
    max_array_len: 4096,
    max_map_len: 64,
    max_depth: 16,
};
pub(super) const RECORD_OBJECT: ObjectLimits = ObjectLimits {
    max_blocks: MAX_OBJECT_BLOCKS,
    max_padded_len: MAX_OBJECT_SIZE,
    max_plaintext_len: MAX_RECORD_LEN,
    max_level: 64,
    cbor: RECORD_LIMITS,
};
pub(super) const OPERATION_OBJECT: ObjectLimits = ObjectLimits {
    max_plaintext_len: MAX_OPERATION_LEN,
    ..RECORD_OBJECT
};
const _: () = assert!(MAX_PUBLISHERS == RECORD_LIMITS.max_array_len);

/// Why a commit can never be part of a branch.
///
/// Every reason is a function of the commit, its ancestors and the branch's
/// trust anchor, never of arrival order or local limits, so all replicas reach
/// the same verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rejection {
    /// Its commit record, or the transition record of a transition commit, is
    /// not well-formed or exceeds one of the format's fixed limits.
    Malformed(Error),
    /// The signed repository, branch or epoch is not the one it was sealed for,
    /// or not the one of this branch.
    WrongScope,
    /// `crdt_kind` is neither [`DELTA_KIND`] nor [`EPOCH_TRANSITION_KIND`].
    UnknownKind,
    /// It names more than [`MAX_PARENTS`] parents.
    TooManyParents,
    /// It names more than [`MAX_OPERATIONS`] operation objects.
    TooManyOperations,
    /// The author signature is missing or does not verify.
    BadSignature,
    /// It is an epoch transition that breaks the named rule.
    BadTransition(&'static str),
    /// It has no parents, but is not in (or closing) epoch 0.
    MissingParents,
    /// A parent was itself rejected.
    RejectedParent(CommitId),
    /// A parent is in another epoch, or below another transition.
    ParentEpoch,
    /// The clock is not one more than the largest clock among the parents.
    BadClock,
    /// The author is not a publisher of the commit's epoch.
    NotAPublisher,
    /// It opened under another read secret than the one the admin signed for its
    /// epoch. Only this copy is rejected: the same signed commit counts if it
    /// arrives under the right one, which gives it another id.
    WrongReadSecret,
}

impl core::fmt::Display for Rejection {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Rejection::Malformed(e) => write!(f, "malformed commit: {e}"),
            Rejection::WrongScope => f.write_str("commit is for another repo, branch or epoch"),
            Rejection::UnknownKind => f.write_str("unknown commit kind"),
            Rejection::TooManyParents => f.write_str("too many parents"),
            Rejection::TooManyOperations => f.write_str("more than one operation object"),
            Rejection::BadSignature => f.write_str("author signature did not verify"),
            Rejection::BadTransition(w) => write!(f, "invalid epoch transition: {w}"),
            Rejection::MissingParents => f.write_str("commit without parents after epoch 0"),
            Rejection::RejectedParent(p) => write!(f, "parent {p:?} was rejected"),
            Rejection::ParentEpoch => f.write_str("parent is in another epoch"),
            Rejection::BadClock => f.write_str("clock does not follow the parents"),
            Rejection::NotAPublisher => f.write_str("author is not a publisher of this epoch"),
            Rejection::WrongReadSecret => f.write_str("sealed under another read secret"),
        }
    }
}

impl std::error::Error for Rejection {}

/// The branch and epoch a commit's objects are sealed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitScope {
    /// Repository.
    pub repo: RepoId,
    /// Branch.
    pub branch: BranchId,
    /// Epoch.
    pub epoch: Epoch,
}

impl CommitScope {
    /// Which secret `k_read` is in this epoch.
    pub(super) fn digest_of(&self, k_read: &Secret32) -> ReadSecretDigest {
        read_secret_digest(k_read, &self.repo, &self.branch, self.epoch)
    }

    /// How objects of this epoch open under `k_read`, whose digest is `name`.
    pub(super) fn under<'a>(
        &self,
        k_read: &'a Secret32,
        name: ReadSecretDigest,
        kind: ObjectKind,
    ) -> Under<'a> {
        let ctx = self.context(kind);
        Under { k_read, name, ctx }
    }

    pub(super) fn context(&self, kind: ObjectKind) -> BlockContext {
        BlockContext {
            repo: self.repo,
            branch: self.branch,
            epoch: self.epoch,
            kind,
        }
    }
}

/// An unsealed commit: what [`super::Repo::draft`] prepares and an author
/// completes and [`seal`](Self::seal)s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDraft {
    /// Where the commit belongs.
    pub scope: CommitScope,
    /// Parent commits.
    pub parents: Vec<CommitId>,
    /// Logical clock.
    pub clock: u64,
    /// [`DELTA_KIND`] or [`EPOCH_TRANSITION_KIND`].
    pub kind: String,
    /// The operation payload, if any, sealed byte for byte. At most
    /// [`MAX_OPERATIONS`].
    pub payloads: Vec<Vec<u8>>,
    /// Snapshot to publish with the commit.
    pub snapshot: Option<Snapshot>,
}

impl CommitDraft {
    /// Sign as `author` and seal every object under `k_read`. Fails if the
    /// commit exceeds one of the format's fixed limits, or is a transition that
    /// names another read secret; whether it is valid otherwise is for
    /// [`super::Repo::admit`] to say.
    pub fn seal(&self, k_read: &Secret32, author: &SecretSigningKey) -> Result<SealedCommit> {
        if self.parents.len() > MAX_PARENTS || self.payloads.len() > MAX_OPERATIONS {
            return Err(Error::LimitExceeded(
                "commit has too many parents or operations",
            ));
        }
        if self.payloads.iter().any(|p| p.len() > MAX_OPERATION_LEN) {
            return Err(Error::LimitExceeded("operation too large"));
        }
        if self.kind == EPOCH_TRANSITION_KIND {
            for record in &self.payloads {
                decode_transition(record)?.check_read_secret(k_read)?;
            }
        }
        let seal = |kind, plaintext: &[u8]| {
            seal_object(
                k_read,
                &self.scope.context(kind),
                &ObjectId::random(),
                plaintext,
            )
        };
        let bounded = |kind, plaintext: &[u8]| seal(kind, plaintext).and_then(check_sealed);
        let operations = self
            .payloads
            .iter()
            .map(|p| bounded(ObjectKind::Operation, p))
            .collect::<Result<Vec<_>>>()?;
        let snapshot = self
            .snapshot
            .as_ref()
            .map(|s| seal(ObjectKind::Snapshot, &s.encode()))
            .transpose()?;
        let mut commit = Commit {
            repo: self.scope.repo,
            branch: self.scope.branch,
            epoch: self.scope.epoch,
            parents: self.parents.clone(),
            author: AuthorKeyId::from_bytes(author.public().to_bytes()),
            clock: self.clock,
            crdt_kind: self.kind.clone(),
            operations: operations.iter().map(root_of).collect::<Result<_>>()?,
            snapshot: snapshot.as_ref().map(root_of).transpose()?,
            author_sig: None,
        };
        commit.sign(author);
        let encoded = commit.encode();
        if encoded.len() > MAX_RECORD_LEN {
            return Err(Error::LimitExceeded("commit record too large"));
        }
        let commit = bounded(ObjectKind::Commit, &encoded)?;
        Ok(SealedCommit {
            commit,
            operations,
            snapshot,
        })
    }
}

/// Refuse a commit or operation object with more blocks or bytes than readers accept,
/// whatever the layout it was sealed with.
fn check_sealed(object: SealedObject) -> Result<SealedObject> {
    if object.blocks.len() as u64 > MAX_OBJECT_BLOCKS || object.padded_len() > MAX_OBJECT_SIZE {
        return Err(Error::LimitExceeded("sealed object too large"));
    }
    Ok(object)
}

fn root_of(object: &SealedObject) -> Result<ObjectRoot> {
    object.merkle_root().map(ObjectRoot::from_bytes)
}

/// The encrypted objects of one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedCommit {
    /// The commit root object.
    pub commit: SealedObject,
    /// Its operation objects, in the order the commit names them.
    pub operations: Vec<SealedObject>,
    /// Its snapshot object, if any.
    pub snapshot: Option<SealedObject>,
}

impl SealedCommit {
    /// The commit id: the digest of the encrypted root block.
    pub fn id(&self) -> Result<CommitId> {
        self.commit.commit_id()
    }

    /// [`CommitHeader::open`] followed by [`CommitHeader::attach`].
    ///
    /// Whoever can read a commit can seal its commit object again, under any
    /// secret. [`super::Repo::admit`] therefore rejects a copy opened with another
    /// secret than the one the admin signed for the commit's epoch.
    pub fn open(&self, k_read: &Secret32, scope: &CommitScope) -> Result<OpenedCommit> {
        CommitHeader::open(k_read, scope, &self.commit)?.attach(k_read, &self.operations)
    }
}

fn by_digest(blocks: &[BlockEnvelope]) -> Vec<(Digest, &BlockEnvelope)> {
    blocks.iter().map(|b| (b.digest(), b)).collect()
}

/// Everything a commit names is sealed under the read secret of the commit.
const OTHER_SECRET: Error = Error::Integrity("the commit was opened with another read secret");

/// The blocks at hand are not all the signed ones. Another copy may be complete.
const INCOMPLETE: Error = Error::Integrity("a block of the object is missing or damaged");

/// A decrypted commit object whose operation objects are not fetched yet.
#[derive(Debug, Clone)]
pub struct CommitHeader {
    id: CommitId,
    scope: CommitScope,
    read_secret: ReadSecretDigest,
    commit: core::result::Result<Commit, Rejection>,
}

impl CommitHeader {
    /// Decrypt a commit object and run every check that needs neither its
    /// operation objects nor the branch's history.
    ///
    /// `Err` means the *object* could not be opened (wrong key or epoch, missing
    /// or substituted blocks) and says nothing about the commit, so another copy
    /// may still open. A commit that opens but is invalid is `Ok`: pass it on, so
    /// that [`super::Repo::admit`] can remember the verdict.
    pub fn open(k_read: &Secret32, scope: &CommitScope, object: &SealedObject) -> Result<Self> {
        let root = object.root()?;
        let name = scope.digest_of(k_read);
        let blocks = by_digest(&object.blocks);
        let id = blocks[0].0;
        let blocks: HashMap<_, _> = blocks.into_iter().collect();
        let find = |digest: &Digest| blocks.get(digest).copied();
        let mut opened = Opened::default();
        Self::check_opens(k_read, name, scope, &id, root, &mut opened)?;
        Self::read(k_read, name, scope, &id, root, &find, &mut opened)
            .map(|(header, _)| header)
            .map_err(|_| INCOMPLETE)
    }

    /// Whether `k_read`, whose digest is `name`, opens the root block of a commit.
    // preflight-allow: guard-untested — private; tested through `CommitHeader::open` and `Inbox`
    pub(super) fn check_opens(
        k_read: &Secret32,
        name: ReadSecretDigest,
        scope: &CommitScope,
        id: &Digest,
        root: &BlockEnvelope,
        opened: &mut Opened,
    ) -> Result<()> {
        let under = scope.under(k_read, name, ObjectKind::Commit);
        opened.opens(&under, id, root, RECORD_LIMITS)
    }

    /// Read a commit whose root `k_read` opens. Also returns the digests of the blocks
    /// of its commit object or, as an error, which are here and which are missing.
    pub(super) fn read<'a>(
        k_read: &Secret32,
        name: ReadSecretDigest,
        scope: &CommitScope,
        id: &Digest,
        root: &'a BlockEnvelope,
        find: Find<'a, '_>,
        opened: &mut Opened,
    ) -> Found<Self> {
        let under = scope.under(k_read, name, ObjectKind::Commit);
        let (commit, blocks) = match read_object(&under, *id, root, find, RECORD_OBJECT, opened) {
            Read::Plaintext(plaintext, blocks) => (check_commit(&plaintext, scope), blocks),
            Read::Unusable(e, blocks) => (Err(Rejection::Malformed(e)), blocks),
            Read::Incomplete(part) => return Err(part),
        };
        let header = CommitHeader {
            id: CommitId(*id),
            scope: *scope,
            read_secret: name,
            commit,
        };
        Ok((header, blocks))
    }

    /// The commit id.
    pub fn id(&self) -> CommitId {
        self.id
    }

    /// The commit, or why it is invalid.
    pub fn commit(&self) -> core::result::Result<&Commit, &Rejection> {
        self.commit.as_ref()
    }

    /// Open the operation objects, which must include the ones the commit names.
    /// For an invalid commit `operations` is ignored.
    ///
    /// As with [`Self::open`], `Err` is about the objects, not the commit. An
    /// object that *is* the signed one but cannot be read is no error: see
    /// [`OpenedCommit::unreadable`].
    pub fn attach(&self, k_read: &Secret32, operations: &[SealedObject]) -> Result<OpenedCommit> {
        if self.scope.digest_of(k_read) != self.read_secret {
            return Err(OTHER_SECRET);
        }
        let Some(signed) = self.operation() else {
            return Ok(self.with_operation(None));
        };
        let blocks = operations.iter().flat_map(|o| by_digest(&o.blocks));
        let blocks: HashMap<_, _> = blocks.collect();
        let find = |digest: &Digest| blocks.get(digest).copied();
        let root = find(signed.as_bytes()).ok_or(INCOMPLETE)?;
        let under = self
            .scope
            .under(k_read, self.read_secret, ObjectKind::Operation);
        let opened = &mut Opened::default();
        match read_operation(&under, *signed.as_bytes(), root, &find, opened) {
            Ok((payload, _)) => Ok(self.with_operation(Some(payload))),
            Err(_) => Err(INCOMPLETE),
        }
    }

    /// The operation object to read. A valid commit names at most one, and of an invalid
    /// one it does not matter.
    pub(super) fn operation(&self) -> Option<ObjectRoot> {
        let commit = self.commit.as_ref().ok()?;
        commit.operations.first().copied()
    }

    /// Add what was read of [`Self::operation`].
    pub(super) fn with_operation(&self, payload: Option<Result<Vec<u8>>>) -> OpenedCommit {
        let body = self.commit.clone().and_then(|commit| {
            let payloads = payload
                .transpose()
                .map(|payload| payload.into_iter().collect());
            let transition = check_transition(&commit, &payloads, &self.read_secret)?;
            Ok(Body {
                read_secret: self.read_secret,
                content: commit.content_id(),
                commit,
                payloads,
                transition,
            })
        });
        OpenedCommit { id: self.id, body }
    }
}

/// The payload of an operation object, or why nobody can read it, with the digests of
/// the blocks that say so. An error says what is missing.
pub(super) fn read_operation<'a>(
    under: &Under,
    root_digest: Digest,
    root: &'a BlockEnvelope,
    find: Find<'a, '_>,
    opened: &mut Opened,
) -> Found<Result<Vec<u8>>> {
    match read_object(under, root_digest, root, find, OPERATION_OBJECT, opened) {
        Read::Plaintext(payload, blocks) => Ok((Ok(payload), blocks)),
        Read::Unusable(e, blocks) => Ok((Err(e), blocks)),
        Read::Incomplete(part) => Err(part),
    }
}

fn check_commit(plaintext: &[u8], scope: &CommitScope) -> core::result::Result<Commit, Rejection> {
    let commit = Commit::decode(plaintext, RECORD_LIMITS).map_err(Rejection::Malformed)?;
    if (commit.repo, commit.branch, commit.epoch) != (scope.repo, scope.branch, scope.epoch) {
        return Err(Rejection::WrongScope);
    }
    if commit.crdt_kind != DELTA_KIND && commit.crdt_kind != EPOCH_TRANSITION_KIND {
        return Err(Rejection::UnknownKind);
    }
    if commit.parents.len() > MAX_PARENTS {
        return Err(Rejection::TooManyParents);
    }
    if commit.crdt_kind == EPOCH_TRANSITION_KIND && commit.operations.len() != 1 {
        return Err(Rejection::BadTransition(
            "not exactly one transition record",
        ));
    }
    if commit.operations.len() > MAX_OPERATIONS {
        return Err(Rejection::TooManyOperations);
    }
    commit.verify().map_err(|_| Rejection::BadSignature)?;
    Ok(commit)
}

fn decode_transition(record: &[u8]) -> Result<EpochTransition> {
    if record.len() > MAX_RECORD_LEN {
        return Err(Error::LimitExceeded("transition record too large"));
    }
    EpochTransition::decode(record, RECORD_LIMITS)
}

/// The transition a transition commit carries; `None` for a delta commit.
fn check_transition(
    commit: &Commit,
    payloads: &Result<Vec<Vec<u8>>>,
    read_secret: &ReadSecretDigest,
) -> core::result::Result<Option<EpochTransition>, Rejection> {
    if commit.crdt_kind != EPOCH_TRANSITION_KIND {
        return Ok(None);
    }
    // Without its record, nothing would define the new epoch.
    let payloads = payloads
        .as_ref()
        .map_err(|e| Rejection::Malformed(e.clone()))?;
    let t = decode_transition(&payloads.concat()).map_err(Rejection::Malformed)?;
    if (t.repo, t.branch, t.new_epoch) != (commit.repo, commit.branch, commit.epoch) {
        return Err(Rejection::WrongScope);
    }
    if t.new_read_secret_digest != *read_secret {
        return Err(Rejection::WrongReadSecret);
    }
    if t.history_policy == HistoryPolicy::HistoryRekeyed && commit.snapshot.is_none() {
        return Err(Rejection::BadTransition(
            "history-rekeyed without a snapshot",
        ));
    }
    Ok(Some(t))
}

/// A decrypted commit with its payloads, ready for [`super::Repo::admit`].
///
/// Only [`CommitHeader::attach`] makes one, so its id, signature and payloads
/// are known to belong together. It may be invalid: see [`Self::rejection`].
#[derive(Debug, Clone)]
pub struct OpenedCommit {
    pub(super) id: CommitId,
    pub(super) body: core::result::Result<Body, Rejection>,
}

#[derive(Debug, Clone)]
pub(super) struct Body {
    pub(super) commit: Commit,
    pub(super) content: ContentId,
    /// The read secret that opened it, not checked against its epoch yet unless
    /// it is a transition.
    pub(super) read_secret: ReadSecretDigest,
    /// Or why they cannot be read.
    pub(super) payloads: Result<Vec<Vec<u8>>>,
    pub(super) transition: Option<EpochTransition>,
}

impl Body {
    /// About how many bytes it takes up in memory.
    pub(super) fn size(&self) -> usize {
        let payloads: usize = self.payloads.iter().flatten().map(Vec::len).sum();
        let transition = self.transition.as_ref();
        let publishers = transition.map_or(0, |t| t.new_publishers.len());
        1024 + 32 * (self.commit.parents.len() + publishers) + payloads
    }

    /// The epoch its parents are in: its own or, for a transition, the one it
    /// closes.
    pub(super) fn parent_epoch(&self) -> Epoch {
        self.transition
            .as_ref()
            .map_or(self.commit.epoch, |t| t.old_epoch)
    }
}

impl OpenedCommit {
    /// The commit id.
    pub fn id(&self) -> CommitId {
        self.id
    }

    /// The commit, unless it is invalid.
    pub fn commit(&self) -> Option<&Commit> {
        self.body.as_ref().ok().map(|b| &b.commit)
    }

    /// The transition record, if this is a valid transition commit. Its admin
    /// signature is **not** checked yet; admission does that.
    pub fn transition(&self) -> Option<&EpochTransition> {
        self.body.as_ref().ok()?.transition.as_ref()
    }

    /// Why the commit is invalid regardless of history, if it is.
    pub fn rejection(&self) -> Option<&Rejection> {
        self.body.as_ref().err()
    }

    /// Why the operation of a valid commit cannot be read, if it cannot. The
    /// commit and its descendants count, and replay skips it, as on every other
    /// replica: the author signed exactly this unreadable object.
    pub fn unreadable(&self) -> Option<&Error> {
        self.body.as_ref().ok()?.payloads.as_ref().err()
    }

    /// Open the snapshot object this commit names.
    ///
    /// A snapshot is a claim by the commit's author. Admission never looks at
    /// it: replicas that did not fetch it must reach the same verdict. This checks
    /// that it is the one the author signed.
    pub fn open_snapshot(
        &self,
        k_read: &Secret32,
        object: &SealedObject,
        limits: ObjectLimits,
    ) -> Result<Snapshot> {
        let (scope, read_secret, root) = self.snapshot_object()?;
        if root_of(object)? != root {
            return Err(Error::Integrity("snapshot object is not the signed one"));
        }
        if scope.digest_of(k_read) != read_secret {
            return Err(OTHER_SECRET);
        }
        self.check_snapshot(&object.open(k_read, &scope.context(ObjectKind::Snapshot), limits)?)
    }

    /// Where the snapshot object belongs, the read secret it has to open under,
    /// and its root digest.
    pub(super) fn snapshot_object(&self) -> Result<(CommitScope, ReadSecretDigest, ObjectRoot)> {
        let body = self
            .body
            .as_ref()
            .map_err(|_| Error::Schema("commit is invalid"))?;
        let commit = &body.commit;
        let scope = CommitScope {
            repo: commit.repo,
            branch: commit.branch,
            epoch: commit.epoch,
        };
        let root = commit
            .snapshot
            .ok_or(Error::Schema("commit names no snapshot"))?;
        Ok((scope, body.read_secret, root))
    }

    /// Decode a snapshot object, which has to fit the commit that names it.
    // preflight-allow: guard-untested — private; tested through `open_snapshot`
    pub(super) fn check_snapshot(&self, plaintext: &[u8]) -> Result<Snapshot> {
        let commit = self.commit().ok_or(Error::Schema("commit is invalid"))?;
        let snapshot = Snapshot::decode(plaintext)?;
        let label = snapshot.label();
        if (label.repo, label.branch, label.epoch) != (commit.repo, commit.branch, commit.epoch) {
            return Err(Error::Schema(
                "snapshot is for another repo, branch or epoch",
            ));
        }
        if self.transition().is_some() != snapshot.covered.is_empty() {
            return Err(Error::Schema("snapshot kind does not match its commit"));
        }
        if let Some(t) = self.transition() {
            snapshot.check_closed(t.old_epoch)?;
        } else {
            let parents: Option<BTreeSet<ContentId>> = commit
                .parents
                .iter()
                .map(|p| Some(snapshot.covered.get(p)?.content))
                .collect();
            if parents.as_ref() != Some(&label.frontier) {
                return Err(Error::Schema(
                    "snapshot frontier is not the commit's parents",
                ));
            }
        }
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{seal_object_with, ObjectLayout};

    /// The layout used today cannot get there, so this seals with others.
    #[test]
    fn an_object_that_readers_refuse_is_not_sealed() {
        let scope = CommitScope {
            repo: RepoId([1; 32]),
            branch: BranchId([2; 32]),
            epoch: Epoch(0),
        };
        let sealed = |len: usize, chunk_size| {
            let ctx = scope.context(ObjectKind::Operation);
            let (k, id) = (Secret32([3; 32]), ObjectId([4; 32]));
            let layout = ObjectLayout {
                chunk_size,
                arity: 1024,
            };
            seal_object_with(&k, &ctx, &id, &vec![0; len], layout).unwrap()
        };
        // With the root, 512 blocks and one more.
        assert!(check_sealed(sealed(511, 1)).is_ok());
        assert!(check_sealed(sealed(512, 1)).is_err());
        // Leaves that just do not fit the class below 1 MiB.
        let chunk = (1 << 18) - 3;
        let mut seven = sealed(7 * chunk, chunk);
        assert_eq!(seven.padded_len(), (7 << 20) + 1024);
        assert!(check_sealed(seven.clone()).is_ok());
        assert!(check_sealed(sealed(8 * chunk, chunk)).is_err());
        // To the octet, which no padding class gives.
        seven.blocks[0].pad_class = 1 << 20;
        assert!(check_sealed(seven.clone()).is_ok());
        seven.blocks[0].pad_class += 1;
        assert!(check_sealed(seven).is_err());
    }
}
