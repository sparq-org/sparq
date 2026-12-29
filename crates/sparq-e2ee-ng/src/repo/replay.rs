//! Deterministic replay of a branch history into an application state.

use super::{FrontierLabel, ReplayCommit, Repo, Snapshot};
use crate::error::{Error, Result};
use crate::ids::{CommitId, ContentId, Epoch};
use std::collections::BTreeSet;

/// A state that commits are replayed into.
///
/// Replay always happens in the same order, so the result is a function of the
/// history even if `apply` is order-sensitive. Pruning is not: a commit that
/// arrives after a [`Snapshot`] was taken is applied on top of it, whatever its
/// place in the order would have been. If snapshots are used, causally unrelated
/// commits must therefore commute, as CRDT deltas do.
pub trait Apply {
    /// Why a commit's payloads, or a snapshot, were refused.
    type Error;

    /// Start over, from `base` or from the empty state.
    fn restore(&mut self, base: Option<&Snapshot>) -> core::result::Result<(), Self::Error>;

    /// Apply all payloads of one commit, or fail and change **nothing**. The
    /// verdict must depend only on the state and the commit, not on a local limit:
    /// a commit that fails is skipped for good.
    fn apply(&mut self, commit: &ReplayCommit<'_>) -> core::result::Result<(), Self::Error>;

    /// Serialize the state for a snapshot with this label. `restore` accepts
    /// the result.
    fn save(&self, label: &FrontierLabel) -> core::result::Result<Vec<u8>, Self::Error>;
}

impl Repo {
    /// The snapshot that a transition should carry, by the history here.
    ///
    /// A snapshot is a claim by its author. Admission never looks at it, but whoever
    /// [starts from it](Self::join_transition) takes over all that it says. So a replica that
    /// has the history should compare the two and report a difference. They are equal if the
    /// admin's replica is honest and works as this one does. If this replica started from a
    /// snapshot itself, or pruned, it can only tell what changed since then. A member that
    /// gives one identity to two deltas can then cause a difference, too.
    ///
    /// Replaces what `state` holds by the state that the transition closes its epoch with. The
    /// outer error is that the transition does not count, or that the base snapshot is not
    /// older. The inner one is about `state`.
    pub fn expected_snapshot<S: Apply>(
        &self,
        transition: &CommitId,
        state: &mut S,
    ) -> Result<core::result::Result<Snapshot, S::Error>> {
        let (mut snapshot, below) = self.carried_by(transition)?;
        let mut replay = || {
            state.restore(self.base().0)?;
            let commits = self.replay().filter(|next| below.contains(&next.content));
            for commit in commits.filter_map(|next| next.commit.ok()) {
                // One that is refused is skipped, as in `Materialized::update`.
                state.apply(&commit).ok();
            }
            state.save(&snapshot.label)
        };
        Ok(replay().map(|state| {
            snapshot.state = state;
            snapshot
        }))
    }
}

/// Why a commit that counts changed nothing in the state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skipped<E> {
    /// Its operation objects are the signed ones, but cannot be read.
    Unreadable(Error),
    /// The state refused its payloads.
    Refused(E),
}

/// A state together with the frontier it is current at.
///
/// A commit whose payloads cannot be read, or are refused by the state, stays in
/// the history, and its descendants still count: it is skipped, on every replica
/// alike, and reported by [`Self::skipped`].
#[derive(Debug, Clone)]
pub struct Materialized<S: Apply> {
    state: S,
    /// `None` until the first successful [`Self::update`].
    label: Option<FrontierLabel>,
    base: BTreeSet<ContentId>,
    /// The epoch of that base.
    base_epoch: Epoch,
    applied: Vec<(ContentId, Epoch)>,
    skipped: Vec<(CommitId, Skipped<S::Error>)>,
}

