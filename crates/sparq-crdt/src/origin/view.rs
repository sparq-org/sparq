//! The query view of a replicated dataset, and the evaluation of SPARQL Update
//! requests on it.

use super::keys::decode_recorded;
use super::{request, UpdateError};
use crate::envelope::{Admission, DeltaEnvelope, Limits};
use crate::id::EnvelopeId;
use crate::quad::CanonicalQuad;
use crate::skolem::{SkolemBase, SkolemId};
use crate::state::{DatasetState, LocalDelta};
use crate::CrdtError;
use oxrdf::{BlankNode, GraphName, NamedNode, NamedOrBlankNode, Quad, Term};
use sparq_core::Graph;
use sparq_engine::{where_update_effects, QueryBudget, UpdateEffect};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

/// The least un-merged change, in quads plus new terms, that is folded into the
/// view's base. The limit grows with the dataset, because folding costs as much
/// as the whole dataset: that way each changed quad pays a constant share.
pub(super) const COMPACT_THRESHOLD: usize = 16_384;

const IN_MEMORY: &str = "an in-memory graph takes every write";

/// The visible quads of a [`DatasetState`] as a queryable [`Graph`], without
/// empty named graphs (`CRDT-SCOPE-2`).
///
/// The view does not hold the state. Its owner keeps the two in step: build the
/// view from a state, call [`QueryView::follow`] for each envelope the state
/// incorporates, and build it again after any other change, such as
/// [`DatasetState::join`]. [`super::OriginEvaluator`] does this for a
/// [`crate::Replica`].
pub struct QueryView {
    graph: Graph,
}

impl fmt::Debug for QueryView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueryView").finish_non_exhaustive()
    }
}

/// What [`QueryView::evaluate`] needs to know of the origin and its dataset.
#[derive(Clone, Copy, Debug)]
pub struct EvaluationContext<'a> {
    /// The identity of the envelope that will carry the request. The IRIs of
    /// the request's blank nodes derive from it, so give no two requests the
    /// same one, unless the first was never published or incorporated.
    pub envelope: &'a EnvelopeId,
    /// The dataset and the current epoch.
    pub admission: &'a Admission,
    /// The dataset's base for minted IRIs.
    pub skolem: &'a SkolemBase,
    /// Bounds on the quads a request may insert.
    pub limits: &'a Limits,
}

impl QueryView {
    /// The view of `state`, at a cost that depends on all of it.
    pub fn new(state: &DatasetState) -> Self {
        let mut text = String::new();
        for quad in state.quads() {
            text.push_str(quad.as_str());
            text.push('\n');
        }
        let graph = Graph::load_dataset(&text, "nquads").expect("canonical quads are N-Quads");
        // A fork shares its base with later forks; the loaded graph would be
        // copied by each of them.
        QueryView {
            graph: graph.fork(),
        }
    }

    /// The dataset, for [`sparq_engine::query`] and the like.
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// Brings the view up to date after `state` incorporated `envelope`.
    ///
    /// The cost depends on the envelope, not on the dataset, on average: now and
    /// then the accumulated changes are folded into the view's base.
    pub fn follow(&mut self, state: &DatasetState, envelope: &DeltaEnvelope) {
        let added = envelope.adds().iter().map(|add| &add.quad);
        let removed = envelope.removes().iter().map(|remove| &remove.quad);
        let (visible, hidden): (BTreeSet<_>, BTreeSet<_>) =
            added.chain(removed).partition(|quad| state.contains(quad));
        apply(&mut self.graph, visible, hidden);
        if self.graph.pending_delta_len() >= COMPACT_THRESHOLD.max(state.len() / 2) {
            self.graph.compact().expect(IN_MEMORY);
            self.graph = self.graph.fork();
        }
    }

    /// Evaluates a SPARQL Update request on this view of `state`, without any
    /// effect, and returns what to commit: see
    /// [`super::OriginEvaluator::update`] for the rules. Pass the result to
    /// [`LocalDelta::seal`] with the same `context.envelope`, or to
    /// [`crate::Replica::commit`].
    ///
    /// `envelope_bytes` looks up the canonical bytes of an envelope that is
    /// already incorporated, `None` if it is unknown or no longer held. It is
    /// asked only about IRIs under the skolem base that are not in the view, to
    /// tell whether they were ever minted.
    pub fn evaluate(
        &self,
        state: &DatasetState,
        request: &str,
        context: EvaluationContext<'_>,
        budget: &QueryBudget,
        envelope_bytes: impl FnMut(&EnvelopeId) -> Result<Option<Vec<u8>>, CrdtError>,
    ) -> Result<LocalDelta, UpdateError> {
        let evaluation = Evaluation {
            graph: &self.graph,
            context,
            envelope_bytes,
            skolems: HashMap::new(),
            minted: HashSet::new(),
        };
        let (deletes, inserts) = evaluation.run(&request::parse(request)?, budget)?;
        Ok(state.prepare(inserts, deletes))
    }
}

