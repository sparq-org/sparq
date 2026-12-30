//! The records a client keeps in its [`Store`](crate::Store).

use crate::SnapshotCheck;
use sparq_crdt::ReplicaId;
use sparq_e2ee_ng::cbor::{
    enc_array, enc_bytes, enc_map, enc_uint, read_struct_map, Limits, Reader,
};
use sparq_e2ee_ng::envelope::BlockEnvelope;
use sparq_e2ee_ng::ids::{BlockId, BranchId, CommitId, Epoch, RepoId, TopicId};
use sparq_e2ee_ng::object::SealedObject;
use sparq_e2ee_ng::repo::{BranchTrust, SealedCommit};
use sparq_e2ee_ng::sign::PublicVerifyingKey;
use sparq_e2ee_ng::{Error, Result};
use std::collections::BTreeSet;

/// Name of the [`ClientRecord`].
pub(crate) const CLIENT: &str = "client";
/// Name of the [`BaseRecord`].
pub(crate) const BASE: &str = "base";
const OWN: &str = "own-";
const OTHER: &str = "commit-";
const COMPARED: &str = "compared-";
const VERSION: u64 = 1;

/// Name of the record of a commit. The client's own ones cannot be fetched
/// again, so they are told apart by name, even if damaged.
pub(crate) fn commit_name(id: &CommitId, own: bool) -> String {
    name(if own { OWN } else { OTHER }, id)
}

/// Name of the [`ComparisonRecord`] of a transition.
pub(crate) fn comparison_name(id: &CommitId) -> String {
    name(COMPARED, id)
}

fn name(kind: &str, id: &CommitId) -> String {
    let hex = id.as_bytes().iter().map(|b| format!("{b:02x}"));
    [kind.to_owned()].into_iter().chain(hex).collect()
}

/// Whether a record name is one of a [`ComparisonRecord`].
pub(crate) fn is_comparison(name: &str) -> bool {
    name.starts_with(COMPARED)
}

/// Whether a record name is one of a commit, and then whether of an own one.
pub(crate) fn is_commit(name: &str) -> Option<bool> {
    if name.starts_with(OWN) {
        Some(true)
    } else {
        name.starts_with(OTHER).then_some(false)
    }
}

/// Whose store this is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClientRecord {
    pub(crate) trust: BranchTrust,
    pub(crate) replica: ReplicaId,
}

/// Which identities an own commit uses up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Used {
    pub(crate) replica: ReplicaId,
    /// The sequence number of its envelope.
    pub(crate) sequence: u64,
    /// The highest dot counter in it, or 0.
    pub(crate) counter: u64,
    /// The user gave up on it after it stopped counting. The record stays, so that
    /// its identities stay used.
    pub(crate) discarded: bool,
    /// Local write order, including across replica changes and competing epochs.
    pub(crate) order: u64,
    /// The previous attempt at this edit. Stored atomically with the new one.
    pub(crate) replaces: Option<CommitId>,
}

/// One sealed commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommitRecord {
    pub(crate) epoch: Epoch,
    pub(crate) topic: TopicId,
    pub(crate) sealed: SealedCommit,
    pub(crate) own: Option<Used>,
}

fn limits(bytes: &[u8]) -> Limits {
    Limits {
        max_str_len: bytes.len(),
        max_array_len: bytes.len(),
        ..Limits::default()
    }
}

fn missing<T>(field: Option<T>) -> Result<T> {
    field.ok_or(Error::Schema("record misses a field"))
}

fn check_version(version: Option<u64>) -> Result<()> {
    match version {
        Some(VERSION) => Ok(()),
        _ => Err(Error::Schema("record version")),
    }
}

fn read_replica(r: &mut Reader<'_>) -> Result<ReplicaId> {
    ReplicaId::new(r.bytes()?).map_err(|_| Error::Malformed("replica id"))
}

