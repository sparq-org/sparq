//! One durable replica: a [`DatasetState`] with the [`Journal`] and
//! [`Snapshot`] it recovers from.
//!
//! The journal is the commit point (`CRDT-UPD-1`, `CRDT-WIRE-1`): an envelope
//! is fully validated, then journalled, then applied in memory, so a crash at
//! any point recovers either all of it or none of it. Dot counters and journal
//! sequences are not stored separately. Each allocation takes the next value
//! above everything this replica has observed of itself, and the envelope that
//! records it is durable before the caller can publish it (`CRDT-DOT-1`).
//!
//! The journal also holds the current membership epoch, so
//! [`Replica::advance_epoch`] is one atomic file replacement. A snapshot of an
//! earlier epoch stays valid for local recovery.

use crate::envelope::{Admission, DeltaEnvelope, Limits, MAX_SEQUENCE_GAP};
use crate::id::{next_after, Dot, EnvelopeId, ReplicaId};
use crate::journal::{write_snapshot_file, AppendOutcome, Journal, Snapshot};
use crate::load::Load;
use crate::quad::CanonicalQuad;
use crate::state::{seal_parts, DatasetState, LocalDelta};
use crate::summary::CausalSummary;
use crate::sync::SyncHello;
use crate::CrdtError;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

const JOURNAL_FILE: &str = "journal.log";
const SNAPSHOT_FILE: &str = "state.snapshot";
#[cfg(not(target_family = "wasm"))]
const LOCK_FILE: &str = "replica.lock";

/// The exclusive advisory lock on a replica directory. The operating system
/// releases it when the process ends, however it ends, so the file may stay.
/// It must not be deleted while a replica is open: the holder keeps its lock on
/// the deleted file, and a second opener would lock a new one.
#[derive(Debug)]
struct DirLock(File);

impl DirLock {
    #[cfg(target_family = "wasm")]
    fn acquire(_dir: &Path) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    #[cfg(not(target_family = "wasm"))]
    fn acquire(dir: &Path) -> io::Result<Self> {
        let path = dir.join(LOCK_FILE);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        match fs4::FileExt::try_lock(&file) {
            Ok(()) => Ok(DirLock(file)),
            Err(fs4::TryLockError::WouldBlock) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("{} is locked: the replica is already open", path.display()),
            )),
            Err(fs4::TryLockError::Error(e)) => Err(e),
        }
    }
}

impl Drop for DirLock {
    fn drop(&mut self) {
        // Closing alone would leave the lock with a child process that has
        // been forked but has not yet dropped its copy of the descriptor.
        #[cfg(not(target_family = "wasm"))]
        let _ = fs4::FileExt::unlock(&self.0);
    }
}

/// The loads of the causal context and of the frontier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Loads {
    context: Load,
    frontier: Load,
}

impl Loads {
    fn of(id: &ReplicaId, context: &CausalSummary, frontier: &CausalSummary) -> Self {
        Loads {
            context: Load::of(context, id, frontier),
            frontier: Load::of(frontier, id, frontier),
        }
    }
}

/// A crash-recovering replica of one dataset in one membership epoch.
///
/// The replica holds an exclusive lock on its directory. Do not copy a
/// directory and open both copies under one [`ReplicaId`]: that forks the
/// counter lineage (`CRDT-DOT-1`), and no lock can see it. Network file systems
/// with unreliable advisory locks are not supported.
#[derive(Debug)]
pub struct Replica {
    id: ReplicaId,
    limits: Limits,
    snapshot_path: PathBuf,
    journal: Journal,
    state: DatasetState,
    /// Envelopes incorporated through the journal or through a snapshot.
    frontier: CausalSummary,
    stability: CausalSummary,
    loads: Loads,
    _lock: DirLock,
}

impl Replica {
    /// Opens the replica stored in the existing directory `dir`, creating its
    /// files on first use, and recovers the state from the last snapshot plus
    /// the journal records after it.
    ///
    /// `admission` names the epoch the replica is in. If that is not the one it
    /// was last advanced to, the error is a [`CrdtError::WrongEpoch`] whose
    /// `found` is.
    ///
    /// A replica that is already open, here or in another process, gives an
    /// [`io::ErrorKind::WouldBlock`] error.
    ///
    /// Fails closed when the two files do not fit together, that is when the
    /// journal is missing, or was compacted into a snapshot that is not there.
    /// If a replica's directory is lost, open the replacement under a **new**
    /// `id` (`CRDT-DOT-1`).
    pub fn open(
        dir: &Path,
        id: ReplicaId,
        admission: Admission,
        limits: Limits,
    ) -> Result<Self, CrdtError> {
        let journal_path = dir.join(JOURNAL_FILE);
        let snapshot_path = dir.join(SNAPSHOT_FILE);
        let lock = DirLock::acquire(dir)?;
        let mismatch = |reason: &str| CrdtError::Invalid {
            what: "replica directory",
            reason: reason.into(),
        };
        let mut state = DatasetState::new();
        let mut covered = CausalSummary::new();
        let mut stability = CausalSummary::new();
        if snapshot_path.try_exists()? {
            if !journal_path.try_exists()? {
                return Err(mismatch("there is a snapshot but no journal"));
            }
            let bytes = std::fs::read(&snapshot_path)?;
            let snapshot =
                match Snapshot::decode_with(&bytes, &admission, &limits, Admission::check_recorded)
                {
                    // The journal is at least as far on, so let it name the epoch.
                    Err(e @ CrdtError::WrongEpoch { .. }) => {
                        return Err(Journal::open(&journal_path, admission, limits)
                            .err()
                            .unwrap_or(e));
                    }
                    decoded => decoded?,
                };
            state = DatasetState::from(&snapshot);
            covered = snapshot.frontier().clone();
            // Stability is relative to one epoch's members.
            if snapshot.epoch() == admission.epoch {
                stability = snapshot.stability().clone();
            }
        }
        let journal = Journal::replay(&journal_path, admission, limits.clone(), |envelope| {
            state.apply(&envelope)
        })?;
        if !covered.includes(journal.pruned()) {
            return Err(mismatch(
                "the journal was compacted into a snapshot that is missing or older",
            ));
        }
        let mut frontier = covered;
        frontier.union(journal.frontier());
        let loads = Loads::of(&id, state.context(), &frontier);
        Ok(Replica {
            loads,
            id,
            limits,
            snapshot_path,
            journal,
            state,
            frontier,
            stability,
            _lock: lock,
        })
    }

    /// This replica's identifier.
    pub fn id(&self) -> &ReplicaId {
        &self.id
    }

    /// The dataset and membership epoch this replica admits.
    pub fn admission(&self) -> &Admission {
        self.journal.admission()
    }

    /// The current state: visible quads, observed dots, causal context, and
    /// [`DatasetState::prepare`].
    pub fn state(&self) -> &DatasetState {
        &self.state
    }

    /// The exact set of envelopes incorporated so far (`CRDT-JOURNAL-1`),
    /// which is what to announce in a [`crate::SyncHello`].
    pub fn frontier(&self) -> &CausalSummary {
        &self.frontier
    }

    /// The journal sequence the next [`Replica::commit`] will use, so that
    /// skolem IRIs can be minted before it. Receiving envelopes does not
    /// change it. Errors once the sequence space is exhausted.
    pub fn next_sequence(&self) -> Result<u64, CrdtError> {
        next_after(self.frontier.max_counter(&self.id))
    }

    /// Commits a local edit: allocates the next journal sequence and one fresh
    /// dot per added quad, journals the envelope, applies it, and returns it
    /// for publication. An empty delta commits a no-op record (`CRDT-WIRE-2`).
    ///
    /// `delta` comes from [`DatasetState::prepare`] on this replica's state.
    /// Envelopes received in between are concurrent with the edit. To give
    /// successive local edits serial semantics, prepare each one after the
    /// previous commit.
    ///
    /// On an error nothing has changed, with one exception:
    /// [`CrdtError::Io`] leaves the outcome open. The replica then refuses
    /// further writes, and reopening it shows whether the edit was committed.
    ///
    /// Peers cannot stop a replica from committing by filling its causal
    /// context: see [`crate::DATA_RESERVE_DIVISOR`]. An edit too large for one
    /// envelope is still [`CrdtError::Oversized`], and one that adds more than
    /// the state may hold is [`CrdtError::AtCapacity`].
    pub fn commit(&mut self, delta: LocalDelta) -> Result<DeltaEnvelope, CrdtError> {
        let envelope = self.seal(delta)?;
        self.commit_sealed(&envelope)?;
        Ok(envelope)
    }

    /// Builds and fully validates the envelope [`Replica::commit`] would
    /// commit, without any effect. The sequence and dots are not reserved: the
    /// next step on this replica must be [`Replica::commit_sealed`], or the
    /// envelope must be dropped.
    pub(crate) fn seal(&self, delta: LocalDelta) -> Result<DeltaEnvelope, CrdtError> {
        let id = EnvelopeId::new(self.id.clone(), self.next_sequence()?)?;
        let envelope = delta.seal(&self.state, self.admission(), &id, 0, &self.limits)?;
        self.check_limits(&envelope)?;
        Ok(envelope)
    }

    /// Journals and applies an envelope from [`Replica::seal`]. Everything but
    /// I/O has been checked there.
    pub(crate) fn commit_sealed(&mut self, envelope: &DeltaEnvelope) -> Result<(), CrdtError> {
        self.journal
            .append_decoded(envelope.id(), &envelope.encode())?;
        self.incorporate(envelope);
        Ok(())
    }

    /// The state, and the journal to look envelopes up in at the same time.
    #[cfg(feature = "origin-update")]
    pub(crate) fn state_and_journal(&mut self) -> (&DatasetState, &mut Journal) {
        (&self.state, &mut self.journal)
    }