/// The evaluation of one request.
struct Evaluation<'a, F> {
    /// The dataset before the request.
    graph: &'a Graph,
    context: EvaluationContext<'a>,
    envelope_bytes: F,
    skolems: HashMap<BlankNode, NamedNode>,
    /// IRIs under the skolem base that are known to be minted.
    minted: HashSet<String>,
}

impl<F: FnMut(&EnvelopeId) -> Result<Option<Vec<u8>>, CrdtError>> Evaluation<'_, F> {
    /// The net quads `operations` delete and insert. A quad in both sets is
    /// inserted last.
    fn run(
        mut self,
        operations: &[spargebra::Update],
        budget: &QueryBudget,
    ) -> Result<(BTreeSet<CanonicalQuad>, BTreeSet<CanonicalQuad>), UpdateError> {
        let (mut deletes, mut inserts) = (BTreeSet::new(), BTreeSet::new());
        // What the operations so far lead to, once there is a next one to see it.
        let mut working: Option<Graph> = None;
        for (done, operation) in operations.iter().enumerate() {
            for iri in request::iris(operation)? {
                self.check_reserved(&iri)?;
            }
            let view = working.as_ref().unwrap_or(self.graph);
            let effects = where_update_effects(view, operation, None, budget)
                .map_err(UpdateError::Evaluation)?
                .expect("each operation is one DELETE/INSERT WHERE");
            let (deleted, inserted) = self.concrete(effects)?;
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
                    CanonicalQuad::from_quad(&quad, self.context.limits.max_quad_bytes).ok()
                });
                deleted.extend(quad);
            }
            for triple in inserts {
                let slot = slot.clone().map(|name| self.skolemise(name));
                let triple = triple.map(|term| self.skolemise(term));
                let Some(quad) = quad(slot, triple) else {
                    continue;
                };
                self.check_minted(&quad)?;
                let quad = CanonicalQuad::from_quad(&quad, self.context.limits.max_quad_bytes);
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
    fn skolemise(&mut self, term: Term) -> Term {
        let Term::BlankNode(node) = term else {
            return term;
        };
        let index = self.skolems.len() as u64;
        let iri = self.skolems.entry(node).or_insert_with(|| {
            let iri = self.context.skolem.mint(&SkolemId {
                dataset: self.context.admission.dataset.clone(),
                envelope: self.context.envelope.clone(),
                index,
            });
            self.minted.insert(iri.as_str().to_owned());
            iri
        });
        iri.clone().into()
    }

    /// Refuses a computed IRI under the skolem base that was never minted: a
    /// request can build one with `IRI()` or a `BASE`.
    fn check_minted(&mut self, quad: &Quad) -> Result<(), UpdateError> {
        if let NamedOrBlankNode::NamedNode(iri) = &quad.subject {
            self.check_reserved(iri.as_str())?;
        }
        self.check_reserved(quad.predicate.as_str())?;
        match &quad.object {
            Term::NamedNode(iri) => self.check_reserved(iri.as_str())?,
            Term::Literal(literal) => self.check_reserved(literal.datatype().as_str())?,
            _ => {}
        }
        if let GraphName::NamedNode(iri) = &quad.graph_name {
            self.check_reserved(iri.as_str())?;
        }
        Ok(())
    }

    /// Refuses `iri` if it lies under the skolem base and is not known to have
    /// been minted (`CRDT-BNODE-3`).
    fn check_reserved(&mut self, iri: &str) -> Result<(), UpdateError> {
        if !self.context.skolem.is_reserved(iri) || self.minted.contains(iri) {
            return Ok(());
        }
        if !self.is_minted(iri)? {
            return Err(UpdateError::Refused(format!(
                "<{iri}> is in the namespace reserved for skolem IRIs, and no such IRI was minted"
            )));
        }
        self.minted.insert(iri.to_owned());
        Ok(())
    }

    /// True iff `iri` has been in the dataset, as far as the query view or an
    /// envelope still at hand shows it.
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
        let Some(id) = self.context.skolem.parse(iri) else {
            return Ok(false);
        };
        let Some(bytes) = (self.envelope_bytes)(&id.envelope)? else {
            return Ok(false);
        };
        let envelope = decode_recorded(&bytes, self.context.admission, self.context.limits)?;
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
}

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
