//! Which graphs hold a record naming each blob key, so a reclaim need not search them all.

use std::collections::{hash_map::Entry, HashMap, HashSet};
use std::sync::LazyLock;

use oxrdf::Term;
use spargebra::algebra::GraphTarget;
use sparq_core::{dict::NO_ID, Graph};
use sparq_engine::UpdateEffect;

use super::sparql;

static BLOB_KEY: LazyLock<String> = LazyLock::new(sparql::p_blob_key);

#[cfg(test)]
thread_local! {
    /// The work done to build or maintain the index.
    pub(super) static READ: std::cell::Cell<Read> = const {
        std::cell::Cell::new(Read { graphs: 0, holding: 0, copies: 0 })
    };
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Read {
    /// The graphs read.
    pub graphs: usize,
    /// All the triples those graphs hold, which is what copying them would cost.
    pub holding: usize,
    /// Those that were not a directory-backed store's own graphs, so copies in such a store.
    pub copies: usize,
}

/// An in-memory index of the `pss:blobKey` triples in the named graphs: exactly the matches
/// [`sparql::ask_blob_referenced`] would find. It is never stored. The first question reads
/// every graph once, as each question would without it; from then on each commit re-reads, in
/// place, only the graphs whose keys its effects can change. A commit it cannot follow discards
/// it, so that it is read again and never guesses: a reference it missed would let live bytes be
/// deleted.
#[derive(Default)]
pub(super) struct BlobReferences(Option<Index>);

struct Index {
    graphs: HashMap<String, Graphs>,
    /// The names that had several slots when the index was built. No commit adds a second slot.
    repeated: HashSet<Term>,
}

/// The graphs naming one key. Nearly every key has one, so only a shared key allocates a set.
struct Graphs {
    first: Term,
    others: HashSet<Term>,
}

impl BlobReferences {
    /// The named graphs of `graph` holding a record that names `key` as its bytes.
    pub fn graphs(&mut self, graph: &Graph, key: &str) -> impl Iterator<Item = &Term> {
        self.0
            .get_or_insert_with(|| Index::build(graph))
            .graphs
            .get(key)
            .into_iter()
            .flat_map(|graphs| std::iter::once(&graphs.first).chain(&graphs.others))
    }

    /// Before `effects` are applied: forget the keys of the graphs in which they can change one,
    /// and return those graphs' names for [`Self::after`]. `None` when they cannot be told.
    pub fn before(&mut self, graph: &Graph, effects: &[UpdateEffect]) -> Option<HashSet<Term>> {
        let index = self.0.as_mut()?;
        let names = changed(effects)?;
        for name in &names {
            for key in index.keys_of(graph, name) {
                index.unlink(key, name);
            }
        }
        Some(names)
    }

    /// After they were applied: read the `changed` graphs again. `None` discards the index.
    pub fn after(&mut self, graph: &Graph, changed: Option<HashSet<Term>>) {
        match (&mut self.0, changed) {
            (Some(index), Some(names)) => {
                for name in &names {
                    for key in index.keys_of(graph, name) {
                        index.link(key, name);
                    }
                }
            }
            (index, _) => *index = None,
        }
    }
}

impl Index {
    fn build(graph: &Graph) -> Self {
        let mut index = Self {
            graphs: HashMap::new(),
            repeated: HashSet::new(),
        };
        for (i, (name, slot)) in graph.named().iter().enumerate() {
            if graph.named_graph_index(name) != Some(i) {
                index.repeated.insert(name.clone());
            }
            for key in keys(slot) {
                index.link(key, name);
            }
        }
        index
    }

    /// The keys in every slot of `name`: a saved dataset can hold several.
    fn keys_of(&self, graph: &Graph, name: &Term) -> Vec<String> {
        if self.repeated.contains(name) {
            let slots = graph.named().iter().filter(|(other, _)| other == name);
            return slots.flat_map(|(_, slot)| keys(slot)).collect();
        }
        graph.named_graph(name).map(keys).unwrap_or_default()
    }

    fn link(&mut self, key: String, name: &Term) {
        match self.graphs.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(Graphs {
                    first: name.clone(),
                    others: HashSet::new(),
                });
            }
            Entry::Occupied(mut entry) => {
                let graphs = entry.get_mut();
                if graphs.first != *name {
                    graphs.others.insert(name.clone());
                }
            }
        }
    }

    fn unlink(&mut self, key: String, name: &Term) {
        let Entry::Occupied(mut entry) = self.graphs.entry(key) else {
            return;
        };
        let graphs = entry.get_mut();
        if graphs.first != *name {
            graphs.others.remove(name);
        } else if let Some(next) = graphs.others.iter().next().cloned() {
            graphs.others.remove(&next);
            graphs.first = next;
        } else {
            entry.remove();
        }
    }
}

/// The names of the graphs in which `effects` can change a key, or `None` when they change every
/// graph. A container gaining a member is not one, however large it is.
fn changed(effects: &[UpdateEffect]) -> Option<HashSet<Term>> {
    let mut names = HashSet::new();
    for effect in effects {
        match effect {
            UpdateEffect::Delta {
                slot,
                inserts,
                deletes,
            } => {
                let mut triples = inserts.iter().chain(deletes);
                if triples
                    .any(|[_, p, _]| matches!(p, Term::NamedNode(p) if p.as_str() == *BLOB_KEY))
                {
                    names.extend(slot.clone());
                }
            }
            UpdateEffect::Create(name) => drop(names.insert(name.clone())),
            UpdateEffect::Clear(target) | UpdateEffect::Drop(target) => match target {
                GraphTarget::NamedNode(name) => drop(names.insert(name.clone().into())),
                GraphTarget::DefaultGraph => {}
                GraphTarget::NamedGraphs | GraphTarget::AllGraphs => return None,
            },
        }
    }
    Some(names)
}

/// The keys `graph`'s own triples name as bytes, whatever their subject. Only a plain string
/// is a key, as in [`sparql::literal`].
fn keys(graph: &Graph) -> Vec<String> {
    #[cfg(test)]
    READ.with(|read| {
        let mut now = read.get();
        now.graphs += 1;
        now.holding += graph.len();
        now.copies += usize::from(!graph.is_directory_backed());
        read.set(now);
    });
    let predicate = graph.dict().lookup_iri(&BLOB_KEY);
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
