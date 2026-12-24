//! One durable replica: a [`DatasetState`] with the [`Journal`] and
//! [`Snapshot`] it recovers from.
//!
//! The journal is the commit point (`CRDT-UPD-1`, `CRDT-WIRE-1`): an envelope
//! is fully validated, then journalled, then applied in memory, so a crash at
//! any point recovers either all of it or none of it. Dot counters and journal
//! sequences are not stored separately. Each allocation takes the next value
//! above everything this replica has observed of itself, and the envelope that
//! records it is durable before the caller can publish it (`CRDT-DOT-1`).

use crate::envelope::{Admission, DeltaEnvelope, DottedAdd, Limits};
use crate::id::{Dot, ReplicaId};
use crate::journal::{read_snapshot_file, write_snapshot_file, AppendOutcome, Journal, Snapshot};
use crate::quad::CanonicalQuad;
use crate::state::{DatasetState, LocalDelta};
use crate::summary::CausalSummary;
use crate::CrdtError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const JOURNAL_FILE: &str = "journal.log";
const SNAPSHOT_FILE: &str = "state.snapshot";

/// A crash-recovering replica of one dataset in one membership epoch.
///
/// The replica owns its directory: opening it twice at the same time, or
/// copying it and opening both copies under one [`ReplicaId`], forks the
/// counter lineage. Nothing locks the directory.
#[derive(Debug)]
pub struct Replica {
    id: ReplicaId,
    admission: Admission,
    limits: Limits,
    snapshot_path: PathBuf,
    journal: Journal,
    state: DatasetState,
    /// Envelopes incorporated through the journal or through a snapshot.
    frontier: CausalSummary,
    stability: CausalSummary,
}