    /// The canonical bytes of one journalled envelope, `None` if it is unknown
    /// or pruned.
    pub(crate) fn envelope_bytes(&mut self, id: &EnvelopeId) -> Result<Option<Vec<u8>>, CrdtError> {
        self.journal.get(id)
    }

    /// Commits an envelope of this replica from an **earlier** epoch again,
    /// under the next sequence and the current epoch, with the same dots. Use
    /// it for a change the group had not accepted when the epoch moved on:
    /// peers now refuse the original.
    ///
    /// The dots still name the same additions, so a peer that has seen the
    /// original, or anything that superseded it, is not confused by the copy,
    /// and nothing changes here except the journal and the frontier.
    ///
    /// Reissue **every** envelope the group had not accepted, removals too, in
    /// their original order. If one adds a quad and a later one removes it
    /// again, a copy of the first alone leaves the quad visible at the peers and
    /// absent here, until they join a snapshot.
    ///
    /// Reissuing is enough only for a few envelopes. A copy has a new sequence,
    /// and the old one is never served again, so peers that did not get the
    /// original keep a gap there. Once the originals they lack and all later
    /// envelopes of this replica, copies included, exceed [`MAX_SEQUENCE_GAP`],
    /// they refuse the rest as [`CrdtError::AtCapacity`], new edits too. They
    /// must then join a [`Replica::snapshot`] of this replica, or of one that has
    /// the originals. That delivers everything at once, with or without
    /// reissuing.
    ///
    /// Fails if `id` is not this replica's, is of the current epoch, or is no
    /// longer in the journal. So until the group has an envelope, keep it out of
    /// [`Replica::checkpoint`]'s `prunable`, and best all later ones of this
    /// replica with it: pruning around a gap is limited.
    pub fn reissue(&mut self, id: &EnvelopeId) -> Result<DeltaEnvelope, CrdtError> {
        let refuse = |reason: &str| CrdtError::Invalid {
            what: "envelope to reissue",
            reason: reason.into(),
        };
        if id.replica() != &self.id {
            return Err(refuse("was not committed by this replica"));
        }
        let bytes = self
            .envelope_bytes(id)?
            .ok_or_else(|| refuse("is not in the journal"))?;
        let original = DeltaEnvelope::decode_with(
            &bytes,
            self.admission(),
            &self.limits,
            Admission::check_recorded,
        )?;
        if original.epoch() == self.admission().epoch {
            return Err(refuse("is of the current epoch, so peers still accept it"));
        }
        let copy = seal_parts(
            &self.state,
            self.admission(),
            &EnvelopeId::new(self.id.clone(), self.next_sequence()?)?,
            &self.limits,
            original.basis().clone(),
            original.adds().to_vec(),
            original.removes().to_vec(),
        )?;
        self.check_limits(&copy)?;
        self.commit_sealed(&copy)?;
        Ok(copy)
    }

    /// Moves this replica to membership epoch `new`, which must be later than
    /// the current one. Durable on return; a crash before that leaves the
    /// replica in one epoch or the other, and on an [`CrdtError::Io`] error
    /// reopening it shows which.
    ///
    /// The state, the frontier and the journal are kept, and a [`LocalDelta`]
    /// prepared before the call can still be committed after it. From now on
    /// envelopes and snapshots of any other epoch are refused, and commits
    /// carry the new epoch.
    ///
    /// Envelopes journalled before the call are no longer served, because peers
    /// in the new epoch refuse them. A peer that missed one catches up by
    /// advancing too and joining a [`Replica::snapshot`]. It has to if it missed
    /// many: see [`MAX_SEQUENCE_GAP`]. An envelope of this
    /// replica that the group had not accepted can be
    /// [reissued](Replica::reissue). [`Replica::checkpoint`] prunes old
    /// envelopes like any others.
    ///
    /// Causal stability starts again from nothing, since it is relative to the
    /// members of one epoch. Agreeing on the epoch and its members is outside
    /// this crate.
    pub fn advance_epoch(&mut self, new: u64) -> Result<(), CrdtError> {
        let old = self.admission().epoch;
        let outcome = self.journal.advance_epoch(new);
        // The journal can have moved on and still report that the last sync
        // failed.
        if self.admission().epoch != old {
            self.stability = CausalSummary::new();
        }
        outcome
    }

    /// Validates, journals, and applies one envelope from a peer. Arrival
    /// order does not matter, and a repeated envelope is a
    /// [`AppendOutcome::Duplicate`].
    ///
    /// Rejected without any change (`CRDT-WIRE-4`, `CRDT-UPD-RETRY-1`):
    /// anything [`DeltaEnvelope::decode`] rejects; a known identity with
    /// different bytes; a dot live here under another quad; and a dot of this
    /// replica that it has no record of ([`CrdtError::UncertainLineage`]).
    ///
    /// [`CrdtError::AtCapacity`] is not a rejection but a "not now": the state
    /// would outgrow what a snapshot, the `basis` of a commit or a [`SyncHello`]
    /// may hold, or the envelope is more than [`MAX_SEQUENCE_GAP`] ahead of the
    /// earlier ones of its origin. Nothing has changed, and the envelope is not
    /// in the frontier, so peers will offer it again; the error's docs say when
    /// that is not enough. An envelope that arrives
    /// after all it depends on, from a replica known here, is never deferred for
    /// the sake of the causal context or the frontier.
    ///
    /// An identity known only through a snapshot also reports `Duplicate`: its
    /// bytes are gone, so they cannot be compared.
    pub fn receive(&mut self, canonical_bytes: &[u8]) -> Result<AppendOutcome, CrdtError> {
        let envelope = DeltaEnvelope::decode(canonical_bytes, self.admission(), &self.limits)?;
        let id = envelope.id();
        if self.frontier.contains(&id) {
            return match self.journal.get(&id)? {
                Some(known) if known != canonical_bytes => Err(CrdtError::ConflictingEnvelope {
                    origin: id.replica().to_base64url(),
                    sequence: id.counter(),
                }),
                _ => Ok(AppendOutcome::Duplicate),
            };
        }
        if envelope.origin() == &self.id {
            return Err(self.uncertain_lineage(envelope.sequence()));
        }
        // The basis contains the removed dots, so this covers them too.
        self.check_own_dots(envelope.basis())?;
        self.state.check(&envelope)?;
        self.check_limits(&envelope)?;
        self.journal.append_decoded(id, canonical_bytes)?;
        self.incorporate(&envelope);
        Ok(AppendOutcome::Appended)
    }

    /// Up to `max` journalled envelopes of the current epoch that `remote` is
    /// missing. A peer still missing envelopes after all of these needs a
    /// [`Replica::snapshot`].
    pub fn serve_missing(
        &mut self,
        remote: &CausalSummary,
        max: usize,
    ) -> Result<Vec<Vec<u8>>, CrdtError> {
        self.journal.serve_missing(remote, max)
    }

    /// Exports the full current state.
    pub fn snapshot(&self) -> Result<Snapshot, CrdtError> {
        self.snapshot_of(&self.state, &self.frontier, &self.stability)
    }

    /// Joins a peer's full state into this replica (`CRDT-JOURNAL-2`). The
    /// joined state is durable before it becomes visible. Refusals are those of
    /// [`Replica::receive`], [`CrdtError::AtCapacity`] included, and leave the
    /// replica unchanged.
    ///
    /// Join only snapshots of peers trusted to be honest: nothing in a snapshot
    /// shows which origin a dot or an envelope came from, so a forged one can
    /// remove any quad, use up the room of the frontier, and hide envelopes it
    /// does not contain: [`Replica::receive`] then takes them for duplicates.
    pub fn join_snapshot(&mut self, snapshot: &Snapshot) -> Result<(), CrdtError> {
        self.admission()
            .check(snapshot.dataset(), snapshot.epoch())?;
        self.check_own_dots(snapshot.context())?;
        let own_sequence = snapshot.frontier().max_counter(&self.id);
        if own_sequence > self.frontier.max_counter(&self.id) {
            return Err(self.uncertain_lineage(own_sequence));
        }
        let mut state = self.state.clone();
        state.join(&DatasetState::from(snapshot))?;
        let mut frontier = self.frontier.clone();
        frontier.union(snapshot.frontier());
        let loads = Loads::of(&self.id, state.context(), &frontier);
        self.check_loads(&loads)?;
        // Peers that keep to the bound themselves cannot cause a wider gap.
        for origin in frontier.cloud().iter().map(Dot::replica) {
            let (before, after) = (self.frontier.span(origin), frontier.span(origin));
            if after > before {
                check_gap(after)?;
            }
        }
        let mut stability = self.stability.clone();
        stability.union(snapshot.stability());
        self.persist(&self.snapshot_of(&state, &frontier, &stability)?)?;
        self.state = state;
        self.frontier = frontier;
        self.stability = stability;
        self.loads = loads;
        Ok(())
    }

    /// Writes the current state as this replica's durable snapshot, then drops
    /// the journalled envelopes in `prunable`, returning how many. Peers can no
    /// longer fetch dropped envelopes one by one, so pass what every peer
    /// already has (or an empty summary to keep everything); a peer that misses
    /// one afterwards needs a snapshot (`CRDT-JOURNAL-2`).
    ///
    /// Pass a contiguous run per origin, starting at its first envelope.
    /// Pruning around a gap costs one entry in the journal's header for each
    /// envelope after it, and [`Limits::max_cloud_dots`] bounds those. Beyond
    /// it, or if the state no longer fits a snapshot, the result is
    /// [`CrdtError::AtCapacity`]: nothing was pruned, and the replica works on.
    pub fn checkpoint(&mut self, prunable: &CausalSummary) -> Result<usize, CrdtError> {
        self.persist(&self.snapshot()?)?;
        self.journal.compact(prunable)
    }

    fn incorporate(&mut self, envelope: &DeltaEnvelope) {
        self.loads = self.loads_after(envelope);
        self.state.absorb(envelope);
        self.frontier.insert(envelope.id());
    }

