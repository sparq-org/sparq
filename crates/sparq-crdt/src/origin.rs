//! SPARQL Update at the origin (feature `origin-update`): one replica that
//! turns each request into the concrete quads it deletes and inserts, and
//! commits those as one envelope (`CRDT-UPD-*`).
//!
//! `WHERE` patterns are evaluated here, once, by `sparq-engine`, against the
//! dataset this replica shows. Peers receive quads and dots, never the request,
//! so they cannot evaluate it again and need neither this feature nor an engine.

mod keys;
mod request;
mod service;
mod view;

pub use view::{EvaluationContext, QueryView};

use crate::envelope::{Admission, DeltaEnvelope, Limits};
use crate::id::{EnvelopeId, ReplicaId};
use crate::journal::{AppendOutcome, Snapshot};
use crate::replica::Replica;
use crate::skolem::SkolemBase;
use crate::summary::CausalSummary;
use crate::CrdtError;
use keys::{decode_recorded, KeyLog};
use sparq_core::Graph;
use sparq_engine::{QueryBudget, QueryResult};
use std::fmt;
use std::path::Path;

const KEYS_FILE: &str = "requests.log";

/// Why [`OriginEvaluator::update`] did not commit a request. Nothing has
/// changed, except as [`UpdateError::Crdt`] says.
#[derive(Debug)]
#[non_exhaustive]
pub enum UpdateError {
    /// The request is not valid SPARQL 1.1 Update.
    Syntax(String),
    /// The request is valid but the profile excludes it: graph management,
    /// `LOAD`, `SERVICE`, an RDF 1.2 term, or an IRI in the reserved skolem
    /// namespace that was never minted.
    Refused(String),
    /// The engine gave up on a `WHERE` pattern, for example because the
    /// [`QueryBudget`] ran out.
    Evaluation(String),
    /// The idempotency key was already used for a different request.
    KeyReused,
    /// The replica could not commit. After [`CrdtError::Io`] the outcome is
    /// open: the evaluator refuses further updates, and reopening it shows
    /// whether this one was committed. Retry it under the same key.
    Crdt(CrdtError),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Syntax(reason) => write!(f, "invalid SPARQL Update: {reason}"),
            UpdateError::Refused(reason) => write!(f, "update refused: {reason}"),
            UpdateError::Evaluation(reason) => write!(f, "update evaluation failed: {reason}"),
            UpdateError::KeyReused => {
                write!(f, "the idempotency key was used for a different request")
            }
            UpdateError::Crdt(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for UpdateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            UpdateError::Crdt(e) => Some(e),
            _ => None,
        }
    }
}

impl From<CrdtError> for UpdateError {
    fn from(e: CrdtError) -> Self {
        UpdateError::Crdt(e)
    }
}

/// A [`Replica`] that accepts SPARQL Update requests, with its visible dataset
/// kept as a queryable [`Graph`].
///
/// It owns the replica, so every change to the state also reaches the graph.
pub struct OriginEvaluator {
    replica: Replica,
    limits: Limits,
    skolem: SkolemBase,
    keys: KeyLog,
    /// Of `replica`'s state.
    view: QueryView,
    /// Set while a commit is in progress, and left set if it fails: what
    /// reached the disk is then unknown until the logs are read again.
    failed: bool,
}

