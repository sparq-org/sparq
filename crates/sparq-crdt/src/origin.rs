//! SPARQL Update at the origin (feature `origin-update`): one replica that
//! turns each request into the concrete quads it deletes and inserts, and
//! commits those as one envelope (`CRDT-UPD-*`).
//!
//! `WHERE` patterns are evaluated here, once, by `sparq-engine`, against the
//! dataset this replica shows. Peers receive quads and dots, never the request,
//! so they cannot evaluate it again and need neither this feature nor an engine.

mod keys;
mod request;

use crate::envelope::{Admission, DeltaEnvelope, Limits};
use crate::id::{EnvelopeId, ReplicaId};
use crate::journal::{AppendOutcome, Snapshot};
use crate::quad::CanonicalQuad;
use crate::replica::Replica;
use crate::skolem::{SkolemBase, SkolemId};
use crate::state::DatasetState;
use crate::summary::CausalSummary;
use crate::CrdtError;
use keys::{decode_recorded, KeyLog};
use oxrdf::{BlankNode, GraphName, NamedNode, NamedOrBlankNode, Quad, Term};
use sparq_core::Graph;
use sparq_engine::{where_update_effects, QueryBudget, UpdateEffect};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::Path;

const KEYS_FILE: &str = "requests.log";

/// How much un-merged change the query view may carry before it is folded into
/// its base, in quads plus new terms. Forking the view copies this much.
const COMPACT_THRESHOLD: usize = 16_384;

/// Why [`OriginEvaluator::update`] did not commit a request. Nothing has
/// changed, except as [`UpdateError::Crdt`] says.
#[derive(Debug)]
#[non_exhaustive]
pub enum UpdateError {
    /// The request is not valid SPARQL 1.1 Update.
    Syntax(String),
    /// The request is valid but the profile excludes it: graph management or
    /// `LOAD`, an RDF 1.2 term, or an IRI in the reserved skolem namespace that
    /// was never minted.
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
    /// Exactly the visible quads of `replica`'s state, with no empty named
    /// graph (`CRDT-SCOPE-2`).
    graph: Graph,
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
    pub fn open(
        dir: &Path,
        id: ReplicaId,
        admission: Admission,
        limits: Limits,
        skolem: SkolemBase,
    ) -> Result<Self, CrdtError> {
        let mut replica = Replica::open(dir, id, admission, limits.clone())?;
        let keys = KeyLog::open(dir.join(KEYS_FILE), &mut replica, &limits)?;
        let graph = materialise(replica.state());
        Ok(OriginEvaluator {
            replica,
            limits,
            skolem,
            keys,
            graph,
            failed: false,
        })
    }

    /// The replica, for its state, frontier and [`Replica::snapshot`].
    pub fn replica(&self) -> &Replica {
        &self.replica
    }