impl ClientRecord {
    pub(crate) fn encode(&self) -> Vec<u8> {
        enc_map(vec![
            (1, enc_uint(VERSION)),
            (2, enc_bytes(self.trust.repo.as_bytes())),
            (3, enc_bytes(self.trust.branch.as_bytes())),
            (4, enc_bytes(&self.trust.admin.to_bytes())),
            (5, enc_bytes(self.replica.as_bytes())),
        ])
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        let (mut version, mut repo, mut branch, mut admin, mut replica) =
            (None, None, None, None, None);
        let mut r = Reader::new(bytes, limits(bytes));
        read_struct_map(&mut r, |r, key| {
            match key {
                1 => version = Some(r.uint()?),
                2 => repo = Some(RepoId(r.bytes_fixed()?)),
                3 => branch = Some(BranchId(r.bytes_fixed()?)),
                4 => admin = Some(PublicVerifyingKey::from_bytes(&r.bytes_fixed()?)?),
                5 => replica = Some(read_replica(r)?),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        r.finish()?;
        check_version(version)?;
        Ok(ClientRecord {
            trust: BranchTrust {
                repo: missing(repo)?,
                branch: missing(branch)?,
                admin: missing(admin)?,
            },
            replica: missing(replica)?,
        })
    }
}

fn enc_object(object: &SealedObject) -> Vec<u8> {
    let blocks: Vec<Vec<u8>> = object
        .blocks
        .iter()
        .map(|b| enc_bytes(&b.encode()))
        .collect();
    enc_array(&blocks)
}

fn read_object(r: &mut Reader<'_>) -> Result<SealedObject> {
    let mut blocks = Vec::new();
    for _ in 0..r.array_header()? {
        let bytes = r.bytes()?;
        blocks.push(BlockEnvelope::decode(bytes, limits(bytes))?);
    }
    let first = blocks
        .first()
        .ok_or(Error::Malformed("object without blocks"))?;
    Ok(SealedObject {
        object_id: first.object_id,
        blocks,
    })
}

impl CommitRecord {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let operations: Vec<Vec<u8>> = self.sealed.operations.iter().map(enc_object).collect();
        let mut fields = vec![
            (1, enc_uint(VERSION)),
            (2, enc_uint(self.epoch.0)),
            (3, enc_bytes(self.topic.as_bytes())),
            (4, enc_object(&self.sealed.commit)),
            (5, enc_array(&operations)),
        ];
        if let Some(snapshot) = &self.sealed.snapshot {
            fields.push((6, enc_object(snapshot)));
        }
        if let Some(own) = &self.own {
            fields.push((7, enc_bytes(own.replica.as_bytes())));
            fields.push((8, enc_uint(own.sequence)));
            fields.push((9, enc_uint(own.counter)));
            fields.push((10, enc_uint(own.discarded.into())));
            fields.push((11, enc_uint(own.order)));
            if let Some(id) = own.replaces {
                fields.push((12, enc_bytes(id.as_bytes())));
            }
        }
        enc_map(fields)
    }

    /// Decode a record. What the blocks say is checked when
    /// they are opened.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        let (mut version, mut epoch, mut topic, mut commit) = (None, None, None, None);
        let (mut operations, mut snapshot) = (None, None);
        let (mut replica, mut sequence, mut counter, mut discarded) = (None, None, None, None);
        let (mut order, mut replaces) = (None, None);
        let mut r = Reader::new(bytes, limits(bytes));
        read_struct_map(&mut r, |r, key| {
            match key {
                1 => version = Some(r.uint()?),
                2 => epoch = Some(Epoch(r.uint()?)),
                3 => topic = Some(TopicId(r.bytes_fixed()?)),
                4 => commit = Some(read_object(r)?),
                5 => {
                    let n = r.array_header()?;
                    operations = Some((0..n).map(|_| read_object(r)).collect::<Result<_>>()?);
                }
                6 => snapshot = Some(read_object(r)?),
                7 => replica = Some(read_replica(r)?),
                8 => sequence = Some(r.uint()?),
                9 => counter = Some(r.uint()?),
                10 => discarded = Some(r.uint()? != 0),
                11 => order = Some(r.uint()?),
                12 => replaces = Some(CommitId(r.bytes_fixed()?)),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        r.finish()?;
        check_version(version)?;
        let own = match replica {
            None => None,
            Some(replica) => Some(Used {
                replica,
                sequence: missing(sequence)?,
                counter: missing(counter)?,
                discarded: missing(discarded)?,
                order: missing(order)?,
                replaces,
            }),
        };
        Ok(CommitRecord {
            epoch: missing(epoch)?,
            topic: missing(topic)?,
            sealed: SealedCommit {
                commit: missing(commit)?,
                operations: missing(operations)?,
                snapshot,
            },
            own,
        })
    }

    /// Every block, those of the commit object first.
    pub(crate) fn blocks(&self) -> impl Iterator<Item = &BlockEnvelope> {
        let SealedCommit {
            commit,
            operations,
            snapshot,
        } = &self.sealed;
        [commit]
            .into_iter()
            .chain(operations)
            .chain(snapshot)
            .flat_map(|o| &o.blocks)
    }
}

/// Where the history in this store starts. Of what came before, only the own commits and
/// the transitions are here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BaseRecord {
    /// The transition whose snapshot replaces the rest. It is stored with it.
    pub(crate) at: CommitId,
    /// The transition whose snapshot this client took over without a check, if any.
    pub(crate) unchecked: Option<CommitId>,
    /// Own edits and transitions that are stored and do not count. What they build on is not
    /// here any more, so this cannot be judged again.
    pub(crate) lost: BTreeSet<CommitId>,
    /// Own replica ids that another store used.
    pub(crate) shared: BTreeSet<ReplicaId>,
}

impl BaseRecord {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let lost: Vec<u8> = self.lost.iter().flat_map(|id| id.0).collect();
        let shared: Vec<_> = self
            .shared
            .iter()
            .map(|r| enc_bytes(r.as_bytes()))
            .collect();
        let mut fields = vec![
            (1, enc_uint(VERSION)),
            (2, enc_bytes(self.at.as_bytes())),
            (3, enc_bytes(&lost)),
            (4, enc_array(&shared)),
        ];
        if let Some(id) = self.unchecked {
            fields.push((5, enc_bytes(id.as_bytes())));
        }
        enc_map(fields)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        let (mut version, mut at, mut unchecked) = (None, None, None);
        let (mut lost, mut shared) = (None, None);
        let mut r = Reader::new(bytes, limits(bytes));
        read_struct_map(&mut r, |r, key| {
            match key {
                1 => version = Some(r.uint()?),
                2 => at = Some(CommitId(r.bytes_fixed()?)),
                3 => {
                    let (ids, rest) = r.bytes()?.as_chunks();
                    if !rest.is_empty() {
                        return Err(Error::Malformed("list of commits"));
                    }
                    lost = Some(ids.iter().map(|id| CommitId(*id)).collect());
                }
                4 => {
                    let n = r.array_header()?;
                    shared = Some((0..n).map(|_| read_replica(r)).collect::<Result<_>>()?);
                }
                5 => unchecked = Some(CommitId(r.bytes_fixed()?)),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        r.finish()?;
        check_version(version)?;
        Ok(BaseRecord {
            at: missing(at)?,
            unchecked,
            lost: missing(lost)?,
            shared: missing(shared)?,
        })
    }
}

/// What became of comparing the snapshot of a transition with the history here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ComparisonRecord {
    pub(crate) commit: CommitId,
    /// Never [`SnapshotCheck::Pending`].
    pub(crate) check: SnapshotCheck,
    /// Those of the snapshot, which need not be fetched again.
    pub(crate) blocks: Vec<BlockId>,
}

impl ComparisonRecord {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let blocks: Vec<u8> = self.blocks.iter().flat_map(|b| b.0).collect();
        let mut fields = vec![
            (1, enc_uint(VERSION)),
            (2, enc_bytes(self.commit.as_bytes())),
            (3, enc_bytes(&blocks)),
        ];
        match self.check {
            SnapshotCheck::Different { missing, added } => {
                fields.extend([(4, enc_uint(missing)), (5, enc_uint(added))]);
            }
            check => fields.push((6, enc_uint((check == SnapshotCheck::Same).into()))),
        }
        enc_map(fields)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        let (mut version, mut commit, mut blocks) = (None, None, None);
        let (mut fewer, mut more, mut same) = (None, None, None);
        let mut r = Reader::new(bytes, limits(bytes));
        read_struct_map(&mut r, |r, key| {
            match key {
                1 => version = Some(r.uint()?),
                2 => commit = Some(CommitId(r.bytes_fixed()?)),
                3 => {
                    blocks = Some(
                        r.bytes()?
                            .as_chunks()
                            .0
                            .iter()
                            .map(|b| BlockId(*b))
                            .collect(),
                    )
                }
                4 => fewer = Some(r.uint()?),
                5 => more = Some(r.uint()?),
                6 => same = Some(r.uint()? != 0),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        r.finish()?;
        check_version(version)?;
        let check = match (same, fewer, more) {
            (Some(true), ..) => SnapshotCheck::Same,
            (Some(false), ..) => SnapshotCheck::Unusable,
            (None, fewer, more) => SnapshotCheck::Different {
                missing: missing(fewer)?,
                added: missing(more)?,
            },
        };
        Ok(ComparisonRecord {
            commit: missing(commit)?,
            check,
            blocks: missing(blocks)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_record_is_read_back_and_a_damaged_one_is_not() {
        let id = |n| CommitId([n; 32]);
        for (unchecked, lost) in [(None, vec![]), (Some(id(1)), vec![id(2), id(3)])] {
            let base = BaseRecord {
                at: id(1),
                unchecked,
                lost: lost.into_iter().collect(),
                shared: [ReplicaId::new(vec![7; 16]).unwrap()].into_iter().collect(),
            };
            let bytes = base.encode();
            let again = BaseRecord::decode(&bytes).unwrap();
            assert_eq!((again.at, again.unchecked), (base.at, base.unchecked));
            assert_eq!((again.lost, again.shared), (base.lost, base.shared));
            assert!(BaseRecord::decode(&bytes[..bytes.len() - 1]).is_err());
        }
        // A part of a commit id.
        let fields = vec![
            (1, enc_uint(VERSION)),
            (2, enc_bytes(&[1; 32])),
            (3, enc_bytes(&[2; 33])),
            (4, enc_array(&[])),
        ];
        assert!(BaseRecord::decode(&enc_map(fields)).is_err());
    }
}