impl<S: Apply> Materialized<S> {
    /// Wrap `state`, whose contents the first update replaces.
    pub fn new(state: S) -> Self {
        Materialized {
            state,
            label: None,
            base: BTreeSet::new(),
            base_epoch: Epoch(0),
            applied: Vec::new(),
            skipped: Vec::new(),
        }
    }

    /// Bring the state to the current frontier of `repo`. Only new commits are
    /// applied if they all come last in the order; otherwise the replay starts
    /// over from the base snapshot.
    ///
    /// An error means the base snapshot could not be restored. The state is then
    /// undefined and has no label until an update succeeds.
    pub fn update(&mut self, repo: &Repo) -> core::result::Result<(), S::Error> {
        let label = repo.label();
        let (snapshot, frontier) = repo.base();
        // Whether the state contains the base, and nothing older that the base does not
        // contain. An empty base that is new is none that was applied: what the state
        // holds then has to go.
        let applied = |c: &ContentId| self.applied.iter().any(|(a, _)| a == c);
        let below = |c: &ContentId| repo.is_below_base(c, self.base_epoch);
        let moved_on =
            !frontier.is_empty() && frontier.iter().all(applied) && self.base.iter().all(below);
        let has_base = self.label.is_some() && (*frontier == self.base || moved_on);
        // What is applied beyond the base has to be how the replay starts.
        let mut rest = repo.replay();
        let continues = has_base
            && self
                .applied
                .iter()
                .filter(|(c, epoch)| !repo.is_below_base(c, *epoch))
                .all(|(c, _)| rest.next().is_some_and(|next| next.content == *c));
        if !continues {
            self.label = None;
            self.applied.clear();
            self.skipped.clear();
            self.state.restore(snapshot)?;
            rest = repo.replay();
        }
        self.applied
            .retain(|(c, epoch)| !repo.is_below_base(c, *epoch));
        for next in rest {
            let applied = match &next.commit {
                Ok(commit) => self.state.apply(commit).map_err(Skipped::Refused),
                Err(e) => Err(Skipped::Unreadable((*e).clone())),
            };
            if let Err(why) = applied {
                self.skipped.push((next.id, why));
            }
            self.applied.push((next.content, next.epoch));
        }
        self.base = frontier.clone();
        self.base_epoch = snapshot.map_or(Epoch(0), |s| s.label().epoch);
        self.label = Some(label);
        Ok(())
    }

    /// The state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// What the state is current at; `None` before the first update.
    pub fn label(&self) -> Option<&FrontierLabel> {
        self.label.as_ref()
    }

    /// Commits that were skipped since the last full replay.
    pub fn skipped(&self) -> &[(CommitId, Skipped<S::Error>)] {
        &self.skipped
    }

    /// A snapshot of this state, for [`Repo::prune`] or to publish with a commit
    /// whose parents are exactly this frontier. The outer error is about the
    /// frontier (empty, or not one that counts in `repo`), the inner one about
    /// saving the state.
    pub fn snapshot(&self, repo: &Repo) -> Result<core::result::Result<Snapshot, S::Error>> {
        let label = self
            .label
            .as_ref()
            .ok_or(Error::Schema("state has no frontier"))?;
        match self.state.save(label) {
            Ok(state) => repo.snapshot_at(label, state).map(Ok),
            Err(e) => Ok(Err(e)),
        }
    }

    /// The snapshot for a transition drafted at this frontier. Someone who joins
    /// there gets this state as the start of the next epoch, and none of the
    /// commits behind it.
    ///
    /// The outer error is that this state is not at the frontier of `repo`, the inner
    /// one is about saving it.
    pub fn transition_snapshot(
        &self,
        repo: &Repo,
    ) -> Result<core::result::Result<Snapshot, S::Error>> {
        if self.label != Some(repo.label()) {
            return Err(Error::Schema("state is not at the frontier of the repo"));
        }
        let mut snapshot = repo.transition_snapshot(Vec::new());
        Ok(self.state.save(&snapshot.label).map(|state| {
            snapshot.state = state;
            snapshot
        }))
    }
}