    fn snapshot_of(
        &self,
        state: &DatasetState,
        frontier: &CausalSummary,
        stability: &CausalSummary,
    ) -> Result<Snapshot, CrdtError> {
        let Admission { dataset, epoch } = self.admission().clone();
        Snapshot::new(
            dataset,
            epoch,
            state.context().clone(),
            state.store().clone(),
            frontier.clone(),
            stability.clone(),
        )
    }

    /// Replaces the durable snapshot, but only by one that will load again:
    /// the journal records it covers may be dropped next.
    /// After a failed journal write it is unknown which epoch the journal is in
    /// on disk, and a snapshot of a later one could not be opened with it.
    fn persist(&self, snapshot: &Snapshot) -> Result<(), CrdtError> {
        self.journal.writable()?;
        Snapshot::decode(&snapshot.encode(), self.admission(), &self.limits)
            .map_err(CrdtError::or_at_capacity)?;
        write_snapshot_file(&self.snapshot_path, snapshot)
    }

    fn uncertain_lineage(&self, counter: u64) -> CrdtError {
        CrdtError::UncertainLineage {
            replica: self.id.to_base64url(),
            counter,
        }
    }

    /// Rejects a peer's data context that has seen dots of this replica which
    /// this replica does not know it minted.
    fn check_own_dots(&self, seen_by_peer: &CausalSummary) -> Result<(), CrdtError> {
        let seen = seen_by_peer.max_counter(&self.id);
        if seen > self.state.context().max_counter(&self.id) {
            return Err(self.uncertain_lineage(seen));
        }
        Ok(())
    }

    /// Defers an envelope after which the state would exceed a count limit that
    /// [`Snapshot::decode`] enforces, leave a later commit no room for data,
    /// leave no room for new replicas, or make the frontier too large to announce.
    fn check_limits(&self, envelope: &DeltaEnvelope) -> Result<(), CrdtError> {
        let context = self.state.context();
        // (live dots before, live dots after) for each quad the envelope touches.
        let mut touched: BTreeMap<&CanonicalQuad, (usize, usize)> = BTreeMap::new();
        let live = |quad| self.state.dots(quad).map_or(0, |dots| dots.len());
        for remove in envelope.removes() {
            let before = live(&remove.quad);
            let dots = self.state.dots(&remove.quad);
            let dropped = remove
                .dots
                .iter()
                .filter(|dot| dots.is_some_and(|dots| dots.contains(dot)))
                .count();
            touched.insert(&remove.quad, (before, before - dropped));
        }
        for add in envelope.adds() {
            let before = live(&add.quad);
            let entry = touched.entry(&add.quad).or_insert((before, before));
            entry.1 += usize::from(!context.contains(&add.dot));
        }
        let within = |what, len, max| {
            if len > max {
                return Err(CrdtError::AtCapacity { what, len, max });
            }
            Ok(())
        };
        let (mut opened, mut closed) = (0, 0);
        for &(before, after) in touched.values() {
            within("live dots per quad", after, self.limits.max_dots_per_quad)?;
            opened += usize::from(before == 0 && after > 0);
            closed += usize::from(before > 0 && after == 0);
        }
        if opened > closed {
            let entries = self.state.len() + opened - closed;
            within("visible quads", entries, self.limits.max_store_entries)?;
        }
        let run = self.frontier.clock().get(envelope.origin());
        check_gap(envelope.sequence() - run.copied().unwrap_or(0))?;
        self.check_loads(&self.loads_after(envelope))
    }

    /// The loads once `envelope`, which is not in the frontier yet, is applied.
    fn loads_after(&self, envelope: &DeltaEnvelope) -> Loads {
        let removed = envelope.removes().iter().flat_map(|remove| &remove.dots);
        let dots = envelope.adds().iter().map(|add| &add.dot).chain(removed);
        let dots: BTreeSet<Dot> = dots.cloned().collect();
        let after = |load: Load, summary, dots| {
            load.after(summary, &self.id, &self.frontier, envelope.origin(), dots)
        };
        Loads {
            context: after(self.loads.context, self.state.context(), &dots),
            frontier: after(
                self.loads.frontier,
                &self.frontier,
                &BTreeSet::from([envelope.id()]),
            ),
        }
    }

    /// Refuses `after` if it is beyond a limit. A change that does not make
    /// things worse is let through even then, because it may be what brings the
    /// summary back below.
    ///
    /// Dots that came before the envelopes they depend on, forged ones among
    /// them, may use half the room of the context. An envelope whose causes have
    /// all arrived adds no such dots, so it is not affected if that half is
    /// full, and the other half has room for its origin.
    fn check_loads(&self, after: &Loads) -> Result<(), CrdtError> {
        let limits = &self.limits;
        let hello = SyncHello::max_summary_bytes(&self.admission().dataset, limits);
        let measure = |loads: &Loads| {
            let Loads { context, frontier } = loads;
            [
                context.replicas,
                context.cloud,
                context.bytes,
                context.strangers,
                context.loose,
                frontier.cloud,
                frontier.bytes,
            ]
        };
        let bounds = [
            ("causal clock entries", limits.max_clock_entries),
            ("causal cloud dots", limits.max_cloud_dots),
            ("causal context bytes", limits.max_basis_bytes()),
            (
                "replicas known only from removals",
                limits.max_clock_entries / 2,
            ),
            (
                "causal context bytes ahead of their causes",
                limits.max_basis_bytes() / 2,
            ),
            ("frontier cloud entries", limits.max_cloud_dots),
            ("frontier bytes", hello),
        ];
        let (before, after) = (measure(&self.loads), measure(after));
        for ((what, max), (before, len)) in bounds.into_iter().zip(before.into_iter().zip(after)) {
            if len > max && len > before {
                return Err(CrdtError::AtCapacity { what, len, max });
            }
        }
        Ok(())
    }
}

