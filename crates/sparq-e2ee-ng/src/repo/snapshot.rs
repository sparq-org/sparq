//! Frontier labels, and snapshots of the replayed state at a frontier.

use crate::cbor::{enc_bytes, enc_map, enc_uint, read_struct_map, Limits, Reader};
use crate::error::{Error, Result};
use crate::ids::{BranchId, CommitId, ContentId, Epoch, RepoId, TopicId};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// What a replayed state, and so every query result over it, is current *at*.
///
/// The frontier holds the causally maximal commits by [`ContentId`], so replicas
/// that received different sealings of one signed commit still agree on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontierLabel {
    /// Repository.
    pub repo: RepoId,
    /// Branch.
    pub branch: BranchId,
    /// Epoch.
    pub epoch: Epoch,
    /// The maximal commits.
    pub frontier: BTreeSet<ContentId>,
}

/// One commit a snapshot covers: enough to validate a later child of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Covered {
    pub(super) content: ContentId,
    pub(super) clock: u64,
}

/// An epoch that lies behind a snapshot, and the transition that closed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Closed {
    pub(super) epoch: Epoch,
    /// Digest of its topic. Competing transitions start epochs with the same number,
    /// and the topic says which of them another transition closes. A digest, so that
    /// newcomers do not learn topics they have no grant for.
    pub(super) topic: [u8; 32],
    /// The transition that counts.
    pub(super) transition: ContentId,
}

/// Domain label of [`epoch_topic`].
const TOPIC_LABEL: &[u8] = b"urn:jeswr:w3id:e2ee-ng:draft:2026-07 epoch-topic v0";

/// How a list of closed epochs names a topic.
pub(super) fn epoch_topic(topic: &TopicId) -> [u8; 32] {
    let digest = Sha256::new().chain_update(TOPIC_LABEL);
    digest.chain_update(topic.as_bytes()).finalize().into()
}

/// The replayed state at a frontier, with the commits it already contains.
///
/// Only commits of the frontier's own epoch are listed. Earlier epochs are
/// closed, so no later commit can name one of theirs as a parent; that also
/// bounds the list by the length of an epoch.
///
/// Of each earlier epoch, only the transition that closed it is listed, so that a
/// competing one can still be compared with it. That list needs no fixed bound: it
/// has one entry for each epoch the admin has closed, and nobody else can add one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub(super) label: FrontierLabel,
    /// Empty exactly for the snapshot an epoch transition carries.
    pub(super) covered: BTreeMap<CommitId, Covered>,
    /// The epochs before this one, ascending. The snapshot a transition carries does
    /// not have the epoch that the transition closes: neither can name the other.
    pub(super) closed: Vec<Closed>,
    pub(super) state: Vec<u8>,
}

const S_VERSION: u64 = 1;
const S_REPO: u64 = 2;
const S_BRANCH: u64 = 3;
const S_EPOCH: u64 = 4;
const S_FRONTIER: u64 = 5;
const S_COVERED: u64 = 6;
const S_STATE: u64 = 7;
const S_CLOSED: u64 = 8;
const S_VERSION_VAL: u64 = 0;

/// `CommitId || ContentId || clock (u64, big-endian)`.
const COVERED_LEN: usize = 72;

/// `epoch (u64, big-endian) || topic digest || ContentId`.
const CLOSED_LEN: usize = 72;

impl Snapshot {
    /// The frontier the state is current at.
    pub fn label(&self) -> &FrontierLabel {
        &self.label
    }

    /// The bytes [`super::Apply::save`] produced.
    pub fn state(&self) -> &[u8] {
        &self.state
    }

    /// Canonical CBOR.
    pub fn encode(&self) -> Vec<u8> {
        let frontier: Vec<u8> = self
            .label
            .frontier
            .iter()
            .flat_map(|c| *c.as_bytes())
            .collect();
        let mut covered = Vec::with_capacity(self.covered.len() * COVERED_LEN);
        for (id, c) in &self.covered {
            covered.extend_from_slice(id.as_bytes());
            covered.extend_from_slice(c.content.as_bytes());
            covered.extend_from_slice(&c.clock.to_be_bytes());
        }
        let mut closed = Vec::with_capacity(self.closed.len() * CLOSED_LEN);
        for c in &self.closed {
            closed.extend_from_slice(&c.epoch.0.to_be_bytes());
            closed.extend_from_slice(&c.topic);
            closed.extend_from_slice(c.transition.as_bytes());
        }
        enc_map(vec![
            (S_VERSION, enc_uint(S_VERSION_VAL)),
            (S_REPO, enc_bytes(self.label.repo.as_bytes())),
            (S_BRANCH, enc_bytes(self.label.branch.as_bytes())),
            (S_EPOCH, enc_uint(self.label.epoch.0)),
            (S_FRONTIER, enc_bytes(&frontier)),
            (S_COVERED, enc_bytes(&covered)),
            (S_STATE, enc_bytes(&self.state)),
            (S_CLOSED, enc_bytes(&closed)),
        ])
    }

