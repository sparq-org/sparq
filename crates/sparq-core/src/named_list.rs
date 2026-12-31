//! The named graphs of a dataset, shared between a dataset in memory and its forks.
//!
//! A commit forks the last state of the dataset and changes a few graphs. So a fork takes the
//! list itself, and each side copies it when it first changes one. The copied list still shares
//! its graphs, and a graph is forked when it is first written to
//! ([`NamedGraph::try_graph_mut`]).
//!
//! Only graphs in memory are shared. A store's named graph writes to its own log, so a fork of a
//! store forks each of them.

use super::*;
use std::sync::{Arc, OnceLock};

pub(crate) type Named = (Term, NamedGraph);

/// The list of a dataset, in order. Taking it by `&mut` makes it the only owner.
#[derive(Default)]
pub(crate) struct NamedList(Arc<Entries>);

#[derive(Default)]
struct Entries {
    graphs: Vec<Named>,
    /// Whether every graph may be shared, found out by the first fork.
    in_memory: OnceLock<bool>,
    /// What [`Graph::pending_delta_len`] adds up for the graphs. Every commit asks for it.
    pending: OnceLock<usize>,
}

impl NamedList {
    /// The same list for a fork, unless it holds a graph of a store.
    pub(crate) fn share(&self) -> Option<NamedList> {
        self.is_in_memory().then(|| NamedList(Arc::clone(&self.0)))
    }

    /// Whether no graph of the list belongs to a store.
    pub(crate) fn is_in_memory(&self) -> bool {
        let in_memory = || self.0.graphs.iter().all(|(_, graph)| graph.is_in_memory());
        *self.0.in_memory.get_or_init(in_memory)
    }

    /// Whether both datasets still have the same list.
    pub(crate) fn is_shared_with(&self, other: &NamedList) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The pending changes of all graphs.
    pub(crate) fn pending_delta_len(&self) -> usize {
        let sum = || self.0.graphs.iter().map(|(_, graph)| graph.pending_delta_len()).sum();
        *self.0.pending.get_or_init(sum)
    }

    /// The graphs of the list. A list that a fork holds too gives shared graphs.
    pub(crate) fn into_vec(mut self) -> Vec<Named> {
        std::mem::take(&mut *self)
    }
}

impl From<Vec<Named>> for NamedList {
    fn from(graphs: Vec<Named>) -> Self {
        Self(Arc::new(Entries { graphs, ..Default::default() }))
    }
}

impl std::ops::Deref for NamedList {
    type Target = Vec<Named>;

    #[inline]
    fn deref(&self) -> &Vec<Named> {
        &self.0.graphs
    }
}

impl std::ops::DerefMut for NamedList {
    fn deref_mut(&mut self) -> &mut Vec<Named> {
        if Arc::get_mut(&mut self.0).is_none() {
            let graphs = self.0.graphs.iter().map(|(name, graph)| (name.clone(), graph.share()));
            *self = graphs.collect::<Vec<_>>().into();
        }
        let entries = Arc::get_mut(&mut self.0).expect("the list was just made");
        entries.in_memory.take();
        entries.pending.take();
        &mut entries.graphs
    }
}

impl<'a> IntoIterator for &'a NamedList {
    type Item = &'a Named;
    type IntoIter = std::slice::Iter<'a, Named>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut NamedList {
    type Item = &'a mut Named;
    type IntoIter = std::slice::IterMut<'a, Named>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
#[path = "named_list_tests.rs"]
mod tests;