/// Refuses an origin's sequence `gap` past the end of its unbroken run.
fn check_gap(gap: u64) -> Result<(), CrdtError> {
    if gap > MAX_SEQUENCE_GAP {
        return Err(CrdtError::AtCapacity {
            what: "gap in the sequences of one origin",
            len: usize::try_from(gap).unwrap_or(usize::MAX),
            max: MAX_SEQUENCE_GAP as usize,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::{DottedAdd, ObservedRemove};
    use crate::id::DatasetId;
    use crate::journal::{steps, Step, FRAME_OVERHEAD};
    use std::collections::BTreeSet;
    use std::fs;
    use tempfile::TempDir;

    fn rid(replica: u8) -> ReplicaId {
        ReplicaId::new([replica]).unwrap()
    }

    fn dot(replica: u8, counter: u64) -> Dot {
        Dot::new(rid(replica), counter).unwrap()
    }

    fn quad(n: u64) -> CanonicalQuad {
        CanonicalQuad::parse(&format!("<https://ex/{n}> <https://ex/p> \"v\" ."), 1024).unwrap()
    }

    fn admission() -> Admission {
        Admission::new(DatasetId::new("https://ex/d").unwrap(), 3)
    }

    fn open_with(dir: &TempDir, id: u8, limits: Limits) -> Result<Replica, CrdtError> {
        Replica::open(dir.path(), rid(id), admission(), limits)
    }

    fn open(dir: &TempDir, id: u8) -> Replica {
        open_with(dir, id, Limits::default()).unwrap()
    }

    fn edit(replica: &mut Replica, adds: &[u64], removes: &[u64]) -> Vec<u8> {
        let delta = replica.state().prepare(
            adds.iter().copied().map(quad),
            removes.iter().copied().map(quad),
        );
        replica.commit(delta).unwrap().encode()
    }

    /// An envelope of a peer. `basis` is extended by what `removes` implies.
    fn foreign(
        origin: u8,
        sequence: u64,
        basis: &[Dot],
        adds: &[(u64, u64)],
        removes: &[(u64, Dot)],
    ) -> Vec<u8> {
        let mut context = CausalSummary::new();
        for dot in basis.iter().chain(removes.iter().map(|(_, dot)| dot)) {
            context.insert(dot.clone());
        }
        DeltaEnvelope::new(
            admission().dataset,
            3,
            rid(origin),
            sequence,
            context,
            adds.iter()
                .map(|&(q, c)| DottedAdd {
                    quad: quad(q),
                    dot: dot(origin, c),
                })
                .collect(),
            removes
                .iter()
                .map(|(q, d)| ObservedRemove {
                    quad: quad(*q),
                    dots: vec![d.clone()],
                })
                .collect(),
        )
        .unwrap()
        .encode()
    }

    /// A snapshot with an empty store.
    fn bare_snapshot(
        dataset: &str,
        context: CausalSummary,
        frontier: CausalSummary,
        stability: CausalSummary,
    ) -> Snapshot {
        let dataset = DatasetId::new(dataset).unwrap();
        Snapshot::new(dataset, 3, context, BTreeMap::new(), frontier, stability).unwrap()
    }

    fn all() -> CausalSummary {
        let clock = (0..=9).map(|r| (rid(r), u64::MAX)).collect();
        CausalSummary::from_parts(clock, Vec::new()).unwrap()
    }

    fn visible(replica: &Replica) -> BTreeSet<CanonicalQuad> {
        replica.state().quads().cloned().collect()
    }

    /// What recovery must reproduce.
    fn view(replica: &Replica) -> (DatasetState, CausalSummary) {
        (replica.state().clone(), replica.frontier().clone())
    }

    #[test]
    fn commit_allocates_consecutive_dots_and_sequences_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        assert_eq!(a.id(), &rid(1));
        assert_eq!(a.admission(), &admission());
        assert_eq!(a.next_sequence().unwrap(), 1);
        edit(&mut a, &[1, 2], &[]);
        let delta = a.state().prepare([quad(1)], [quad(1), quad(2)]);
        let envelope = a.commit(delta).unwrap();
        assert_eq!(envelope.sequence(), 2);
        assert_eq!(envelope.adds()[0].dot, dot(1, 3));
        assert_eq!(envelope.removes()[0].dots, [dot(1, 1)]);
        assert_eq!(envelope.basis().max_counter(&rid(1)), 2);
        assert_eq!(visible(&a), BTreeSet::from([quad(1)]));
        let before = view(&a);
        drop(a);
        let mut a = open(&dir, 1);
        assert_eq!(view(&a), before);
        // The dot under the removed quad 1 is not reused either.
        edit(&mut a, &[], &[1]);
        drop(a);
        let mut a = open(&dir, 1);
        assert_eq!(a.next_sequence().unwrap(), 4);
        let delta = a.state().prepare([quad(4)], []);
        assert_eq!(a.commit(delta).unwrap().adds()[0].dot, dot(1, 4));
    }

    #[test]
    fn inserting_a_visible_quad_replaces_the_dots_observed_there() {
        let (dir_a, dir_b, dir_c) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (mut a, mut b, mut c) = (open(&dir_a, 1), open(&dir_b, 2), open(&dir_c, 3));
        let first = edit(&mut a, &[1], &[]);
        let concurrent = edit(&mut c, &[1], &[]);
        let second = edit(&mut a, &[1], &[]);
        assert_eq!(a.state().dots(&quad(1)), Some(&BTreeSet::from([dot(1, 2)])));
        // B sees only the second insertion and removes it. The first arrives
        // late and must not bring the quad back.
        b.receive(&second).unwrap();
        let removal = edit(&mut b, &[], &[1]);
        b.receive(&first).unwrap();
        assert!(b.state().is_empty());
        // The insertion nobody observed still wins.
        for envelope in [&concurrent, &removal] {
            a.receive(envelope).unwrap();
        }
        b.receive(&concurrent).unwrap();
        for envelope in [&removal, &first, &second] {
            c.receive(envelope).unwrap();
        }
        assert_eq!(a.state().dots(&quad(1)), Some(&BTreeSet::from([dot(3, 1)])));
        assert_eq!(view(&a), view(&b));
        assert_eq!(view(&a), view(&c));
    }

    fn open_at(dir: &TempDir, id: u8, epoch: u64) -> Result<Replica, CrdtError> {
        let admission = Admission::new(admission().dataset, epoch);
        Replica::open(dir.path(), rid(id), admission, Limits::default())
    }

    #[test]
    fn a_directory_admits_one_open_replica_and_a_leftover_lock_file_is_no_obstacle() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        let refused = open_with(&dir, 1, Limits::default()).unwrap_err();
        assert!(matches!(&refused, CrdtError::Io(e) if e.kind() == io::ErrorKind::WouldBlock));
        assert!(refused.to_string().contains("already open"), "{refused}");
        edit(&mut a, &[1], &[]);
        drop(a);
        assert!(dir.path().join(LOCK_FILE).exists());
        // A failed open gives the lock back too.
        assert!(open_at(&dir, 1, 2).is_err());
        let a = open(&dir, 1);
        assert_eq!(a.state().len(), 1);
        // The same descriptor in a child process does not keep the lock.
        let inherited = a._lock.0.try_clone().unwrap();
        drop(a);
        open(&dir, 1);
        drop(inherited);
    }

    #[test]
    fn sealing_has_no_effect_and_catches_what_peers_would_reject() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            max_adds: 1,
            ..Limits::default()
        };
        let mut a = open_with(&dir, 1, limits).unwrap();
        let before = view(&a);
        let excess = a.state().prepare([quad(1), quad(2)], []);
        assert!(matches!(
            a.seal(excess),
            Err(CrdtError::Oversized {
                what: "envelope adds",
                ..
            })
        ));
        let envelope = a.seal(a.state().prepare([quad(1)], [])).unwrap();
        assert_eq!(view(&a), before);
        assert_eq!(a.envelope_bytes(&envelope.id()).unwrap(), None);
        a.commit_sealed(&envelope).unwrap();
        assert_eq!(
            a.envelope_bytes(&envelope.id()).unwrap(),
            Some(envelope.encode())
        );
        assert_eq!(a.state(), &DatasetState::from(&envelope));
    }

    #[test]
    fn advancing_the_epoch_keeps_the_state_and_refuses_the_old_epoch() {
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (mut a, mut b) = (open(&dir_a, 1), open(&dir_b, 2));
        let shared = edit(&mut a, &[1, 2], &[]);
        b.receive(&shared).unwrap();
        a.checkpoint(&CausalSummary::new()).unwrap();
        // B misses this one before the epoch moves on.
        let missed = edit(&mut a, &[3], &[1]);
        let pending = a.state().prepare([quad(4)], [quad(2)]);
        let before = view(&a);
        assert!(matches!(
            a.advance_epoch(3),
            Err(CrdtError::WrongEpoch {
                expected: 4,
                found: 3
            })
        ));
        a.advance_epoch(5).unwrap();
        assert_eq!(a.admission().epoch, 5);
        assert_eq!(view(&a), before);
        let envelope = a.commit(pending).unwrap();
        assert_eq!((envelope.epoch(), envelope.sequence()), (5, 3));
        assert_eq!(visible(&a), BTreeSet::from([quad(3), quad(4)]));

        // The directory opens in the new epoch only, and says which that is:
        // the snapshot is still of epoch 3, the journal of epoch 5.
        let after = view(&a);
        drop(a);
        for stale in [2, 3, 4] {
            assert!(matches!(
                open_at(&dir_a, 1, stale),
                Err(CrdtError::WrongEpoch { found: 5, .. })
            ));
        }
        let mut a = open_at(&dir_a, 1, 5).unwrap();
        assert_eq!(view(&a), after);

        // Old envelopes are neither served nor accepted.
        let served = a.serve_missing(b.frontier(), 9).unwrap();
        assert_eq!(served, [envelope.encode()]);
        b.advance_epoch(5).unwrap();
        assert!(matches!(
            b.receive(&missed),
            Err(CrdtError::WrongEpoch {
                expected: 5,
                found: 3
            })
        ));
        b.receive(&served[0]).unwrap();
        assert!(!b.state().contains(&quad(3)));
        // The gap closes with a snapshot.
        b.join_snapshot(&a.snapshot().unwrap()).unwrap();
        assert_eq!(view(&a), view(&b));
        a.checkpoint(&all()).unwrap();
        drop(a);
        assert_eq!(view(&open_at(&dir_a, 1, 5).unwrap()), view(&b));
    }

    #[test]
    fn a_crash_while_advancing_leaves_the_old_epoch_intact() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        edit(&mut a, &[1], &[]);
        let before = view(&a);
        drop(a);
        // The replacement log was written but not yet renamed into place.
        fs::write(dir.path().join("journal.log.tmp"), b"half a log").unwrap();
        let mut a = open(&dir, 1);
        assert_eq!(view(&a), before);
        a.advance_epoch(4).unwrap();
        drop(a);
        assert_eq!(view(&open_at(&dir, 1, 4).unwrap()), before);
    }

    #[test]
    fn stability_starts_again_in_a_new_epoch() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        let mut stable = CausalSummary::new();
        stable.insert(dot(2, 1));
        let none = CausalSummary::new();
        a.join_snapshot(&bare_snapshot(
            "https://ex/d",
            none.clone(),
            none.clone(),
            stable,
        ))
        .unwrap();
        a.advance_epoch(4).unwrap();
        assert_eq!(a.snapshot().unwrap().stability(), &none);
        // The durable snapshot still carries the old epoch's frontier.
        drop(a);
        let a = open_at(&dir, 1, 4).unwrap();
        assert_eq!(a.snapshot().unwrap().stability(), &none);
    }

    #[test]
    fn an_unaccepted_envelope_is_reissued_with_its_dots() {
        let (dir_a, dir_b, dir_c) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (mut a, mut b, mut c) = (open(&dir_a, 1), open(&dir_b, 2), open(&dir_c, 3));
        let first = edit(&mut a, &[1, 2], &[]);
        for peer in [&mut b, &mut c] {
            peer.receive(&first).unwrap();
        }
        // Accepted by C, not by B, before the epoch moves on.
        let original = edit(&mut a, &[3], &[1]);
        c.receive(&original).unwrap();
        assert!(a.reissue(&dot(1, 2)).is_err(), "still deliverable");
        for replica in [&mut a, &mut b, &mut c] {
            replica.advance_epoch(4).unwrap();
        }
        // Superseded locally before it is reissued.
        let later = edit(&mut a, &[], &[3]);
        drop(a);
        let mut a = open_at(&dir_a, 1, 4).unwrap();
        let state = a.state().clone();
        let copy = a.reissue(&dot(1, 2)).unwrap();
        assert_eq!((copy.epoch(), copy.sequence()), (4, 4));
        assert_eq!(copy.adds()[0].dot, dot(1, 3));
        assert_eq!(copy.removes()[0].dots, [dot(1, 1)]);
        assert_eq!(a.state(), &state);
        assert_eq!(a.next_sequence().unwrap(), 5);
        let copy = copy.encode();
        for (peer, order) in [(&mut b, [&copy, &later]), (&mut c, [&later, &copy])] {
            for envelope in order {
                peer.receive(envelope).unwrap();
            }
            assert_eq!(peer.state(), a.state());
        }
        assert!(b.reissue(&dot(1, 1)).is_err(), "not B's");
        assert!(a.reissue(&dot(1, 9)).is_err(), "never committed");
        a.checkpoint(&all()).unwrap();
        assert!(a.reissue(&dot(1, 1)).is_err(), "pruned");
    }

    #[test]
    fn a_failed_journal_write_stops_every_later_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        edit(&mut a, &[1], &[]);
        let before = view(&a);
        steps::fail_next(Step::Write(
            FRAME_OVERHEAD as usize + foreign(2, 1, &[], &[(2, 1)], &[]).len(),
        ));
        a.receive(&foreign(2, 1, &[], &[(2, 1)], &[])).unwrap_err();
        let delta = a.state().prepare([quad(2)], []);
        let snapshot = a.snapshot().unwrap();
        let failures = [
            a.commit(delta).err(),
            a.receive(&foreign(2, 1, &[], &[(2, 1)], &[])).err(),
            a.checkpoint(&all()).err(),
            a.join_snapshot(&snapshot).err(),
            a.advance_epoch(4).err(),
        ];
        for failure in failures {
            assert!(matches!(failure, Some(CrdtError::Io(_))), "{failure:?}");
        }
        assert_eq!(view(&a), before);
        drop(a);
        assert!(!dir.path().join(SNAPSHOT_FILE).exists());
        let mut a = open(&dir, 1);
        assert_eq!(view(&a), before);
        edit(&mut a, &[2], &[]);
    }

    #[test]
    fn an_edit_whose_sync_failed_is_made_durable_by_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        let delta = a.state().prepare([quad(1)], []);
        steps::fail_next(Step::SyncFile);
        assert!(matches!(a.commit(delta), Err(CrdtError::Io(_))));
        assert!(a.state().is_empty());
        drop(a);
        // The record reached the file, but it is not known to be on the disk.
        steps::fail_next(Step::SyncFile);
        assert!(open_with(&dir, 1, Limits::default()).is_err());
        steps::take();
        let mut a = open(&dir, 1);
        assert!(matches!(
            steps::take()[..],
            [Step::Write(_), Step::SyncFile, Step::SyncDir]
        ));
        assert_eq!(visible(&a), BTreeSet::from([quad(1)]));
        assert_eq!(a.serve_missing(&CausalSummary::new(), 9).unwrap().len(), 1);
        edit(&mut a, &[2], &[]);
        assert_eq!(a.state().dots(&quad(2)), Some(&BTreeSet::from([dot(1, 2)])));
    }

    #[test]
    fn stability_is_reset_even_if_the_last_sync_of_an_epoch_change_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        let mut stable = CausalSummary::new();
        stable.insert(dot(2, 1));
        let none = CausalSummary::new();
        let peer = bare_snapshot("https://ex/d", none.clone(), none.clone(), stable.clone());
        a.join_snapshot(&peer).unwrap();
        // A refused change moves nothing.
        for epoch in [0, 3] {
            assert!(a.advance_epoch(epoch).is_err());
            assert_eq!(a.snapshot().unwrap().stability(), &stable);
        }
        // Before the rename nothing has moved; after it, the epoch has.
        for (step, epoch, stability) in [(Step::Rename, 3, stable), (Step::SyncDir, 4, none)] {
            drop(a);
            a = open(&dir, 1);
            steps::fail_next(step);
            assert!(matches!(a.advance_epoch(4), Err(CrdtError::Io(_))));
            let snapshot = a.snapshot().unwrap();
            assert_eq!(
                (snapshot.epoch(), snapshot.stability()),
                (epoch, &stability)
            );
        }
    }

    #[test]
    fn a_checkpoint_that_could_not_be_reopened_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            max_cloud_dots: 8,
            ..Limits::default()
        };
        let mut a = open_with(&dir, 1, limits.clone()).unwrap();
        for n in 1..=12 {
            edit(&mut a, &[n], &[]);
        }
        let before = view(&a);
        let mut all_but_first = CausalSummary::new();
        (2..=12).for_each(|n| all_but_first.insert(dot(1, n)));
        assert!(matches!(
            a.checkpoint(&all_but_first),
            Err(CrdtError::AtCapacity {
                len: 11,
                max: 8,
                ..
            })
        ));
        assert_eq!(view(&a), before);
        assert_eq!(
            a.serve_missing(&CausalSummary::new(), 99).unwrap().len(),
            12
        );
        edit(&mut a, &[13], &[]);
        let before = view(&a);
        drop(a);
        let mut a = open_with(&dir, 1, limits.clone()).unwrap();
        assert_eq!(view(&a), before);
        assert_eq!(a.checkpoint(&all()).unwrap(), 13);
        drop(a);
        assert_eq!(view(&open_with(&dir, 1, limits).unwrap()), before);
    }

    #[test]
    fn a_commit_beyond_the_state_limits_has_no_effect() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            max_store_entries: 1,
            ..Limits::default()
        };
        let mut a = open_with(&dir, 1, limits.clone()).unwrap();
        edit(&mut a, &[1], &[]);
        let before = view(&a);
        let delta = a.state().prepare([quad(2)], []);
        assert!(matches!(
            a.commit(delta),
            Err(CrdtError::AtCapacity {
                what: "visible quads",
                len: 2,
                max: 1
            })
        ));
        // Nor does it help that the first quad gets a new dot.
        let delta = a.state().prepare([quad(1), quad(2)], []);
        assert!(matches!(a.commit(delta), Err(CrdtError::AtCapacity { .. })));
        assert_eq!(view(&a), before);
        // Replacing the quad stays within the limit.
        edit(&mut a, &[2], &[1]);
        drop(a);
        // And it makes nothing worse if the limits were higher before.
        let mut a = open(&dir, 1);
        a.receive(&foreign(2, 1, &[], &[], &[])).unwrap();
        edit(&mut a, &[1], &[]);
        drop(a);
        let limits = Limits {
            max_clock_entries: 1,
            ..limits
        };
        let mut a = open_with(&dir, 1, limits).unwrap();
        edit(&mut a, &[3], &[1]);
        assert_eq!(visible(&a), BTreeSet::from([quad(2), quad(3)]));
    }

    #[test]
    fn quads_that_leave_make_room_for_others() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            max_store_entries: 3,
            ..Limits::default()
        };
        let mut a = open_with(&dir, 1, limits).unwrap();
        edit(&mut a, &[1, 2], &[]);
        edit(&mut a, &[3, 4], &[1]);
        let excess = a.state().prepare([quad(5), quad(6)], [quad(2)]);
        assert!(matches!(
            a.commit(excess),
            Err(CrdtError::AtCapacity { len: 4, max: 3, .. })
        ));
        // A quad that was not here makes no room when it is removed.
        let other = foreign(2, 1, &[], &[(7, 1)], &[(8, dot(3, 1))]);
        assert!(matches!(
            a.receive(&other),
            Err(CrdtError::AtCapacity { len: 4, max: 3, .. })
        ));
    }

    #[test]
    fn a_replica_at_every_limit_can_still_commit() {
        let base = Limits {
            max_envelope_bytes: 4096,
            max_dots_per_quad: 2,
            max_store_entries: 2,
            ..Limits::default()
        };
        let cases = [
            ("causal context bytes ahead of their causes", base.clone()),
            (
                "causal cloud dots",
                Limits {
                    max_cloud_dots: 5,
                    ..base.clone()
                },
            ),
            (
                "replicas known only from removals",
                Limits {
                    max_clock_entries: 7,
                    ..base.clone()
                },
            ),
            (
                "causal clock entries",
                Limits {
                    max_clock_entries: 5,
                    ..base.clone()
                },
            ),
            (
                "frontier cloud entries",
                Limits {
                    max_cloud_dots: 5,
                    ..base
                },
            ),
        ];
        for (limit, limits) in cases {
            let dir = tempfile::tempdir().unwrap();
            let mut a = open_with(&dir, 1, limits.clone()).unwrap();
            // Fill the store and one quad's dots, then the limit in question,
            // with removals of dots that nobody has minted, new origins or gaps.
            a.receive(&foreign(2, 1, &[], &[(1, 1)], &[])).unwrap();
            a.receive(&foreign(3, 1, &[], &[(1, 1), (2, 2)], &[]))
                .unwrap();
            let phantom = |n: u64| match limit {
                "replicas known only from removals" => dot(8 + n as u8, 1),
                _ => dot(9, 2 * n),
            };
            let forged = |n: u64| match limit {
                "causal clock entries" => foreign(8 + n as u8, 1, &[], &[], &[]),
                "frontier cloud entries" => foreign(2, 1 + 2 * n, &[], &[], &[]),
                _ => foreign(2, n + 1, &[], &[], &[(100 + n, phantom(n))]),
            };
            let mut n = 1;
            let refused = loop {
                match a.receive(&forged(n)) {
                    Ok(_) => n += 1,
                    Err(CrdtError::AtCapacity { what, .. }) => break what,
                    Err(e) => panic!("{limit}: {e}"),
                }
            };
            assert_eq!(refused, limit);

            // However long it goes on, this replica can commit, and a peer
            // under the same limits can take what it commits.
            for _ in 0..120 {
                let bytes = edit(&mut a, &[1, 2], &[]);
                DeltaEnvelope::decode(&bytes, &admission(), &limits).unwrap();
            }
            a.checkpoint(&all()).unwrap();
            // Replicas it knows can go on too.
            a.receive(&foreign(3, 2, &[], &[(1, 3)], &[])).unwrap();
            assert!(matches!(
                a.receive(&forged(n)),
                Err(CrdtError::AtCapacity { .. })
            ));
            if limit.starts_with("causal c") && limit != "causal clock entries" {
                // Filling the gaps makes room for what was refused.
                for k in 1..n {
                    let gap = foreign(9, k, &[], &[], &[(200 + k, dot(9, 2 * k - 1))]);
                    a.receive(&gap).unwrap();
                }
                assert_eq!(a.receive(&forged(n)).unwrap(), AppendOutcome::Appended);
            }
            let before = view(&a);
            drop(a);
            assert_eq!(view(&open_with(&dir, 1, limits).unwrap()), before);
        }
    }

    #[test]
    fn a_replica_reopened_under_a_lower_limit_can_get_back_below_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        for n in 1..=3 {
            a.receive(&foreign(2, n, &[], &[(n, 2 * n)], &[])).unwrap();
        }
        drop(a);
        let limits = Limits {
            max_cloud_dots: 1,
            ..Limits::default()
        };
        let mut a = open_with(&dir, 1, limits).unwrap();
        assert!(matches!(
            a.receive(&foreign(2, 4, &[], &[(4, 8)], &[])),
            Err(CrdtError::AtCapacity { len: 4, max: 1, .. })
        ));
        for (sequence, counter) in [(4, 1), (5, 3), (6, 5)] {
            a.receive(&foreign(2, sequence, &[], &[(9, counter)], &[]))
                .unwrap();
        }
        assert!(a.state().context().cloud().is_empty());
        edit(&mut a, &[1], &[]);
    }

    #[test]
    fn join_snapshot_defers_a_context_that_leaves_no_room_to_commit() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            max_envelope_bytes: 4096,
            ..Limits::default()
        };
        let mut a = open_with(&dir, 1, limits).unwrap();
        edit(&mut a, &[1], &[]);
        let none = CausalSummary::new();
        let peer = |clock: u64, counters: &[u64]| {
            let clock = BTreeMap::from([(rid(9), clock)]);
            let cloud = counters.iter().map(|&n| dot(9, n)).collect();
            let context = CausalSummary::from_parts(clock, cloud).unwrap();
            bare_snapshot("https://ex/d", context, none.clone(), none.clone())
        };
        let before = view(&a);
        let gaps: Vec<u64> = (2..400).map(|n| 2 * n).collect();
        assert!(matches!(
            a.join_snapshot(&peer(1, &gaps)),
            Err(CrdtError::AtCapacity {
                what: "causal context bytes",
                max: 3072,
                ..
            })
        ));
        assert_eq!(view(&a), before);
        assert!(!dir.path().join(SNAPSHOT_FILE).exists());
        a.join_snapshot(&peer(800, &[])).unwrap();
        edit(&mut a, &[1], &[]);
    }

    /// An empty envelope.
    fn no_op(origin: &ReplicaId, sequence: u64) -> Vec<u8> {
        let (dataset, basis) = (admission().dataset, CausalSummary::new());
        DeltaEnvelope::new(dataset, 3, origin.clone(), sequence, basis, vec![], vec![])
            .unwrap()
            .encode()
    }

    /// Receives what `offers` yields until the replica defers one; how many it
    /// took, and why it stopped.
    fn fill(replica: &mut Replica, offers: impl Iterator<Item = Vec<u8>>) -> (usize, &'static str) {
        for (taken, envelope) in offers.take(10_000).enumerate() {
            match replica.receive(&envelope) {
                Ok(outcome) => assert_eq!(outcome, AppendOutcome::Appended),
                Err(CrdtError::AtCapacity { what, .. }) => return (taken, what),
                Err(e) => panic!("{e}"),
            }
        }
        panic!("everything was taken");
    }

    fn dirs<const N: usize>() -> [TempDir; N] {
        std::array::from_fn(|_| tempfile::tempdir().unwrap())
    }

    /// Every other member still commits and is received, and new ones can join,
    /// at `a`, where a hostile origin has used up what it can.
    fn others_carry_on(a: &mut Replica, b: &mut Replica, limits: &Limits, new: u8) {
        for n in 1..=3 {
            let from_a = edit(a, &[1, n], &[]);
            b.receive(&from_a).unwrap();
            let from_b = edit(b, &[2], &[1]);
            a.receive(&from_b).unwrap();
        }
        // One new replica starts from a snapshot, the other from nothing.
        let [dir_c, dir_d] = dirs();
        let epoch = a.admission().clone();
        let open = |dir: &TempDir, id| {
            Replica::open(dir.path(), rid(id), epoch.clone(), limits.clone()).unwrap()
        };
        let (mut c, mut d) = (open(&dir_c, new), open(&dir_d, new + 1));
        c.join_snapshot(&a.snapshot().unwrap()).unwrap();
        assert_eq!(view(&c), view(a));
        for joined in [&mut c, &mut d] {
            let envelopes = [edit(joined, &[5], &[]), edit(joined, &[6], &[5])];
            for envelope in &envelopes {
                a.receive(envelope).unwrap();
                b.receive(envelope).unwrap();
            }
        }
        b.join_snapshot(&a.snapshot().unwrap()).unwrap();
        a.join_snapshot(&b.snapshot().unwrap()).unwrap();
        assert_eq!(view(a), view(b));
        assert_eq!(a.loads, Loads::of(&a.id, a.state.context(), &a.frontier));
    }

    #[test]
    fn an_origin_that_skips_sequences_blocks_only_itself() {
        let [dir_a, dir_b] = dirs();
        let limits = Limits::default();
        let (mut a, mut b) = (open(&dir_a, 1), open(&dir_b, 2));
        // The hostile origin sends the even sequences to A and the odd ones,
        // but the first, to B.
        let hostile = ReplicaId::new([9; crate::id::MAX_REPLICA_ID_BYTES]).unwrap();
        let from = |start| (start..).step_by(2).map(|n| no_op(&hostile, n));
        let gap = "gap in the sequences of one origin";
        assert_eq!(fill(&mut a, from(2)), (512, gap));
        assert_eq!(fill(&mut b, from(3)), (511, gap));
        assert!(matches!(
            a.receive(&no_op(&hostile, u64::MAX)),
            Err(CrdtError::AtCapacity { max: 1024, .. })
        ));
        others_carry_on(&mut a, &mut b, &limits, 20);
        // Neither a new epoch nor a restart gives it a new allowance.
        a.advance_epoch(4).unwrap();
        b.advance_epoch(4).unwrap();
        drop(a);
        let mut a = open_at(&dir_a, 1, 4).unwrap();
        let next = DeltaEnvelope::new(
            admission().dataset,
            4,
            hostile.clone(),
            1026,
            CausalSummary::new(),
            vec![],
            vec![],
        );
        let next = next.unwrap().encode();
        assert!(matches!(
            a.receive(&next),
            Err(CrdtError::AtCapacity { .. })
        ));
        // Between them A and B have all but the first, so it frees the origin.
        assert_eq!(a.frontier().cloud().len(), 1023);
        let first = DeltaEnvelope::new(
            admission().dataset,
            4,
            hostile,
            1,
            CausalSummary::new(),
            vec![],
            vec![],
        );
        a.receive(&first.unwrap().encode()).unwrap();
        a.receive(&next).unwrap();
        assert_eq!(a.frontier().cloud().len(), 1);
    }

    #[test]
    fn forged_removals_block_no_envelope_whose_causes_have_arrived() {
        let limits = Limits {
            max_envelope_bytes: 8192,
            max_clock_entries: 24,
            ..Limits::default()
        };
        // The future dots of one replica, with gaps, and dots of replicas nobody knows.
        let future = |n: u64| (2u8, 1000 + 2 * n);
        let unknown = |n: u64| (100 + n as u8, 1);
        for (phantom, limit) in [
            (
                &future as &dyn Fn(u64) -> (u8, u64),
                "causal context bytes ahead of their causes",
            ),
            (&unknown, "replicas known only from removals"),
        ] {
            let [dir_a, dir_b, dir_c] = dirs();
            let mut a = open_with(&dir_a, 1, limits.clone()).unwrap();
            let mut b = open_with(&dir_b, 3, limits.clone()).unwrap();
            let forged = (1..).map(|n| {
                let (replica, counter) = phantom(n);
                foreign(9, n, &[], &[], &[(100 + n, dot(replica, counter))])
            });
            let (taken, what) = fill(&mut a, forged);
            assert_eq!(what, limit);
            assert!(taken > 10);
            others_carry_on(&mut a, &mut b, &limits, 20);
            // An honest removal that comes too early waits for the addition.
            let mut c = open_with(&dir_c, 40, limits.clone()).unwrap();
            let add = edit(&mut c, &[7], &[]);
            b.receive(&add).unwrap();
            let removal = edit(&mut b, &[], &[7]);
            let deferred = a.receive(&removal);
            assert!(matches!(deferred, Err(CrdtError::AtCapacity { .. })));
            a.receive(&add).unwrap();
            a.receive(&removal).unwrap();
            assert!(!a.state().contains(&quad(7)));
        }
    }

    #[test]
    fn many_reissued_envelopes_need_a_snapshot_at_peers_without_the_originals() {
        let [dir_a, dir_b] = dirs();
        let (mut a, mut b) = (open(&dir_a, 1), open(&dir_b, 2));
        let edits = 600;
        for n in 1..=edits {
            edit(&mut a, &[n], &[]);
        }
        a.advance_epoch(4).unwrap();
        b.advance_epoch(4).unwrap();
        for n in 1..=edits {
            a.reissue(&dot(1, n)).unwrap();
        }
        edit(&mut a, &[edits + 1], &[]);
        // Offering them again changes nothing: B lacks the originals for good.
        for round in 0..2 {
            let mut accepted = 0;
            for envelope in a.serve_missing(b.frontier(), usize::MAX).unwrap() {
                match b.receive(&envelope) {
                    Ok(_) => accepted += 1,
                    Err(CrdtError::AtCapacity { what, .. }) => {
                        assert_eq!(what, "gap in the sequences of one origin");
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            let expected = if round == 0 {
                MAX_SEQUENCE_GAP - edits
            } else {
                0
            };
            assert_eq!(accepted, expected);
        }
        assert!(b.state().len() < a.state().len());
        let own = edit(&mut b, &[1000], &[]);
        a.receive(&own).unwrap();
        b.join_snapshot(&a.snapshot().unwrap()).unwrap();
        assert_eq!(b.state().len() as u64, edits + 2);
        assert_eq!(view(&a), view(&b));
        // From here on envelopes are enough again.
        let next = edit(&mut a, &[1001], &[1]);
        let served = a.serve_missing(b.frontier(), 9).unwrap();
        assert_eq!(served, [next]);
        b.receive(&served[0]).unwrap();
        assert_eq!(view(&a), view(&b));
    }

    #[test]
    fn unevenly_forged_removals_split_two_replicas_until_limits_are_raised() {
        let [dir_a, dir_b] = dirs();
        let limits = Limits {
            max_envelope_bytes: 8192,
            ..Limits::default()
        };
        let mut a = open_with(&dir_a, 1, limits.clone()).unwrap();
        let mut b = open_with(&dir_b, 2, limits.clone()).unwrap();
        let forged = |n: u64| foreign(9, n, &[], &[], &[(100 + n, dot(8, 1000 + 2 * n))]);
        let (taken, _) = fill(&mut a, (1..).map(forged));
        let taken = taken as u64;
        // B has a little more room, and so takes an addition that A cannot.
        for n in 1..taken - 5 {
            b.receive(&forged(n)).unwrap();
        }
        let split = foreign(9, taken + 1, &[], &[(1, u64::MAX - 1)], &[]);
        let at_capacity = |result| {
            matches!(
                result,
                Err::<AppendOutcome, _>(CrdtError::AtCapacity { .. })
            )
        };
        assert!(at_capacity(a.receive(&split)));
        b.receive(&split).unwrap();
        // An ordinary edit of B that builds on it is refused, however often it
        // is offered, and so is B's snapshot.
        let replaced = edit(&mut b, &[1], &[]);
        assert!(at_capacity(a.receive(&replaced)));
        for envelope in b.serve_missing(a.frontier(), usize::MAX).unwrap() {
            assert!(at_capacity(a.receive(&envelope)));
        }
        let joined = a.join_snapshot(&b.snapshot().unwrap());
        assert!(at_capacity(joined.map(|()| AppendOutcome::Appended)));
        // So are B's later additions, and A's snapshot at B.
        for n in 2..5 {
            let later = edit(&mut b, &[n], &[]);
            assert!(at_capacity(a.receive(&later)));
        }
        let joined = b.join_snapshot(&a.snapshot().unwrap());
        assert!(at_capacity(joined.map(|()| AppendOutcome::Appended)));
        // With higher limits at both, snapshots make them equal again.
        drop((a, b));
        let raised = Limits {
            max_envelope_bytes: 2 * limits.max_envelope_bytes,
            ..limits
        };
        let mut a = open_with(&dir_a, 1, raised.clone()).unwrap();
        let mut b = open_with(&dir_b, 2, raised).unwrap();
        a.join_snapshot(&b.snapshot().unwrap()).unwrap();
        b.join_snapshot(&a.snapshot().unwrap()).unwrap();
        assert_eq!(view(&a), view(&b));
        assert!(a.state().contains(&quad(1)));
    }

    #[test]
    fn several_origins_can_fill_the_frontier_until_the_hello_limit_is_raised() {
        let [dir_a, dir_b] = dirs();
        let limits = Limits {
            max_hello_bytes: 1 << 18,
            ..Limits::default()
        };
        let mut a = open_with(&dir_a, 1, limits.clone()).unwrap();
        let none = CausalSummary::new();
        // The widest gap each: everything up to the bound but the first.
        let gapped = |origins: u8| {
            let ids = (1..=origins)
                .map(|n| ReplicaId::new([100 + n; crate::id::MAX_REPLICA_ID_BYTES]).unwrap());
            let cloud = ids.flat_map(|id| {
                (2..=MAX_SEQUENCE_GAP).map(move |n| Dot::new(id.clone(), n).unwrap())
            });
            let frontier = CausalSummary::from_parts(BTreeMap::new(), cloud.collect()).unwrap();
            bare_snapshot("https://ex/d", none.clone(), frontier, none.clone())
        };
        let most = (1..20)
            .find(|&n| a.join_snapshot(&gapped(n)).is_err())
            .unwrap()
            - 1;
        // By default the limit is far beyond one origin's reach.
        let eight = gapped(8).frontier().clone();
        let room = SyncHello::max_summary_bytes(&admission().dataset, &Limits::default());
        assert!(most >= 2 && Load::of(&eight, a.id(), &eight).bytes < room);
        assert!(matches!(
            a.join_snapshot(&gapped(most + 1)),
            Err(CrdtError::AtCapacity {
                what: "frontier bytes",
                ..
            })
        ));
        // What it holds can still be announced.
        let hello = SyncHello::new(admission().dataset, 3, a.frontier().clone()).encode();
        SyncHello::decode(&hello, &admission(), &limits).unwrap();
        // A little more, and no new origin fits.
        let last = ReplicaId::new([200; crate::id::MAX_REPLICA_ID_BYTES]).unwrap();
        fill(&mut a, (2..).map(|n| no_op(&last, n)));
        let mut newcomers = (0..).map(|n: u64| {
            let mut id = [201; crate::id::MAX_REPLICA_ID_BYTES];
            id[..8].copy_from_slice(&n.to_be_bytes());
            no_op(&ReplicaId::new(id).unwrap(), 1)
        });
        let (_, what) = fill(&mut a, &mut newcomers);
        assert_eq!(what, "frontier bytes");
        // Those known go on, and a higher limit lets new ones in again.
        edit(&mut a, &[1], &[]);
        drop(a);
        let raised = Limits {
            max_hello_bytes: 1 << 19,
            ..limits
        };
        let mut a = open_with(&dir_a, 1, raised.clone()).unwrap();
        a.receive(&newcomers.next().unwrap()).unwrap();
        let mut b = open_with(&dir_b, 2, raised).unwrap();
        b.join_snapshot(&a.snapshot().unwrap()).unwrap();
        // A snapshot beyond the gap bound is deferred too.
        let wide = Dot::new(rid(50), MAX_SEQUENCE_GAP + 1).unwrap();
        let wide = CausalSummary::from_parts(BTreeMap::new(), vec![wide]).unwrap();
        let peer = bare_snapshot("https://ex/d", none.clone(), wide, none.clone());
        assert!(matches!(
            b.join_snapshot(&peer),
            Err(CrdtError::AtCapacity {
                len: 1025,
                max: 1024,
                ..
            })
        ));
    }

    #[test]
    fn the_default_reserve_holds_a_replacement_of_the_largest_quad() {
        let limits = Limits::default();
        let id = |n: u8| ReplicaId::new([n; crate::id::MAX_REPLICA_ID_BYTES]).unwrap();
        // Backslashes are escaped twice, so nothing encodes longer.
        let line = |body: &str| format!("<https://ex/s> <https://ex/p> \"{body}\" .");
        let room = (limits.max_quad_bytes - line("").len()) / 2;
        let quad =
            CanonicalQuad::parse(&line(&"\\\\".repeat(room)), limits.max_quad_bytes).unwrap();
        let last = u64::MAX - 1;
        let first = last - 2 * (limits.max_dots_per_quad as u64 - 1);
        let dots: Vec<Dot> = (first..=last)
            .step_by(2)
            .map(|n| Dot::new(id(2), n).unwrap())
            .collect();
        assert_eq!(dots.len(), limits.max_dots_per_quad);
        let basis = CausalSummary::from_parts(BTreeMap::new(), dots.clone()).unwrap();
        let iri = format!("https://ex/{}", "d".repeat(4096 - 11));
        let envelope = |adds, removes| {
            let dataset = DatasetId::new(&iri).unwrap();
            DeltaEnvelope::new(
                dataset,
                u64::MAX,
                id(1),
                u64::MAX,
                basis.clone(),
                adds,
                removes,
            )
            .unwrap()
            .encode()
            .len()
        };
        let replacing = envelope(
            vec![DottedAdd {
                quad: quad.clone(),
                dot: Dot::new(id(1), u64::MAX).unwrap(),
            }],
            vec![ObservedRemove { quad, dots }],
        );
        // An envelope without data is its basis and the fixed fields.
        let fixed = envelope(vec![], vec![]);
        let reserve = limits.max_envelope_bytes - limits.max_basis_bytes();
        assert!(replacing - fixed + 8 * 1024 <= reserve);
    }

    #[test]
    fn an_empty_edit_is_recorded_as_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        edit(&mut a, &[], &[7]);
        assert!(a.state().context().is_empty());
        assert_eq!(a.next_sequence().unwrap(), 2);
    }

    #[test]
    fn an_envelope_received_after_prepare_is_concurrent_with_the_edit() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        edit(&mut a, &[1], &[]);
        let delta = a.state().prepare([], [quad(1)]);
        a.receive(&foreign(2, 1, &[], &[(1, 1)], &[])).unwrap();
        let envelope = a.commit(delta).unwrap();
        assert_eq!(envelope.removes()[0].dots, [dot(1, 1)]);
        assert!(!envelope.basis().contains(&dot(2, 1)));
        assert_eq!(a.state().dots(&quad(1)), Some(&BTreeSet::from([dot(2, 1)])));
    }

    #[test]
    fn commit_rejects_a_delta_prepared_on_an_unknown_state() {
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (mut a, mut b) = (open(&dir_a, 1), open(&dir_b, 2));
        edit(&mut b, &[1], &[]);
        let delta = b.state().prepare([], [quad(1)]);
        assert!(matches!(
            a.commit(delta),
            Err(CrdtError::Invalid {
                what: "local delta",
                ..
            })
        ));
        assert_eq!(a.next_sequence().unwrap(), 1);
    }

    #[test]
    fn replicas_converge_whatever_the_arrival_order() {
        let dirs: Vec<_> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
        let mut a = open(&dirs[0], 1);
        let mut b = open(&dirs[1], 2);
        let mut log = vec![edit(&mut a, &[1, 2], &[])];
        b.receive(&log[0]).unwrap();
        log.push(edit(&mut a, &[3], &[1]));
        log.push(edit(&mut b, &[1], &[1, 2]));
        a.receive(&log[2]).unwrap();
        b.receive(&log[1]).unwrap();
        assert_eq!(view(&a), view(&b));
        assert_eq!(visible(&a), BTreeSet::from([quad(1), quad(3)]));
        for (dir, order) in dirs[2..].iter().zip([[2, 1, 0], [1, 2, 0]]) {
            let mut c = open(dir, 3);
            for i in order {
                assert_eq!(c.receive(&log[i]).unwrap(), AppendOutcome::Appended);
                assert_eq!(c.receive(&log[i]).unwrap(), AppendOutcome::Duplicate);
            }
            assert_eq!(view(&c), view(&a));
            drop(c);
            assert_eq!(view(&open(dir, 3)), view(&a));
        }
    }

    #[test]
    fn receive_rejects_conflicts_without_journalling_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        a.receive(&foreign(2, 1, &[], &[(1, 1)], &[])).unwrap();
        let before = view(&a);
        assert!(matches!(
            a.receive(&foreign(2, 1, &[], &[(5, 1)], &[])),
            Err(CrdtError::ConflictingEnvelope { sequence: 1, .. })
        ));
        assert!(matches!(
            a.receive(&foreign(2, 2, &[], &[(5, 1), (6, 2)], &[])),
            Err(CrdtError::DuplicateDot { counter: 1, .. })
        ));
        assert!(matches!(
            a.receive(&foreign(3, 1, &[], &[], &[(5, dot(2, 1))])),
            Err(CrdtError::DuplicateDot { counter: 1, .. })
        ));
        assert_eq!(view(&a), before);
        drop(a);
        assert_eq!(view(&open(&dir, 1)), before);
    }

    #[test]
    fn a_replica_that_lost_its_history_refuses_to_resume_it() {
        let (old, new, peer) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let mut a = open(&old, 1);
        let mut b = open(&peer, 2);
        let own = edit(&mut a, &[1], &[]);
        b.receive(&own).unwrap();
        let from_b = edit(&mut b, &[2], &[]);
        let snapshot = b.snapshot().unwrap();
        // The same identifier over an empty directory.
        let mut a = open(&new, 1);
        let lost = |result: Result<_, CrdtError>| {
            matches!(result, Err(CrdtError::UncertainLineage { counter: 1, .. }))
        };
        assert!(lost(a.receive(&own)));
        assert!(lost(a.receive(&from_b)));
        assert!(lost(a.receive(&foreign(3, 1, &[], &[], &[(1, dot(1, 1))]))));
        assert!(lost(
            a.join_snapshot(&snapshot).map(|()| AppendOutcome::Appended)
        ));
        // Either half of a peer's snapshot is evidence enough: a delete-only
        // history mints no dot, so only the frontier shows it.
        let mut seen = CausalSummary::new();
        seen.insert(dot(1, 1));
        for (context, frontier) in [
            (CausalSummary::new(), seen.clone()),
            (seen, CausalSummary::new()),
        ] {
            let snapshot = bare_snapshot("https://ex/d", context, frontier, CausalSummary::new());
            assert!(lost(
                a.join_snapshot(&snapshot).map(|()| AppendOutcome::Appended)
            ));
        }
        assert_eq!(view(&a), (DatasetState::new(), CausalSummary::new()));
        // A fresh identifier may adopt everything.
        drop(a);
        let mut a = open(&new, 4);
        a.join_snapshot(&snapshot).unwrap();
        assert_eq!(view(&a), view(&b));
    }

    #[test]
    fn a_torn_final_append_is_forgotten_and_its_dots_are_free_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        edit(&mut a, &[1], &[]);
        let before = view(&a);
        edit(&mut a, &[2], &[]);
        drop(a);
        let log = dir.path().join(JOURNAL_FILE);
        let bytes = fs::read(&log).unwrap();
        fs::write(&log, &bytes[..bytes.len() - 1]).unwrap();
        let mut a = open(&dir, 1);
        assert_eq!(view(&a), before);
        edit(&mut a, &[3], &[]);
        assert_eq!(a.state().dots(&quad(3)), Some(&BTreeSet::from([dot(1, 2)])));
    }

    #[test]
    fn checkpoint_survives_a_crash_on_either_side_of_the_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let (log, snapshot) = (
            dir.path().join(JOURNAL_FILE),
            dir.path().join(SNAPSHOT_FILE),
        );
        let mut a = open(&dir, 1);
        edit(&mut a, &[1, 2], &[]);
        edit(&mut a, &[], &[1]);
        let full_log = fs::read(&log).unwrap();
        let before = view(&a);
        assert_eq!(a.checkpoint(&all()).unwrap(), 2);
        assert_eq!(view(&a), before);
        drop(a);
        assert_eq!(view(&open(&dir, 1)), before);
        // Crash after the snapshot was written, before the log was compacted.
        let compacted_log = fs::read(&log).unwrap();
        fs::write(&log, &full_log).unwrap();
        assert_eq!(view(&open(&dir, 1)), before);
        // A compacted log without its snapshot has lost data.
        fs::write(&log, &compacted_log).unwrap();
        let saved = fs::read(&snapshot).unwrap();
        fs::remove_file(&snapshot).unwrap();
        assert!(open_with(&dir, 1, Limits::default()).is_err());
        // So has a snapshot without its log.
        fs::write(&snapshot, saved).unwrap();
        fs::remove_file(&log).unwrap();
        assert!(open_with(&dir, 1, Limits::default()).is_err());
        assert!(!log.exists());
    }

    #[test]
    fn a_checkpointed_replica_keeps_suppressing_removed_dots() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir, 1);
        let add = foreign(2, 1, &[], &[(1, 1)], &[]);
        a.receive(&foreign(3, 1, &[], &[], &[(1, dot(2, 1))]))
            .unwrap();
        a.checkpoint(&all()).unwrap();
        drop(a);
        let mut a = open(&dir, 1);
        assert_eq!(a.receive(&add).unwrap(), AppendOutcome::Appended);
        assert!(a.state().is_empty());
        // Pruned identities stay known, and serving cannot produce them.
        let pruned = foreign(3, 1, &[], &[], &[(1, dot(2, 1))]);
        assert_eq!(a.receive(&pruned).unwrap(), AppendOutcome::Duplicate);
        assert_eq!(a.serve_missing(&CausalSummary::new(), 9).unwrap(), [add]);
    }

    #[test]
    fn join_snapshot_is_durable_and_keeps_local_edits() {
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (mut a, mut b) = (open(&dir_a, 1), open(&dir_b, 2));
        let shared = edit(&mut a, &[1, 2], &[]);
        b.receive(&shared).unwrap();
        edit(&mut b, &[3], &[1]);
        let local = edit(&mut a, &[4], &[2]);
        a.join_snapshot(&b.snapshot().unwrap()).unwrap();
        assert_eq!(visible(&a), BTreeSet::from([quad(3), quad(4)]));
        b.receive(&local).unwrap();
        assert_eq!(view(&a), view(&b));
        drop(a);
        let mut a = open(&dir_a, 1);
        assert_eq!(view(&a), view(&b));
        assert_eq!(
            a.serve_missing(&CausalSummary::new(), 9).unwrap(),
            [shared, local]
        );
        let none = CausalSummary::new();
        let elsewhere = bare_snapshot("https://ex/other", none.clone(), none.clone(), none.clone());
        assert!(matches!(
            a.join_snapshot(&elsewhere),
            Err(CrdtError::WrongDataset { .. })
        ));
        // The stability frontier travels too, and outlives a restart.
        let mut stable = CausalSummary::new();
        stable.insert(dot(2, 1));
        a.join_snapshot(&bare_snapshot(
            "https://ex/d",
            none.clone(),
            none,
            stable.clone(),
        ))
        .unwrap();
        drop(a);
        assert_eq!(open(&dir_a, 1).snapshot().unwrap().stability(), &stable);
    }

    #[test]
    fn the_state_never_outgrows_a_loadable_snapshot() {
        let cases: [(&str, Limits); 4] = [
            (
                "live dots per quad",
                Limits {
                    max_dots_per_quad: 1,
                    ..Limits::default()
                },
            ),
            (
                "visible quads",
                Limits {
                    max_store_entries: 1,
                    ..Limits::default()
                },
            ),
            (
                "causal clock entries",
                Limits {
                    // One of them is kept for this replica itself.
                    max_clock_entries: 2,
                    ..Limits::default()
                },
            ),
            (
                "causal cloud dots",
                Limits {
                    max_cloud_dots: 0,
                    ..Limits::default()
                },
            ),
        ];
        for (limit, limits) in cases {
            let dir = tempfile::tempdir().unwrap();
            let mut a = open_with(&dir, 1, limits).unwrap();
            a.receive(&foreign(2, 1, &[], &[(1, 1)], &[])).unwrap();
            let before = view(&a);
            let excess = match limit {
                "live dots per quad" => foreign(2, 2, &[], &[(1, 2)], &[]),
                "visible quads" => foreign(2, 2, &[], &[(2, 2)], &[]),
                "causal clock entries" => foreign(3, 1, &[], &[], &[]),
                _ => foreign(2, 2, &[], &[(1, 3)], &[]),
            };
            match a.receive(&excess) {
                Err(CrdtError::AtCapacity { what, .. }) => assert_eq!(what, limit),
                other => panic!("{limit}: {other:?}"),
            }
            assert_eq!(view(&a), before);
            a.checkpoint(&all()).unwrap();
            // Replacing the one quad stays within every limit.
            a.receive(&foreign(2, 2, &[], &[(2, 2)], &[(1, dot(2, 1))]))
                .unwrap();
            assert_eq!(visible(&a), BTreeSet::from([quad(2)]));
            a.checkpoint(&all()).unwrap();
        }
    }

    #[test]
    fn an_unloadable_snapshot_is_not_written_and_the_journal_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            max_snapshot_bytes: 16,
            ..Limits::default()
        };
        let mut a = open_with(&dir, 1, limits.clone()).unwrap();
        edit(&mut a, &[1], &[]);
        assert!(matches!(
            a.checkpoint(&all()),
            Err(CrdtError::AtCapacity {
                what: "snapshot bytes",
                ..
            })
        ));
        let before = view(&a);
        drop(a);
        assert!(!dir.path().join(SNAPSHOT_FILE).exists());
        assert_eq!(view(&open_with(&dir, 1, limits).unwrap()), before);
    }
}