    /// Decode and validate (fail-closed). The caller bounds `bytes`; nothing
    /// larger than a small multiple of it is allocated.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let limits = Limits {
            max_str_len: bytes.len(),
            ..Limits::default()
        };
        let mut r = Reader::new(bytes, limits);
        let mut version = None;
        let mut repo = None;
        let mut branch = None;
        let mut epoch = None;
        let mut frontier = None;
        let mut covered = None;
        let mut state = None;
        let mut closed = None;
        read_struct_map(&mut r, |r, key| {
            match key {
                S_VERSION => version = Some(r.uint()?),
                S_REPO => repo = Some(RepoId::from_bytes(r.bytes_fixed()?)),
                S_BRANCH => branch = Some(BranchId::from_bytes(r.bytes_fixed()?)),
                S_EPOCH => epoch = Some(Epoch(r.uint()?)),
                S_FRONTIER => frontier = Some(decode_frontier(r.bytes()?)?),
                S_COVERED => covered = Some(decode_covered(r.bytes()?)?),
                S_STATE => state = Some(r.bytes()?.to_vec()),
                S_CLOSED => closed = Some(decode_closed(r.bytes()?)?),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        r.finish()?;
        if version != Some(S_VERSION_VAL) {
            return Err(Error::Schema("snapshot version"));
        }
        let frontier: BTreeSet<ContentId> = frontier.ok_or(Error::Schema("missing frontier"))?;
        let covered = covered.ok_or(Error::Schema("missing covered commits"))?;
        check_covered(&frontier, &covered)?;
        let epoch = epoch.ok_or(Error::Schema("missing epoch"))?;
        let snapshot = Snapshot {
            label: FrontierLabel {
                repo: repo.ok_or(Error::Schema("missing repo"))?,
                branch: branch.ok_or(Error::Schema("missing branch"))?,
                epoch,
                frontier,
            },
            covered,
            closed: closed.ok_or(Error::Schema("missing closed epochs"))?,
            state: state.ok_or(Error::Schema("missing state"))?,
        };
        if !snapshot.covered.is_empty() {
            snapshot.check_closed(epoch)?;
        }
        Ok(snapshot)
    }

    /// Whether the list of closed epochs can be the one of a branch in `epoch`: it
    /// starts with epoch 0, unless that is `epoch`, and has only earlier ones.
    // preflight-allow: guard-untested — private; tested through `decode` and `open_snapshot`
    pub(super) fn check_closed(&self, epoch: Epoch) -> Result<()> {
        let mut epochs = self.closed.iter().map(|c| c.epoch);
        let starts = epochs.next().unwrap_or(epoch) == Epoch::ZERO;
        if !starts || self.closed.last().is_some_and(|c| c.epoch >= epoch) {
            return Err(Error::Schema("closed epochs do not lead to this one"));
        }
        Ok(())
    }
}

fn decode_frontier(bytes: &[u8]) -> Result<BTreeSet<ContentId>> {
    let (chunks, rest) = bytes.as_chunks::<32>();
    if !rest.is_empty() {
        return Err(Error::Malformed("frontier length"));
    }
    if chunks.windows(2).any(|w| w[1] <= w[0]) {
        return Err(Error::NonCanonical("frontier not strictly ascending"));
    }
    Ok(chunks.iter().map(|c| ContentId::from_bytes(*c)).collect())
}

fn decode_covered(bytes: &[u8]) -> Result<BTreeMap<CommitId, Covered>> {
    let mut out = BTreeMap::new();
    let mut last: Option<CommitId> = None;
    let mut chunks = bytes.chunks_exact(COVERED_LEN);
    for entry in &mut chunks {
        let word = |at: usize| -> [u8; 32] { entry[at..at + 32].try_into().expect("32 bytes") };
        let id = CommitId::from_bytes(word(0));
        if last.is_some_and(|l| id <= l) {
            return Err(Error::NonCanonical(
                "covered commits not strictly ascending",
            ));
        }
        last = Some(id);
        let clock = u64::from_be_bytes(entry[64..].try_into().expect("8 bytes"));
        if clock == 0 {
            return Err(Error::Malformed("covered commit with clock 0"));
        }
        out.insert(
            id,
            Covered {
                content: ContentId::from_bytes(word(32)),
                clock,
            },
        );
    }
    if !chunks.remainder().is_empty() {
        return Err(Error::Malformed("covered commits length"));
    }
    Ok(out)
}

fn decode_closed(bytes: &[u8]) -> Result<Vec<Closed>> {
    let (chunks, rest) = bytes.as_chunks::<CLOSED_LEN>();
    if !rest.is_empty() {
        return Err(Error::Malformed("closed epochs length"));
    }
    let word = |entry: &[u8; CLOSED_LEN], at: usize| -> [u8; 32] {
        entry[at..at + 32].try_into().expect("32 bytes")
    };
    let closed: Vec<Closed> = chunks
        .iter()
        .map(|entry| Closed {
            epoch: Epoch(u64::from_be_bytes(entry[..8].try_into().expect("8 bytes"))),
            topic: word(entry, 8),
            transition: ContentId::from_bytes(word(entry, 40)),
        })
        .collect();
    if closed.windows(2).any(|w| w[1].epoch <= w[0].epoch) {
        return Err(Error::NonCanonical("closed epochs not strictly ascending"));
    }
    Ok(closed)
}

/// Every frontier commit is covered, and one content has one clock.
fn check_covered(
    frontier: &BTreeSet<ContentId>,
    covered: &BTreeMap<CommitId, Covered>,
) -> Result<()> {
    if covered.is_empty() {
        return Ok(());
    }
    let mut clocks: BTreeMap<ContentId, u64> = BTreeMap::new();
    for c in covered.values() {
        if *clocks.entry(c.content).or_insert(c.clock) != c.clock {
            return Err(Error::Schema("one covered commit with two clocks"));
        }
    }
    if frontier.is_empty() || !frontier.iter().all(|c| clocks.contains_key(c)) {
        return Err(Error::Schema("frontier commit is not covered"));
    }
    Ok(())
}