impl Replica {
    /// Opens the replica stored in the existing directory `dir`, creating its
    /// files on first use, and recovers the state from the last snapshot plus
    /// the journal records after it.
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
            let snapshot = read_snapshot_file(&snapshot_path, &admission, &limits)?;
            state = DatasetState::from(&snapshot);
            covered = snapshot.frontier().clone();
            stability = snapshot.stability().clone();
        }
        let journal = Journal::replay(
            &journal_path,
            admission.clone(),
            limits.clone(),
            |envelope| state.apply(&envelope),
        )?;
        if !covered.includes(journal.pruned()) {
            return Err(mismatch(
                "the journal was compacted into a snapshot that is missing or older",
            ));
        }
        let mut frontier = covered;
        frontier.union(journal.frontier());
        Ok(Replica {
            id,
            admission,
            limits,
            snapshot_path,
            journal,
            state,
            frontier,
            stability,
        })
    }

    /// This replica's identifier.
    pub fn id(&self) -> &ReplicaId {
        &self.id
    }

    /// The dataset and membership epoch this replica admits.
    pub fn admission(&self) -> &Admission {
        &self.admission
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
    pub fn commit(&mut self, delta: LocalDelta) -> Result<DeltaEnvelope, CrdtError> {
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
        let envelope = DeltaEnvelope::new(
            self.admission.dataset.clone(),
            self.admission.epoch,
            self.id.clone(),
            self.next_sequence()?,
            delta.basis,
            adds,
            delta.removes,
        )?;
        self.state.check(&envelope)?;
        self.check_limits(&envelope)?;
        // `append` decodes, so peers under the same limits can decode it too.
        self.journal.append(&envelope.encode())?;
        self.incorporate(&envelope);
        Ok(envelope)
    }

    /// Validates, journals, and applies one envelope from a peer. Arrival
    /// order does not matter, and a repeated envelope is a
    /// [`AppendOutcome::Duplicate`].
    ///
    /// Rejected without any change (`CRDT-WIRE-4`, `CRDT-UPD-RETRY-1`):
    /// anything [`DeltaEnvelope::decode`] rejects; a known identity with
    /// different bytes; a dot live here under another quad; an envelope that
    /// would grow the state beyond what a snapshot may hold under this
    /// replica's [`Limits`]; and evidence that this replica lost part of its
    /// own history ([`CrdtError::UncertainLineage`]).
    ///
    /// An identity known only through a snapshot also reports `Duplicate`: its
    /// bytes are gone, so they cannot be compared.
    pub fn receive(&mut self, canonical_bytes: &[u8]) -> Result<AppendOutcome, CrdtError> {
        let envelope = DeltaEnvelope::decode(canonical_bytes, &self.admission, &self.limits)?;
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
        self.check_own_dots(envelope.basis())?;
        for dot in envelope.removes().iter().flat_map(|remove| &remove.dots) {
            if dot.replica() == &self.id && !self.state.context().contains(dot) {
                return Err(self.uncertain_lineage(dot.counter()));
            }
        }
        self.state.check(&envelope)?;
        self.check_limits(&envelope)?;
        self.journal.append_decoded(id, canonical_bytes)?;
        self.incorporate(&envelope);
        Ok(AppendOutcome::Appended)
    }

    /// Up to `max` journalled envelopes that `remote` is missing. A peer still
    /// missing envelopes after all of these needs a [`Replica::snapshot`].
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
    /// joined state is durable before it becomes visible. Rejections are those
    /// of [`Replica::receive`], and leave the replica unchanged.
    pub fn join_snapshot(&mut self, snapshot: &Snapshot) -> Result<(), CrdtError> {
        self.admission.check(snapshot.dataset(), snapshot.epoch())?;
        self.check_own_dots(snapshot.context())?;
        let own_sequence = snapshot.frontier().max_counter(&self.id);
        if own_sequence > self.frontier.max_counter(&self.id) {
            return Err(self.uncertain_lineage(own_sequence));
        }
        let mut state = self.state.clone();
        state.join(&DatasetState::from(snapshot))?;
        let mut frontier = self.frontier.clone();
        frontier.union(snapshot.frontier());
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
    pub fn checkpoint(&mut self, prunable: &CausalSummary) -> Result<usize, CrdtError> {
        self.persist(&self.snapshot()?)?;
        self.journal.compact(prunable)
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
        Snapshot::new(
            self.admission.dataset.clone(),
            self.admission.epoch,
            state.context().clone(),
            state.store().clone(),
            frontier.clone(),
            stability.clone(),
        )
    }

    /// Replaces the durable snapshot, but only by one that will load again:
    /// the journal records it covers may be dropped next.
    fn persist(&self, snapshot: &Snapshot) -> Result<(), CrdtError> {
        Snapshot::decode(&snapshot.encode(), &self.admission, &self.limits)?;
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

    /// Rejects an envelope after which the state would exceed a count limit
    /// that [`Snapshot::decode`] enforces.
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
                return Err(CrdtError::Oversized { what, len, max });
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
        self.check_growth(context, dots.cloned().collect())?;
        self.check_growth(&self.frontier, vec![envelope.id()])
    }

    /// Rejects growing `summary` by `dots` beyond the summary limits.
    fn check_growth(&self, summary: &CausalSummary, dots: Vec<Dot>) -> Result<(), CrdtError> {
        let (clock, cloud) = (summary.clock().len(), summary.cloud().len());
        let (max_clock, max_cloud) = (self.limits.max_clock_entries, self.limits.max_cloud_dots);
        if clock + dots.len() <= max_clock && cloud + dots.len() <= max_cloud {
            return Ok(());
        }
        // Close to a limit: count exactly, since a dot may also close a gap.
        let mut grown = summary.clone();
        for dot in dots {
            grown.insert(dot);
        }
        for (what, len, max) in [
            ("causal clock entries", grown.clock().len(), max_clock),
            ("causal cloud dots", grown.cloud().len(), max_cloud),
        ] {
            if len > max {
                return Err(CrdtError::Oversized { what, len, max });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::ObservedRemove;
    use crate::id::DatasetId;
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

    fn foreign(
        origin: u8,
        sequence: u64,
        basis: &[Dot],
        adds: &[(u64, u64)],
        removes: &[(u64, Dot)],
    ) -> Vec<u8> {
        let mut context = CausalSummary::new();
        for dot in basis {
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
                    max_clock_entries: 1,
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
                Err(CrdtError::Oversized { what, .. }) => assert_eq!(what, limit),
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
            Err(CrdtError::Oversized {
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