impl fmt::Debug for OriginEvaluator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OriginEvaluator")
            .field("replica", &self.replica)
            .field("skolem", &self.skolem)
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl OriginEvaluator {
    /// Opens the replica in `dir` as [`Replica::open`] does, together with its
    /// record of idempotency keys, and builds the query view.
    ///
    /// `skolem` is a setting of the dataset: every origin must use the same
    /// base, reserved for minted IRIs (`CRDT-BNODE-2`).
    ///
    /// Fails with [`CrdtError::CorruptJournal`] if the journal was pruned through
    /// a plain [`Replica`] and so no longer shows whether the last idempotency
    /// key was committed. The error names the file and the key. All other keys
    /// are sound, but the way out is to delete that file, `requests.log`, and
    /// this forgets **every** key: a late retry of any earlier request then runs
    /// again as a new one. Delete it only when no such retry can come.
    pub fn open(
        dir: &Path,
        id: ReplicaId,
        admission: Admission,
        limits: Limits,
        skolem: SkolemBase,
    ) -> Result<Self, CrdtError> {
        let mut replica = Replica::open(dir, id, admission, limits.clone())?;
        let keys = KeyLog::open(dir.join(KEYS_FILE), &mut replica, &limits)?;
        let view = QueryView::new(replica.state());
        Ok(OriginEvaluator {
            replica,
            limits,
            skolem,
            keys,
            view,
            failed: false,
        })
    }

    /// The replica, for its state, frontier and [`Replica::snapshot`].
    pub fn replica(&self) -> &Replica {
        &self.replica
    }

    /// Evaluates a query on the visible dataset: see [`QueryView::query`].
    pub fn query(&self, query: &str, budget: &QueryBudget) -> Result<QueryResult, String> {
        self.view.query(query, budget)
    }

    /// The visible dataset, for other entry points of [`sparq_engine`]: see
    /// [`QueryView::graph`].
    pub fn graph(&self) -> &Graph {
        self.view.graph()
    }

    /// Evaluates a SPARQL Update request once, here, and commits its effect as
    /// one envelope, which is returned for publication.
    ///
    /// The operations run in source order, each against the result of those
    /// before it, and take effect together or not at all (`CRDT-UPD-BATCH-1`).
    /// Request blank nodes become fresh skolem IRIs. `INSERT DATA`,
    /// `DELETE DATA` and `DELETE`/`INSERT … WHERE` without `SERVICE` are accepted;
    /// everything else is [`UpdateError::Refused`].
    ///
    /// With a `key`, a retry of the same request returns the envelope that the
    /// first attempt committed, also after a restart, and changes nothing. A
    /// request with no effect commits an empty envelope to remember its key;
    /// without a key it commits nothing and returns `None`.
    pub fn update(
        &mut self,
        request: &str,
        key: Option<&str>,
        budget: &QueryBudget,
    ) -> Result<Option<DeltaEnvelope>, UpdateError> {
        self.check_usable()?;
        let digest = keys::digest(request);
        if let Some(key) = key {
            if key.len() > keys::MAX_KEY_BYTES {
                return Err(CrdtError::Oversized {
                    what: "idempotency key bytes",
                    len: key.len(),
                    max: keys::MAX_KEY_BYTES,
                }
                .into());
            }
            if let Some((known, bytes)) = self.keys.get(key)? {
                if known != digest {
                    return Err(UpdateError::KeyReused);
                }
                let envelope = decode_recorded(&bytes, self.replica.admission(), &self.limits)?;
                return Ok(Some(envelope));
            }
        }
        let id = EnvelopeId::new(self.replica.id().clone(), self.replica.next_sequence()?)?;
        let admission = self.replica.admission().clone();
        let context = EvaluationContext {
            envelope: &id,
            admission: &admission,
            skolem: &self.skolem,
            limits: &self.limits,
        };
        let (state, journal) = self.replica.state_and_journal();
        let journalled = |id: &EnvelopeId| journal.get(id);
        let delta = self
            .view
            .evaluate(state, request, context, budget, journalled)?;
        if delta.is_empty() && key.is_none() {
            return Ok(None);
        }
        let envelope = self.replica.seal(delta)?;
        self.failed = true;
        if let Some(key) = key {
            self.keys.record(key, digest, &envelope)?;
        }
        self.replica.commit_sealed(&envelope)?;
        self.failed = false;
        self.view.follow(self.replica.state(), &envelope);
        Ok(Some(envelope))
    }

    /// [`Replica::receive`].
    pub fn receive(&mut self, canonical_bytes: &[u8]) -> Result<AppendOutcome, CrdtError> {
        self.check_usable()?;
        let outcome = self.replica.receive(canonical_bytes)?;
        if outcome == AppendOutcome::Appended {
            let envelope =
                decode_recorded(canonical_bytes, self.replica.admission(), &self.limits)?;
            self.view.follow(self.replica.state(), &envelope);
        }
        Ok(outcome)
    }

    /// [`Replica::serve_missing`].
    pub fn serve_missing(
        &mut self,
        remote: &CausalSummary,
        max: usize,
    ) -> Result<Vec<Vec<u8>>, CrdtError> {
        self.replica.serve_missing(remote, max)
    }

    /// [`Replica::join_snapshot`]. Rebuilds the query view.
    pub fn join_snapshot(&mut self, snapshot: &Snapshot) -> Result<(), CrdtError> {
        self.check_usable()?;
        self.replica.join_snapshot(snapshot)?;
        self.view = QueryView::new(self.replica.state());
        Ok(())
    }

    /// [`Replica::checkpoint`]. Retries still find pruned envelopes under
    /// their keys.
    ///
    /// Do not prune the directory of an evaluator through a plain [`Replica`]:
    /// [`OriginEvaluator::open`] may then fail, also after a clean shutdown.
    pub fn checkpoint(&mut self, prunable: &CausalSummary) -> Result<usize, CrdtError> {
        self.check_usable()?;
        self.failed = true;
        self.keys.settle()?;
        self.failed = false;
        self.replica.checkpoint(prunable)
    }

    /// [`Replica::advance_epoch`]. A retry of a request from an earlier epoch
    /// still returns its original envelope, which peers now refuse; see
    /// [`OriginEvaluator::reissue`].
    pub fn advance_epoch(&mut self, new: u64) -> Result<(), CrdtError> {
        self.check_usable()?;
        self.replica.advance_epoch(new)
    }

    /// [`Replica::reissue`].
    pub fn reissue(&mut self, id: &EnvelopeId) -> Result<DeltaEnvelope, CrdtError> {
        self.check_usable()?;
        self.replica.reissue(id)
    }

    /// Forgets every idempotency key for which `keep` returns false, given the
    /// key and the journal sequence it committed, and returns how many went.
    /// Keys are otherwise kept for ever. A request retried under a forgotten
    /// key is evaluated again as a new one.
    pub fn retain_keys(&mut self, keep: impl FnMut(&str, u64) -> bool) -> Result<usize, CrdtError> {
        self.check_usable()?;
        self.failed = true;
        let dropped = self.keys.retain(keep)?;
        self.failed = false;
        Ok(dropped)
    }

    fn check_usable(&self) -> Result<(), CrdtError> {
        if self.failed {
            return Err(CrdtError::Io(std::io::Error::other(
                "an earlier commit failed; reopen the replica to recover",
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DatasetId;
    use crate::journal::{frame, steps, Step};
    use crate::quad::CanonicalQuad;
    use crate::state::DatasetState;
    use sparq_engine::query;
    use std::fs;
    use tempfile::TempDir;

    const DATASET: &str = "https://ex.test/d";

    fn open(dir: &TempDir) -> OriginEvaluator {
        try_open(dir).unwrap()
    }

    fn try_open(dir: &TempDir) -> Result<OriginEvaluator, CrdtError> {
        OriginEvaluator::open(
            dir.path(),
            ReplicaId::new(*b"a").unwrap(),
            Admission::new(DatasetId::new(DATASET).unwrap(), 0),
            Limits::default(),
            SkolemBase::new("https://ex.test/genid/").unwrap(),
        )
    }

    fn update(
        origin: &mut OriginEvaluator,
        request: &str,
        key: Option<&str>,
    ) -> Result<Option<DeltaEnvelope>, UpdateError> {
        origin.update(request, key, &QueryBudget::unlimited())
    }

    fn keyed(origin: &mut OriginEvaluator, request: &str, key: &str) -> Vec<u8> {
        update(origin, request, Some(key))
            .unwrap()
            .unwrap()
            .encode()
    }

    fn view(origin: &OriginEvaluator) -> (DatasetState, CausalSummary) {
        (
            origin.replica.state().clone(),
            origin.replica.frontier().clone(),
        )
    }

    const INSERT: &str = "INSERT DATA { _:b <http://e/p> 1 }";

    #[test]
    fn a_crash_between_the_key_and_the_commit_leaves_neither() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir);
        let first = keyed(&mut a, INSERT, "k1");
        let before = view(&a);
        // The commit of "k2" up to and including its key record.
        let delta = a.replica.state().prepare([], []);
        let envelope = a.replica.seal(delta).unwrap();
        a.keys
            .record("k2", keys::digest(INSERT), &envelope)
            .unwrap();
        drop(a);
        let mut a = open(&dir);
        assert_eq!(view(&a), before);
        assert_eq!(a.keys.get("k2").unwrap(), None);
        assert_eq!(keyed(&mut a, INSERT, "k1"), first);
        // The retry of "k2" is the first time it runs.
        assert_ne!(keyed(&mut a, INSERT, "k2"), envelope.encode());
        assert_eq!(a.graph().len(), 2);
    }

    #[test]
    fn a_key_record_overtaken_by_another_commit_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir);
        let envelope = a.replica.seal(a.replica.state().prepare([], [])).unwrap();
        a.keys.record("k", keys::digest(INSERT), &envelope).unwrap();
        // Something else then took the sequence without looking at the keys.
        let quad = CanonicalQuad::parse("<http://e/s> <http://e/p> \"x\" .", 99).unwrap();
        a.replica
            .commit(a.replica.state().prepare([quad], []))
            .unwrap();
        drop(a);
        let mut a = open(&dir);
        assert_eq!(a.keys.get("k").unwrap(), None);
    }

    #[test]
    fn a_torn_key_record_is_dropped_and_corruption_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEYS_FILE);
        let mut a = open(&dir);
        let first = keyed(&mut a, INSERT, "k1");
        drop(a);
        let good = fs::read(&path).unwrap();
        fs::write(&path, [&good[..], &good[..50]].concat()).unwrap();
        let mut a = open(&dir);
        assert_eq!(keyed(&mut a, INSERT, "k1"), first);
        keyed(&mut a, INSERT, "k2");
        drop(a);
        assert!(open(&dir).keys.get("k2").unwrap().is_some());
        let mut bad = fs::read(&path).unwrap();
        bad[60] ^= 1;
        fs::write(&path, bad).unwrap();
        assert!(matches!(
            try_open(&dir),
            Err(CrdtError::CorruptJournal { offset: 0, .. })
        ));
    }

    #[test]
    fn a_key_log_has_only_the_records_it_knows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEYS_FILE);
        keyed(&mut open(&dir), INSERT, "k");
        let good = fs::read(&path).unwrap();
        let (key, settled) = (4, 5);
        for (record_type, payload, refused) in [
            (settled, &[][..], None),
            (settled, &[0], Some("unexpected record type")),
            (3, &[], Some("unexpected record type")),
            (key, &[], Some("malformed record")),
            (key, &[0], Some("malformed record")),
        ] {
            fs::write(&path, [&good[..], &frame(record_type, payload)].concat()).unwrap();
            match (try_open(&dir), refused) {
                (Ok(mut a), None) => assert!(a.keys.get("k").unwrap().is_some()),
                (Err(CrdtError::CorruptJournal { offset, reason }), Some(expected)) => {
                    assert_eq!(offset, good.len() as u64);
                    assert_eq!(reason, format!("idempotency log: {expected}"));
                }
                (got, _) => panic!("{record_type}: {:?}", got.err()),
            }
        }
    }

    #[test]
    fn keys_of_a_lost_journal_are_not_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir);
        keyed(&mut a, INSERT, "k1");
        keyed(&mut a, INSERT, "k2");
        drop(a);
        fs::remove_file(dir.path().join("journal.log")).unwrap();
        assert!(matches!(
            try_open(&dir),
            Err(CrdtError::CorruptJournal { .. })
        ));
    }

    #[test]
    fn a_failed_commit_stops_updates_until_reopened() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir);
        update(&mut a, INSERT, None).unwrap();
        // The key log cannot be created where a directory stands.
        fs::create_dir(dir.path().join(KEYS_FILE)).unwrap();
        let before = view(&a);
        let io = |result| matches!(result, Err(UpdateError::Crdt(CrdtError::Io(_))));
        assert!(io(update(&mut a, INSERT, Some("k"))));
        assert!(io(update(&mut a, INSERT, None)));
        assert_eq!(view(&a), before);
        drop(a);
        fs::remove_dir(dir.path().join(KEYS_FILE)).unwrap();
        let mut a = open(&dir);
        assert_eq!(view(&a), before);
        update(&mut a, INSERT, Some("k")).unwrap();
    }

    #[test]
    fn an_error_of_the_replica_is_the_source_of_an_update_error() {
        use std::error::Error as _;
        let error = UpdateError::from(CrdtError::UnsupportedFormat { found: "x".into() });
        assert_eq!(error.to_string(), error.source().unwrap().to_string());
        assert!(UpdateError::KeyReused.source().is_none());
    }

    #[test]
    fn compaction_keeps_the_query_view_intact() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir);
        assert!(format!("{a:?}").starts_with("OriginEvaluator { replica: "));
        assert_eq!(format!("{:?}", a.view), "QueryView { .. }");
        update(&mut a, "INSERT DATA { <http://e/s> <http://e/p> 1 }", None).unwrap();
        assert!(a.graph().pending_delta_len() > 0, "too small to compact");
        for batch in 0..5 {
            let quads: String = (0..4_000)
                .map(|n| format!("<http://e/{batch}/{n}> <http://e/p> {n} . "))
                .collect();
            let request = format!("INSERT DATA {{ GRAPH <http://e/g{batch}> {{ {quads} }} }}");
            update(&mut a, &request, None).unwrap();
        }
        assert!(a.graph().pending_delta_len() < view::COMPACT_THRESHOLD);
        let count = "SELECT * { GRAPH ?g { ?s ?p ?o } }";
        assert_eq!(query(a.graph(), count).unwrap().rows.len(), 20_000);
        update(
            &mut a,
            "DELETE WHERE { GRAPH <http://e/g0> { ?s ?p ?o } }",
            None,
        )
        .unwrap();
        assert_eq!(a.graph().named().len(), 4);
        assert_eq!(query(a.graph(), count).unwrap().rows.len(), 16_000);
    }

    #[test]
    fn a_reopened_key_log_is_in_its_directory_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir);
        keyed(&mut a, INSERT, "k1");
        drop(a);
        let mut replica = plain(&dir, b"a");
        steps::fail_next(Step::SyncDir);
        let path = dir.path().join(KEYS_FILE);
        assert!(matches!(
            KeyLog::open(path, &mut replica, &Limits::default()),
            Err(CrdtError::Io(_))
        ));
    }

    /// Opens the directory as a plain replica.
    fn plain(dir: &TempDir, id: &[u8]) -> Replica {
        Replica::open(
            dir.path(),
            ReplicaId::new(id).unwrap(),
            Admission::new(DatasetId::new(DATASET).unwrap(), 0),
            Limits::default(),
        )
        .unwrap()
    }

    #[test]
    fn a_last_key_that_pruning_left_undecided_is_not_accepted() {
        for confirmed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut a = open(&dir);
            if confirmed {
                keyed(&mut a, INSERT, "k");
                a.checkpoint(&CausalSummary::new()).unwrap();
            } else {
                let envelope = a.replica.seal(a.replica.state().prepare([], [])).unwrap();
                a.keys.record("k", keys::digest(INSERT), &envelope).unwrap();
            }
            drop(a);
            // A plain replica takes the sequence, and prunes what it was used for.
            let mut b = plain(&dir, b"a");
            b.commit(b.state().prepare([], [])).unwrap();
            let all = b.frontier().clone();
            b.checkpoint(&all).unwrap();
            drop(b);
            match try_open(&dir) {
                Ok(mut a) => assert!(confirmed && a.keys.get("k").unwrap().is_some()),
                Err(CrdtError::CorruptJournal { offset: 0, reason }) => {
                    let path = dir.path().join(KEYS_FILE);
                    assert!(!confirmed && reason.contains(path.to_str().unwrap()));
                    assert!(reason.contains("\"k\" (sequence 1)"), "{reason}");
                }
                Err(other) => panic!("{other}"),
            }
        }
    }

    #[test]
    fn a_key_that_a_later_record_confirms_stays_confirmed() {
        // How the log goes on after the committed "k1".
        for later in ["uncommitted key", "torn key", "forgotten key"] {
            let dir = tempfile::tempdir().unwrap();
            let mut a = open(&dir);
            let first = keyed(&mut a, INSERT, "k1");
            if later == "forgotten key" {
                keyed(&mut a, INSERT, "k2");
                a.retain_keys(|key, _| key == "k1").unwrap();
            } else {
                let envelope = a.replica.seal(a.replica.state().prepare([], [])).unwrap();
                let digest = keys::digest(INSERT);
                a.keys.record("k2", digest, &envelope).unwrap();
            }
            drop(a);
            if later == "torn key" {
                let path = dir.path().join(KEYS_FILE);
                let log = fs::read(&path).unwrap();
                fs::write(&path, &log[..log.len() - 1]).unwrap();
            }
            let mut b = plain(&dir, b"a");
            let all = b.frontier().clone();
            b.checkpoint(&all).unwrap();
            drop(b);
            // The first time may remove what confirms the key.
            for _ in 0..2 {
                let mut a = try_open(&dir).unwrap_or_else(|e| panic!("{later}: {e}"));
                assert_eq!(keyed(&mut a, INSERT, "k1"), first);
                assert_eq!(a.keys.get("k2").unwrap(), None);
            }
        }
    }

    #[test]
    fn keys_of_another_replica_are_not_accepted() {
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        keyed(&mut open(&dir), INSERT, "k");
        assert!(matches!(
            KeyLog::open(
                dir.path().join(KEYS_FILE),
                &mut plain(&other, b"b"),
                &Limits::default()
            ),
            Err(CrdtError::CorruptJournal { reason, .. }) if reason.contains("another replica")
        ));
    }
}
