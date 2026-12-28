//! Replaying a branch into a **SPARQL-CRDT dataset** (feature `crdt`).
//!
//! One branch replicates one `sparq-crdt` dataset. This module is the boundary
//! between the two crates, and it is thin on purpose:
//!
//! * The payload of a delta commit is exactly the canonical bytes of one
//!   [`DeltaEnvelope`]. They are never re-encoded: what the author's signature
//!   covers is what the CRDT decodes.
//! * The dataset is [`dataset_id`], derived from the repository and the branch, so
//!   an envelope of another branch is refused.
//! * The CRDT's membership epoch is the branch epoch. An envelope is decoded
//!   against the epoch of the commit that carries it, not the current one, so that
//!   a replica starting from the full history accepts what the others accepted.
//! * [`CrdtDataset`] implements [`Apply`], so [`Materialized`] keeps the state in
//!   step with a [`Repo`], also when a transition takes commits out of the history.
//!
//! ## Who may do what
//!
//! A publisher of the branch may write under any CRDT replica id, and remove any
//! quad. Encryption and signatures keep others out; they do not police members. A
//! member that reuses a dot or an envelope identity for something else is refused in
//! the same way everywhere as long as replicas hold the full history. Replicas that
//! pruned at different points may then keep different ones.
//!
//! ## Writing
//!
//! Compile the edit against [`CrdtDataset::state`], give it dots with a
//! [`sparq_crdt::Replica`], and put `envelope.encode()` into [`Repo::draft`]:
//!
//! ```no_run
//! # use sparq_crdt::{quad::CanonicalQuad, Replica};
//! # use sparq_e2ee_ng::{crdt::CrdtDataset, repo::{Materialized, Repo}};
//! # fn f(repo: &Repo, m: &Materialized<CrdtDataset>, replica: &mut Replica, quad: CanonicalQuad)
//! #     -> Result<(), Box<dyn std::error::Error>> {
//! let delta = m.state().state().prepare([quad], []);
//! let envelope = replica.commit(delta)?;
//! let draft = repo.draft(vec![envelope.encode()])?;
//! # Ok(()) }
//! ```
//!
//! If the commit ends up in [`Report::superseded`], [`sparq_crdt::Replica::reissue`]
//! makes a new envelope with the same dots for the new epoch.
//!
//! [`Materialized`]: crate::repo::Materialized
//! [`Repo`]: crate::repo::Repo
//! [`Repo::draft`]: crate::repo::Repo::draft
//! [`Report::superseded`]: crate::repo::Report::superseded

use crate::ids::{BranchId, Epoch, RepoId};
use crate::repo::{Apply, FrontierLabel, ReplayCommit, Snapshot, MAX_OPERATION_LEN};
use sparq_crdt::codec::b64url_encode;
use sparq_crdt::{
    envelope_hash, Admission, CausalSummary, CrdtError, DatasetId, DatasetState, DeltaEnvelope,
    EnvelopeId, Limits,
};
use std::collections::BTreeMap;

/// Start of every [`dataset_id`].
const DATASET_PREFIX: &str = "urn:jeswr:w3id:e2ee-ng:draft:2026-07:dataset:";

/// The CRDT dataset that a branch replicates:
/// `urn:jeswr:w3id:e2ee-ng:draft:2026-07:dataset:<repo>:<branch>`, with both ids
/// in unpadded base64url.
///
/// It names the repository and the branch, so it must not be sent to a relay in
/// clear. IRIs minted for blank nodes contain it.
pub fn dataset_id(repo: &RepoId, branch: &BranchId) -> DatasetId {
    let (repo, branch) = (
        b64url_encode(repo.as_bytes()),
        b64url_encode(branch.as_bytes()),
    );
    DatasetId::new(&format!("{DATASET_PREFIX}{repo}:{branch}")).expect("a valid absolute IRI")
}

/// The limits a delta envelope has to respect. Part of the format, like the
/// `MAX_*` constants of [`crate::repo`]: every replica skips the envelopes that
/// exceed them, so they are spelled out here and not taken from a default.
///
/// The snapshot fields are open. A snapshot is bounded in bytes when its object is
/// opened, and one that this replica saved must always load again.
pub const DELTA_LIMITS: Limits = Limits {
    max_envelope_bytes: MAX_OPERATION_LEN,
    max_adds: 65_536,
    max_removes: 65_536,
    max_dots_per_remove: 1024,
    max_quad_bytes: 16 * 1024,
    max_clock_entries: 4096,
    max_cloud_dots: 65_536,
    max_hello_bytes: 1 << 20,
    max_snapshot_bytes: usize::MAX,
    max_store_entries: usize::MAX,
    max_dots_per_quad: usize::MAX,
};