    /// The visible dataset, for [`sparq_engine::query`] and the like.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Evaluates a SPARQL Update request once, here, and commits its effect as
    /// one envelope, which is returned for publication.
    ///
    /// The operations run in source order, each against the result of those
    /// before it, and take effect together or not at all (`CRDT-UPD-BATCH-1`).
    /// Request blank nodes become fresh skolem IRIs. `INSERT DATA`,
    /// `DELETE DATA` and `DELETE`/`INSERT … WHERE` are accepted; everything
    /// else is [`UpdateError::Refused`].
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
        let (deletes, inserts) = self.evaluate(&request::parse(request)?, budget)?;
        let delta = self.replica.state().prepare(inserts, deletes);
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
        self.follow(&envelope);
        Ok(Some(envelope))
    }

    /// [`Replica::receive`].
    pub fn receive(&mut self, canonical_bytes: &[u8]) -> Result<AppendOutcome, CrdtError> {
        self.check_usable()?;
        let outcome = self.replica.receive(canonical_bytes)?;
        if outcome == AppendOutcome::Appended {
            let envelope =
                decode_recorded(canonical_bytes, self.replica.admission(), &self.limits)?;
            self.follow(&envelope);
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
        self.graph = materialise(self.replica.state());
        Ok(())
    }

    /// [`Replica::checkpoint`]. Retries still find pruned envelopes under
    /// their keys.
    pub fn checkpoint(&mut self, prunable: &CausalSummary) -> Result<usize, CrdtError> {
        self.check_usable()?;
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

    /// The net quads `operations` delete and insert. A quad in both sets is
    /// inserted last.
    fn evaluate(
        &mut self,
        operations: &[spargebra::Update],
        budget: &QueryBudget,
    ) -> Result<(BTreeSet<CanonicalQuad>, BTreeSet<CanonicalQuad>), UpdateError> {
        let mut terms = Terms {
            envelope: EnvelopeId::new(self.replica.id().clone(), self.replica.next_sequence()?)?,
            skolems: HashMap::new(),
            known: HashSet::new(),
        };
        let (mut deletes, mut inserts) = (BTreeSet::new(), BTreeSet::new());
        // What the operations so far lead to, once there is a next one to see it.
        let mut working: Option<Graph> = None;
        for (done, operation) in operations.iter().enumerate() {
            for iri in request::iris(operation)? {
                self.check_reserved(&iri, &mut terms)?;
            }
            let view = working.as_ref().unwrap_or(&self.graph);
            let effects = where_update_effects(view, operation, None, budget)
                .map_err(UpdateError::Evaluation)?
                .expect("each operation is one DELETE/INSERT WHERE");
            let (deleted, inserted) = self.concrete(effects, &mut terms)?;
            if done + 1 < operations.len() {
                let working = working.get_or_insert_with(|| self.graph.fork());
                apply(working, &inserted, &deleted);
            }
            inserts.retain(|quad| !deleted.contains(quad));
            inserts.extend(inserted);
            deletes.extend(deleted);
        }
        Ok((deletes, inserts))
    }

    /// The well-formed quads of one operation's effects, as the replicated
    /// dataset names them. Templates may produce ill-formed quads, such as one
    /// with a literal subject, which SPARQL leaves out.
    fn concrete(
        &mut self,
        effects: Vec<UpdateEffect>,
        terms: &mut Terms,
    ) -> Result<(BTreeSet<CanonicalQuad>, BTreeSet<CanonicalQuad>), UpdateError> {
        let (mut deleted, mut inserted) = (BTreeSet::new(), BTreeSet::new());
        for effect in effects {
            let UpdateEffect::Delta {
                slot,
                inserts,
                deletes,
            } = effect
            else {
                unreachable!("DELETE/INSERT WHERE changes quads only");
            };
            for triple in deletes {
                // What has no canonical form is not in the dataset.
                let quad = quad(slot.clone(), triple).and_then(|quad| {
                    CanonicalQuad::from_quad(&quad, self.limits.max_quad_bytes).ok()
                });
                deleted.extend(quad);
            }
            for triple in inserts {
                let slot = slot.clone().map(|name| self.skolemise(name, terms));
                let triple = triple.map(|term| self.skolemise(term, terms));
                let Some(quad) = quad(slot, triple) else {
                    continue;
                };
                self.check_minted(&quad, terms)?;
                let quad = CanonicalQuad::from_quad(&quad, self.limits.max_quad_bytes);
                inserted.insert(quad.map_err(|e| match e {
                    // An expression can compute an RDF 1.2 term.
                    CrdtError::Invalid { reason, .. } => UpdateError::Refused(reason),
                    other => other.into(),
                })?);
            }
        }
        Ok((deleted, inserted))
    }

    /// Replaces a blank node by its skolem IRI (`CRDT-BNODE-1/3`). The engine
    /// has already given each scope that needs one its own fresh node.
    fn skolemise(&self, term: Term, terms: &mut Terms) -> Term {
        let Term::BlankNode(node) = term else {
            return term;
        };
        let index = terms.skolems.len() as u64;
        let iri = terms.skolems.entry(node).or_insert_with(|| {
            let iri = self.skolem.mint(&SkolemId {
                dataset: self.replica.admission().dataset.clone(),
                envelope: terms.envelope.clone(),
                index,
            });
            terms.known.insert(iri.as_str().to_owned());
            iri
        });
        iri.clone().into()
    }

    /// Refuses a computed IRI under the skolem base that was never minted: a
    /// request can build one with `IRI()` or a `BASE`.
    fn check_minted(&mut self, quad: &Quad, terms: &mut Terms) -> Result<(), UpdateError> {
        if let NamedOrBlankNode::NamedNode(iri) = &quad.subject {
            self.check_reserved(iri.as_str(), terms)?;
        }
        self.check_reserved(quad.predicate.as_str(), terms)?;
        match &quad.object {
            Term::NamedNode(iri) => self.check_reserved(iri.as_str(), terms)?,
            Term::Literal(literal) => self.check_reserved(literal.datatype().as_str(), terms)?,
            _ => {}
        }
        if let GraphName::NamedNode(iri) = &quad.graph_name {
            self.check_reserved(iri.as_str(), terms)?;
        }
        Ok(())
    }

    /// Refuses `iri` if it lies under the skolem base and is not known to have
    /// been minted (`CRDT-BNODE-3`).
    fn check_reserved(&mut self, iri: &str, terms: &mut Terms) -> Result<(), UpdateError> {
        if !self.skolem.is_reserved(iri) || terms.known.contains(iri) {
            return Ok(());
        }
        if !self.is_minted(iri)? {
            return Err(UpdateError::Refused(format!(
                "<{iri}> is in the namespace reserved for skolem IRIs, and no such IRI was minted"
            )));
        }
        terms.known.insert(iri.to_owned());
        Ok(())
    }

    /// True iff `iri` has been in the dataset, as far as the query view or the
    /// journal still shows it.
    fn is_minted(&mut self, iri: &str) -> Result<bool, CrdtError> {
        let term = Term::from(NamedNode::new_unchecked(iri));
        let named = self.graph.named();
        if self.graph.id_of(&term).is_some()
            || named
                .iter()
                .any(|(name, graph)| *name == term || graph.id_of(&term).is_some())
        {
            return Ok(true);
        }
        let Some(id) = self.skolem.parse(iri) else {
            return Ok(false);
        };
        let Some(bytes) = self.replica.envelope_bytes(&id.envelope)? else {
            return Ok(false);
        };
        let envelope = decode_recorded(&bytes, self.replica.admission(), &self.limits)?;
        let mentions = |quad: &Quad| {
            Term::from(quad.subject.clone()) == term
                || quad.object == term
                || quad.predicate.as_str() == iri
                || matches!(&quad.graph_name, GraphName::NamedNode(name) if name.as_str() == iri)
        };
        Ok(envelope
            .adds()
            .iter()
            .any(|add| mentions(&add.quad.to_quad())))
    }

    /// Brings the query view up to date with an envelope just incorporated.
    fn follow(&mut self, envelope: &DeltaEnvelope) {
        let added = envelope.adds().iter().map(|add| &add.quad);
        let removed = envelope.removes().iter().map(|remove| &remove.quad);
        let (visible, hidden): (BTreeSet<_>, BTreeSet<_>) = added
            .chain(removed)
            .partition(|quad| self.replica.state().contains(quad));
        apply(&mut self.graph, visible, hidden);
        if self.graph.pending_delta_len() >= COMPACT_THRESHOLD {
            self.graph.compact().expect(IN_MEMORY);
        }
    }
}

/// The terms one request introduces or may use.
struct Terms {
    /// The envelope the request will commit.
    envelope: EnvelopeId,
    skolems: HashMap<BlankNode, NamedNode>,
    /// IRIs under the skolem base that are known to be minted.
    known: HashSet<String>,
}

const IN_MEMORY: &str = "an in-memory graph takes every write";

/// `None` if the terms cannot stand in those positions.
fn quad(slot: Option<Term>, [subject, predicate, object]: [Term; 3]) -> Option<Quad> {
    let subject: NamedOrBlankNode = match subject {
        Term::NamedNode(iri) => iri.into(),
        Term::BlankNode(node) => node.into(),
        _ => return None,
    };
    let Term::NamedNode(predicate) = predicate else {
        return None;
    };
    let graph = match slot {
        None => GraphName::DefaultGraph,
        Some(Term::NamedNode(name)) => name.into(),
        Some(Term::BlankNode(name)) => name.into(),
        Some(_) => return None,
    };
    Some(Quad::new(subject, predicate, object, graph))
}

fn materialise(state: &DatasetState) -> Graph {
    let mut text = String::new();
    for quad in state.quads() {
        text.push_str(quad.as_str());
        text.push('\n');
    }
    Graph::load_dataset(&text, "nquads").expect("canonical quads are N-Quads")
}

/// Removes `deletes`, then adds `inserts`. A named graph exists exactly while it
/// holds a quad.
fn apply<'q>(
    graph: &mut Graph,
    inserts: impl IntoIterator<Item = &'q CanonicalQuad>,
    deletes: impl IntoIterator<Item = &'q CanonicalQuad>,
) {
    type Batch = (Vec<[Term; 3]>, Vec<[Term; 3]>);
    let mut batches: BTreeMap<String, (Option<Term>, Batch)> = BTreeMap::new();
    let mut add = |line: &CanonicalQuad, insert: bool| {
        let quad = line.to_quad();
        let (key, slot) = match quad.graph_name {
            GraphName::NamedNode(name) => (name.as_str().to_owned(), Some(name.into())),
            _ => (String::new(), None),
        };
        let batch = &mut batches
            .entry(key)
            .or_insert_with(|| (slot, Batch::default()))
            .1;
        let triple = [quad.subject.into(), quad.predicate.into(), quad.object];
        if insert { &mut batch.0 } else { &mut batch.1 }.push(triple);
    };
    inserts.into_iter().for_each(|quad| add(quad, true));
    deletes.into_iter().for_each(|quad| add(quad, false));
    for (slot, (inserts, deletes)) in batches.into_values() {
        let Some(name) = slot else {
            graph.apply_delta(&inserts, &deletes).expect(IN_MEMORY);
            continue;
        };
        if !inserts.is_empty() {
            graph.ensure_named(&name).expect(IN_MEMORY);
        }
        let Some(index) = graph.named_graph_index(&name) else {
            continue;
        };
        graph
            .apply_delta_to_named(index, &inserts, &deletes)
            .expect(IN_MEMORY);
        if graph.named()[index].1.is_empty() {
            graph.drop_named_durable(&name).expect(IN_MEMORY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DatasetId;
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
        let length = fs::metadata(dir.path().join(KEYS_FILE)).unwrap().len();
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
        assert_eq!(
            fs::metadata(dir.path().join(KEYS_FILE)).unwrap().len(),
            length
        );
        assert_eq!(keyed(&mut a, INSERT, "k1"), first);
        // The retry of "k2" is the first time it runs.
        assert_ne!(keyed(&mut a, INSERT, "k2"), envelope.encode());
        assert_eq!(a.graph.len(), 2);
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
    fn compaction_keeps_the_query_view_intact() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = open(&dir);
        for batch in 0..5 {
            let quads: String = (0..4_000)
                .map(|n| format!("<http://e/{batch}/{n}> <http://e/p> {n} . "))
                .collect();
            let request = format!("INSERT DATA {{ GRAPH <http://e/g{batch}> {{ {quads} }} }}");
            update(&mut a, &request, None).unwrap();
        }
        assert!(a.graph.pending_delta_len() < COMPACT_THRESHOLD);
        let count = "SELECT * { GRAPH ?g { ?s ?p ?o } }";
        assert_eq!(query(&a.graph, count).unwrap().rows.len(), 20_000);
        update(
            &mut a,
            "DELETE WHERE { GRAPH <http://e/g0> { ?s ?p ?o } }",
            None,
        )
        .unwrap();
        assert_eq!(a.graph.named().len(), 4);
        assert_eq!(query(&a.graph, count).unwrap().rows.len(), 16_000);
    }
}
