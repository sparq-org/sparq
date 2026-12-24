//! Which graphs hold a record naming each blob key, so a reclaim need not search them all.

use std::collections::{HashMap, HashSet};

use oxrdf::{NamedNode, Term};
use spargebra::algebra::GraphTarget;
use sparq_core::{dict::NO_ID, Graph};
use sparq_engine::UpdateEffect;

use super::sparql;

#[cfg(test)]
thread_local! {
    /// The graphs read to build or maintain the index.
    pub(super) static GRAPHS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// An in-memory index of the `pss:blobKey` triples in the named graphs: exactly the matches
/// [`sparql::ask_blob_referenced`] would find. It is never stored. The first question reads
/// every graph once, as each question would without it; from then on every commit re-reads the
/// graphs its effects change. A commit it cannot follow discards it, so that it is read again
/// and never guesses: a reference it missed would let live bytes be deleted.
#[derive(Default)]
pub(super) struct BlobReferences(Option<HashMap<String, HashSet<Term>>>);

impl BlobReferences {
    /// The named graphs of `graph` holding a record that names `key` as its bytes.
    pub fn graphs(&mut self, graph: &Graph, key: &str) -> impl Iterator<Item = &Term> {
        self.0
            .get_or_insert_with(|| {
                let mut index = HashMap::new();
                link(&mut index, graph);
                index
            })
            .get(key)
            .into_iter()
            .flatten()
    }

    /// Before `effects` are applied: forget what the graphs they change refer to, and return
    /// those graphs' names for [`Self::after`]. `None` when they cannot be told.
    pub fn before(&mut self, graph: &Graph, effects: &[UpdateEffect]) -> Option<Vec<Term>> {
        let index = self.0.as_mut()?;
        let names = changed(effects)?;
        // Every slot of a name: a saved dataset can hold several.
        for (name, slot) in graph.fork_scoped(&names).named() {
            for key in keys(slot) {
                if let Some(graphs) = index.get_mut(&key) {
                    graphs.remove(name);
                    if graphs.is_empty() {
                        index.remove(&key);
                    }
                }
            }
        }
        Some(names)
    }

    /// After they were applied: read the `changed` graphs again. `None` discards the index.
    pub fn after(&mut self, graph: &Graph, changed: Option<Vec<Term>>) {
        match (&mut self.0, changed) {
            (Some(index), Some(names)) => link(index, &graph.fork_scoped(&names)),
            (index, _) => *index = None,
        }
    }
}

/// The names of the graphs `effects` change, or `None` when they change every graph.
fn changed(effects: &[UpdateEffect]) -> Option<Vec<Term>> {
    let mut names = Vec::new();
    for effect in effects {
        match effect {
            UpdateEffect::Delta { slot, .. } => names.extend(slot.clone()),
            UpdateEffect::Create(name) => names.push(name.clone()),
            UpdateEffect::Clear(target) | UpdateEffect::Drop(target) => match target {
                GraphTarget::NamedNode(name) => names.push(name.clone().into()),
                GraphTarget::DefaultGraph => {}
                GraphTarget::NamedGraphs | GraphTarget::AllGraphs => return None,
            },
        }
    }
    Some(names)
}

fn link(index: &mut HashMap<String, HashSet<Term>>, graph: &Graph) {
    for (name, slot) in graph.named() {
        for key in keys(slot) {
            index.entry(key).or_default().insert(name.clone());
        }
    }
}

/// The keys `graph`'s own triples name as bytes, whatever their subject. Only a plain string
/// is a key, as in [`sparql::literal`].
fn keys(graph: &Graph) -> Vec<String> {
    #[cfg(test)]
    GRAPHS_READ.with(|count| count.set(count.get() + 1));
    let predicate = NamedNode::new_unchecked(sparql::p_blob_key()).into();
    let predicate = graph.dict().lookup(&predicate);
    if predicate == NO_ID {
        return Vec::new();
    }
    let scan = graph.store().scan(&[None, Some(predicate), None]);
    let objects = scan
        .rows
        .iter()
        .map(|row| graph.dict().term(scan.to_spo(row)[2]));
    objects
        .filter_map(|object| match object {
            Term::Literal(key) if key.datatype() == oxrdf::vocab::xsd::STRING => {
                Some(key.destruct().0)
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