const SNAPSHOT_LIMITS: Limits = Limits {
    max_clock_entries: usize::MAX,
    max_cloud_dots: usize::MAX,
    ..DELTA_LIMITS
};

/// The state of one branch: the join of the deltas of all commits that count.
#[derive(Debug, Clone)]
pub struct CrdtDataset {
    dataset: DatasetId,
    state: DatasetState,
    frontier: CausalSummary,
    /// Of the envelopes since the last restore. The ones below a snapshot are
    /// known by identity only.
    hashes: BTreeMap<EnvelopeId, [u8; 32]>,
}

impl CrdtDataset {
    /// The empty dataset of a branch.
    pub fn new(repo: &RepoId, branch: &BranchId) -> Self {
        CrdtDataset {
            dataset: dataset_id(repo, branch),
            state: DatasetState::new(),
            frontier: CausalSummary::new(),
            hashes: BTreeMap::new(),
        }
    }

    /// The CRDT dataset id.
    pub fn dataset(&self) -> &DatasetId {
        &self.dataset
    }

    /// The visible quads and their causal context.
    pub fn state(&self) -> &DatasetState {
        &self.state
    }

    /// The envelopes in the state.
    pub fn frontier(&self) -> &CausalSummary {
        &self.frontier
    }

    /// Decode the payload of a commit of `epoch` as every replica will. An author
    /// can check a payload with it before sealing: one that fails is skipped by
    /// all.
    pub fn decode(&self, epoch: Epoch, payload: &[u8]) -> Result<DeltaEnvelope, CrdtError> {
        let admission = Admission::new(self.dataset.clone(), epoch.0);
        DeltaEnvelope::decode(payload, &admission, &DELTA_LIMITS)
    }
}

impl Apply for CrdtDataset {
    type Error = CrdtError;

    fn restore(&mut self, base: Option<&Snapshot>) -> Result<(), CrdtError> {
        self.hashes.clear();
        let Some(base) = base else {
            self.state = DatasetState::new();
            self.frontier = CausalSummary::new();
            return Ok(());
        };
        let admission = Admission::new(self.dataset.clone(), base.label().epoch.0);
        let snapshot = sparq_crdt::Snapshot::decode(base.state(), &admission, &SNAPSHOT_LIMITS)?;
        self.state = DatasetState::from(&snapshot);
        self.frontier = snapshot.frontier().clone();
        Ok(())
    }

    fn apply(&mut self, commit: &ReplayCommit<'_>) -> Result<(), CrdtError> {
        let payload = match commit.payloads {
            [] => return Ok(()),
            [payload] => payload,
            _ => {
                return Err(CrdtError::Invalid {
                    what: "commit",
                    reason: "names more than one operation object".into(),
                })
            }
        };
        let envelope = self.decode(commit.epoch, payload)?;
        let (id, hash) = (envelope.id(), envelope_hash(payload));
        if self.frontier.contains(&id) {
            return match self.hashes.get(&id) {
                Some(known) if *known != hash => Err(CrdtError::ConflictingEnvelope {
                    origin: id.replica().to_base64url(),
                    sequence: id.counter(),
                }),
                _ => Ok(()),
            };
        }
        self.state.apply(&envelope)?;
        self.frontier.insert(id.clone());
        self.hashes.insert(id, hash);
        Ok(())
    }

    fn save(&self, label: &FrontierLabel) -> Result<Vec<u8>, CrdtError> {
        let (state, frontier) = (&self.state, self.frontier.clone());
        let (context, store) = (state.context().clone(), state.store().clone());
        // Stability is for the CRDT's own sync protocol, which a branch does not
        // use.
        let stability = CausalSummary::new();
        let (dataset, epoch) = (self.dataset.clone(), label.epoch.0);
        sparq_crdt::Snapshot::new(dataset, epoch, context, store, frontier, stability)
            .map(|snapshot| snapshot.encode())
    }
}
