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

use crate::codec::{basis_size_bound, MAX_DOT_SIZE_BOUND};
use crate::envelope::{Admission, DeltaEnvelope, DottedAdd, Limits, ObservedRemove};
use crate::id::{Dot, EnvelopeId, ReplicaId};
use crate::journal::{write_snapshot_file, AppendOutcome, Journal, Snapshot};
use crate::quad::CanonicalQuad;
use crate::state::{DatasetState, LocalDelta};
use crate::summary::CausalSummary;
use crate::sync::MAX_HELLO_SUMMARY_BYTES;
use crate::CrdtError;
use std::collections::BTreeMap;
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
        Ok(Replica {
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
        self.next_after(self.frontier.max_counter(&self.id))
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
        if !self.state.context().includes(&delta.basis) {
            return Err(CrdtError::Invalid {
                what: "local delta",
                reason: "was prepared against a state this replica has not incorporated".into(),
            });
        }
        let mut counter = self.state.context().max_counter(&self.id);
        let mut adds = Vec::with_capacity(delta.adds.len());
        for quad in delta.adds {
            counter = self.next_after(counter)?;
            let dot = Dot::new(self.id.clone(), counter)?;
            adds.push(DottedAdd { quad, dot });
        }
        self.seal_parts(delta.basis, adds, delta.removes)
    }

    /// Journals and applies an envelope from [`Replica::seal`]. Everything but
    /// I/O has been checked there.
    pub(crate) fn commit_sealed(&mut self, envelope: &DeltaEnvelope) -> Result<(), CrdtError> {
        self.journal
            .append_decoded(envelope.id(), &envelope.encode())?;
        self.incorporate(envelope);
        Ok(())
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
        let copy = self.seal_parts(
            original.basis().clone(),
            original.adds().to_vec(),
            original.removes().to_vec(),
        )?;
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
    /// advancing too and joining a [`Replica::snapshot`]. An envelope of this
    /// replica that the group had not accepted can be
    /// [reissued](Replica::reissue). [`Replica::checkpoint`] prunes old
    /// envelopes like any others.
    ///
    /// Causal stability starts again from nothing, since it is relative to the
    /// members of one epoch. Agreeing on the epoch and its members is outside
    /// this crate.
    pub fn advance_epoch(&mut self, new: u64) -> Result<(), CrdtError> {
        let outcome = self.journal.advance_epoch(new);
        // The journal can be in the new epoch and still report that the last
        // sync failed.
        if self.admission().epoch == new {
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
    /// would outgrow what a snapshot, the `basis` of a commit or a
    /// [`crate::SyncHello`] may hold. Nothing has changed, and the envelope is
    /// not in the frontier, so peers will offer it again. Take envelopes that
    /// fill gaps first: they make room.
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
        self.check_summary(
            self.state.context(),
            state.context(),
            self.limits.max_basis_bytes(),
        )?;
        self.check_summary(&self.frontier, &frontier, MAX_HELLO_SUMMARY_BYTES)?;
        let mut stability = self.stability.clone();
        stability.union(snapshot.stability());
        self.persist(&self.snapshot_of(&state, &frontier, &stability)?)?;
        self.state = state;
        self.frontier = frontier;
        self.stability = stability;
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

    /// Validates one envelope of this replica under the next sequence and the
    /// current epoch.
    fn seal_parts(
        &self,
        basis: CausalSummary,
        adds: Vec<DottedAdd>,
        removes: Vec<ObservedRemove>,
    ) -> Result<DeltaEnvelope, CrdtError> {
        let Admission { dataset, epoch } = self.admission().clone();
        let sequence = self.next_sequence()?;
        let id = self.id.clone();
        let envelope = DeltaEnvelope::new(dataset, epoch, id, sequence, basis, adds, removes)?;
        self.state.check(&envelope)?;
        self.check_limits(&envelope)?;
        // What decodes here, peers under the same limits can decode too.
        DeltaEnvelope::decode(&envelope.encode(), self.admission(), &self.limits)
    }

    fn incorporate(&mut self, envelope: &DeltaEnvelope) {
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

    fn next_after(&self, counter: u64) -> Result<u64, CrdtError> {
        counter.checked_add(1).ok_or_else(|| CrdtError::Invalid {
            what: "replica id",
            reason: "its counter space is exhausted; allocate a new replica identifier".into(),
        })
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
    /// [`Snapshot::decode`] enforces, leave a later commit no room for data, or
    /// make the frontier too large to announce.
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
        let removed = envelope.removes().iter().flat_map(|remove| &remove.dots);
        let dots = envelope.adds().iter().map(|add| &add.dot).chain(removed);
        self.check_growth(
            context,
            dots.cloned().collect(),
            self.limits.max_basis_bytes(),
        )?;
        self.check_growth(&self.frontier, vec![envelope.id()], MAX_HELLO_SUMMARY_BYTES)
    }

    /// [`Replica::check_summary`] for `summary` grown by `dots`.
    fn check_growth(
        &self,
        summary: &CausalSummary,
        dots: Vec<Dot>,
        max_bytes: usize,
    ) -> Result<(), CrdtError> {
        let clock = summary.clock().len() + 1 + dots.len();
        let cloud = summary.cloud().len() + dots.len();
        if clock <= self.limits.max_clock_entries
            && cloud <= self.limits.max_cloud_dots
            && (clock + cloud).saturating_mul(MAX_DOT_SIZE_BOUND) <= max_bytes
        {
            return Ok(());
        }
        // Possibly close to a limit: measure, since a dot may also close a gap.
        let mut grown = summary.clone();
        for dot in dots {
            grown.insert(dot);
        }
        self.check_summary(summary, &grown, max_bytes)
    }

    /// Refuses to let a summary grow from `before` to `after` beyond the count
    /// limits or `max_bytes`. A place in the clock is kept for this replica, so
    /// that its first commit always fits. A change that does not make things
    /// worse is let through even above a limit, because it may be what brings
    /// the summary back below.
    fn check_summary(
        &self,
        before: &CausalSummary,
        after: &CausalSummary,
        max_bytes: usize,
    ) -> Result<(), CrdtError> {
        let measure = |summary: &CausalSummary| {
            let own = usize::from(!summary.clock().contains_key(&self.id));
            [
                summary.clock().len() + own,
                summary.cloud().len(),
                basis_size_bound(summary, &self.id),
            ]
        };
        let limits = [
            ("causal clock entries", self.limits.max_clock_entries),
            ("causal cloud dots", self.limits.max_cloud_dots),
            ("causal summary bytes", max_bytes),
        ];
        for ((before, len), (what, max)) in
            measure(before).into_iter().zip(measure(after)).zip(limits)
        {
            if len > max && len > before {
                return Err(CrdtError::AtCapacity { what, len, max });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(open(&dir, 1).state().len(), 1);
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
        let mut a = open_with(&dir, 1, limits).unwrap();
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
        assert_eq!(view(&a), before);
        // Replacing the quad stays within the limit.
        edit(&mut a, &[2], &[1]);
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
            ("causal summary bytes", base.clone()),
            (
                "causal cloud dots",
                Limits {
                    max_cloud_dots: 5,
                    ..base.clone()
                },
            ),
            (
                "causal clock entries",
                Limits {
                    max_clock_entries: 5,
                    ..base
                },
            ),
        ];
        for (limit, limits) in cases {
            let dir = tempfile::tempdir().unwrap();
            let mut a = open_with(&dir, 1, limits.clone()).unwrap();
            // Fill the store and one quad's dots, then the limit in question,
            // with removals of dots that nobody has minted.
            a.receive(&foreign(2, 1, &[], &[(1, 1)], &[])).unwrap();
            a.receive(&foreign(3, 1, &[], &[(1, 1), (2, 2)], &[]))
                .unwrap();
            let phantom = |n: u64| match limit {
                "causal clock entries" => dot(8 + n as u8, 1),
                _ => dot(9, 2 * n),
            };
            let forged = |n: u64| foreign(2, n + 1, &[], &[], &[(100 + n, phantom(n))]);
            let mut n = 1;
            let refused = loop {
                match a.receive(&forged(n)) {
                    Ok(_) => n += 1,
                    Err(CrdtError::AtCapacity { what, .. }) => break what,
                    Err(e) => panic!("{limit}: {e}"),
                }
            };
            assert_eq!(refused, limit);
            assert!(!a.frontier().contains(&dot(2, n + 1)));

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
            if limit != "causal clock entries" {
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
                what: "causal summary bytes",
                max: 3072,
                ..
            })
        ));
        assert_eq!(view(&a), before);
        assert!(!dir.path().join(SNAPSHOT_FILE).exists());
        a.join_snapshot(&peer(800, &[])).unwrap();
        edit(&mut a, &[1], &[]);
    }

    #[test]
    fn the_frontier_never_outgrows_a_hello() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(&dir, 1);
        let none = CausalSummary::new();
        let id = ReplicaId::new([9; crate::id::MAX_REPLICA_ID_BYTES]).unwrap();
        let frontier = |len: u64| {
            let cloud = (1..=len).map(|n| Dot::new(id.clone(), 2 * n).unwrap());
            CausalSummary::from_parts(BTreeMap::new(), cloud.collect()).unwrap()
        };
        let fits = |len| a.check_summary(&none, &frontier(len), MAX_HELLO_SUMMARY_BYTES);
        let largest = (1..20_000)
            .step_by(100)
            .take_while(|&n| fits(n).is_ok())
            .last();
        assert!(matches!(
            fits(largest.unwrap() + 100),
            Err(CrdtError::AtCapacity {
                what: "causal summary bytes",
                ..
            })
        ));
        let dataset = DatasetId::new(&format!("https://ex/{}", "d".repeat(4096 - 11))).unwrap();
        let admission = Admission::new(dataset.clone(), u64::MAX);
        let hello = crate::SyncHello::new(dataset, u64::MAX, frontier(largest.unwrap()));
        crate::SyncHello::decode(&hello.encode(), &admission, &Limits::default()).unwrap();
        // So is what a joined snapshot and one more envelope would add.
        let mut a = a;
        let too_large = frontier(largest.unwrap() + 100);
        let peer = bare_snapshot(
            "https://ex/d",
            none.clone(),
            too_large.clone(),
            none.clone(),
        );
        assert!(matches!(
            a.join_snapshot(&peer),
            Err(CrdtError::AtCapacity {
                what: "causal summary bytes",
                ..
            })
        ));
        let full = Replica {
            frontier: too_large,
            ..a
        };
        let next = DeltaEnvelope::decode(
            &foreign(3, 2, &[], &[], &[]),
            full.admission(),
            &Limits::default(),
        );
        assert!(matches!(
            full.check_limits(&next.unwrap()),
            Err(CrdtError::AtCapacity { .. })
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

    #[test]
    fn an_exhausted_counter_lineage_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let a = open(&dir, 1);
        assert!(a.next_after(u64::MAX).is_err());
        assert_eq!(a.next_after(u64::MAX - 1).unwrap(), u64::MAX);
    }
}
