//! Projected effective-change events for graph-scoped views.
//!
//! [`ObservableDataset`] owns a dataset and reports quad mutations through the
//! read [`Projection`] of a graph scope. This is the Rust wrapper slice of the
//! still-unlanded rdfjs/wrapper projected-event proposal in draft PR #96.
//!
//! A scope reads the deduplicated union of its graphs, so a projected listener
//! sees the *union* change: an add only when the first in-scope copy of a
//! triple appears, a delete only when the last in-scope copy disappears, and
//! nothing for a mutation of a graph outside the projection.

// sq-1rg2q.7: union-boundary events over the observe.rs machinery.

use super::graph_scope::{is_graph_name, Projection};
use super::observe::{
    apply, contains, ChangeEvent, ChangeKind, ObserveError, Subscribers, SubscriptionId,
};
use crate::check_subject;
use oxrdf::{NamedNode, Term};
use sparq_core::Graph;

type Dispatch = dyn FnMut(Option<&Term>, &ChangeEvent, &Graph);

/// An owned dataset with projected effective-change subscriptions.
///
/// Mutations name their target graph (`None` is the default graph); a named
/// graph must be an IRI or a blank node, and any other name is rejected with
/// [`ObserveError::InvalidGraphName`] before a graph is created. Each
/// subscription carries its own [`Projection`]; listeners run in subscription
/// order after the mutation is committed and receive the committed dataset.
pub struct ObservableDataset {
    dataset: Graph,
    observers: Subscribers<Dispatch>,
}

impl ObservableDataset {
    /// Creates an empty observed dataset.
    pub fn new() -> Self {
        Self::from_graph(Graph::new())
    }

    /// Wraps an owned dataset without copying its quads.
    pub fn from_graph(dataset: Graph) -> Self {
        Self {
            dataset,
            observers: Subscribers::new(),
        }
    }

    /// Returns the committed dataset view.
    pub fn graph(&self) -> &Graph {
        &self.dataset
    }

    /// Consumes this wrapper and returns its dataset.
    pub fn into_graph(self) -> Graph {
        self.dataset
    }

    /// Subscribes to union-boundary changes seen through `projection`.
    ///
    /// The callback receives the event, the configured projection, and the
    /// committed dataset. Pass `scope.projection().clone()` to follow an
    /// existing [`GraphScope`](super::graph_scope::GraphScope).
    ///
    /// # Panics
    ///
    /// Panics if the store has exhausted its `u64` subscription counter.
    pub fn subscribe(
        &mut self,
        projection: Projection,
        mut observer: impl FnMut(&ChangeEvent, &Projection, &Graph) + 'static,
    ) -> SubscriptionId {
        self.observers
            .add(Box::new(move |graph_name, event, dataset| {
                if !projection.includes(graph_name) {
                    return;
                }
                let copies = projection
                    .graphs(dataset)
                    .filter(|graph| {
                        contains(graph, &event.subject, &event.predicate, &event.object)
                    })
                    .count();
                let boundary = match event.kind {
                    ChangeKind::Add => copies == 1,
                    ChangeKind::Delete => copies == 0,
                };
                if boundary {
                    observer(event, &projection, dataset);
                }
            }))
    }

    /// Removes a subscription and reports whether it was present.
    pub fn unsubscribe(&mut self, id: SubscriptionId) -> bool {
        self.observers.remove(id)
    }

    /// Inserts one quad and reports whether its graph changed.
    pub fn insert(
        &mut self,
        graph_name: Option<&Term>,
        subject: impl Into<Term>,
        predicate: NamedNode,
        object: impl Into<Term>,
    ) -> Result<bool, ObserveError> {
        self.change(
            ChangeKind::Add,
            graph_name,
            subject.into(),
            predicate,
            object.into(),
        )
    }

    /// Removes one quad and reports whether its graph changed.
    pub fn remove(
        &mut self,
        graph_name: Option<&Term>,
        subject: impl Into<Term>,
        predicate: NamedNode,
        object: impl Into<Term>,
    ) -> Result<bool, ObserveError> {
        self.change(
            ChangeKind::Delete,
            graph_name,
            subject.into(),
            predicate,
            object.into(),
        )
    }

    fn change(
        &mut self,
        kind: ChangeKind,
        graph_name: Option<&Term>,
        subject: Term,
        predicate: NamedNode,
        object: Term,
    ) -> Result<bool, ObserveError> {
        check_subject(
            &subject,
            ObserveError::LiteralSubject,
            ObserveError::TripleSubject,
        )?;
        if let Some(name) = graph_name.filter(|name| !is_graph_name(name)) {
            return Err(ObserveError::InvalidGraphName(name.clone()));
        }
        let index = match graph_name {
            None => None,
            // An absent graph holds nothing to delete; do not create it.
            Some(name)
                if kind == ChangeKind::Delete && self.dataset.named_graph(name).is_none() =>
            {
                return Ok(false)
            }
            Some(name) => Some(
                self.dataset
                    .ensure_named(name)
                    .map_err(ObserveError::Graph)?,
            ),
        };
        let target = match index {
            None => &self.dataset,
            Some(i) => &self.dataset.named()[i].1,
        };
        if !kind.is_effective(contains(target, &subject, &predicate, &object)) {
            return Ok(false);
        }
        match index {
            None => apply(&mut self.dataset, kind, &subject, &predicate, &object)?,
            Some(i) => {
                let triple = [subject.clone(), Term::NamedNode(predicate.clone()), object.clone()];
                match kind {
                    ChangeKind::Add => self.dataset.apply_delta_to_named(i, &[triple], &[]),
                    ChangeKind::Delete => self.dataset.apply_delta_to_named(i, &[], &[triple]),
                }
                .map_err(ObserveError::Graph)?
            }
        }

        let event = ChangeEvent {
            kind,
            subject,
            predicate,
            object,
        };
        for observer in self.observers.iter_mut() {
            observer(graph_name, &event, &self.dataset);
        }
        Ok(true)
    }
}

impl Default for ObservableDataset {
    fn default() -> Self {
        Self::new()
    }
}
