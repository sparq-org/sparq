//! Exact-name side index. Positions refer only to the in-memory Vec, never durable slot ids.
use crate::{NamedGraph, Term};
use hashbrown::HashTable;
// Native builds seed per process. The zkVM guest must execute reproducibly and may not request
// randomness after start-up, so it uses a fixed hasher; tests use one for reproducible probes.
#[cfg(not(any(test, target_os = "zkvm")))]
use std::collections::hash_map::RandomState as NameHashes;
#[cfg(all(target_os = "zkvm", not(test)))]
type NameHashes = rustc_hash::FxBuildHasher;
#[cfg(test)]
type NameHashes = std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>;
use std::hash::BuildHasher;

#[derive(Clone)]
pub(super) struct Positions {
    pub first: usize,
    // Only duplicate names allocate; add_named deliberately permits them.
    pub duplicates: Vec<usize>,
}

#[derive(Clone, Default)]
pub(super) struct NamedIndex {
    table: HashTable<Positions>,
    hashes: NameHashes,
    #[cfg(feature = "mmap")]
    pub(super) manifest_entry_bytes: u64,
}

impl NamedIndex {
    pub fn from_named(named: &[(Term, NamedGraph)]) -> Self {
        let mut index = Self::default();
        for end in 1..=named.len() {
            index.append(&named[..end]);
        }
        index
    }

    pub fn positions(&self, named: &[(Term, NamedGraph)], name: &Term) -> Option<&Positions> {
        self.table.find(self.hashes.hash_one(name), |p| {
            #[cfg(any(test, debug_assertions))]
            COMPARISONS.with(|count| count.set(count.get().wrapping_add(1)));
            named[p.first].0 == *name
        })
    }

    /// Whether two of the `graphs` indexed graphs have the same name.
    pub fn has_duplicates(&self, graphs: usize) -> bool {
        self.table.len() != graphs
    }

    pub fn append(&mut self, named: &[(Term, NamedGraph)]) {
        let i = named.len() - 1;
        #[cfg(feature = "mmap")]
        {
            self.manifest_entry_bytes += crate::named_append::entry_bytes(&named[i].0);
        }
        let hash = self.hashes.hash_one(&named[i].0);
        if let Some(p) = self
            .table
            .find_mut(hash, |p| named[p.first].0 == named[i].0)
        {
            p.duplicates.push(i);
        } else {
            self.table.insert_unique(
                hash,
                Positions {
                    first: i,
                    duplicates: Vec::new(),
                },
                |p| self.hashes.hash_one(&named[p.first].0),
            );
        }
    }

    // Called before Vec::remove, while the old positions still identify their name terms.
    // Changing a position does not change its name's hash, so buckets can stay in place.
    pub fn remove(&mut self, named: &[(Term, NamedGraph)], i: usize) {
        let name = &named[i].0;
        #[cfg(feature = "mmap")]
        {
            self.manifest_entry_bytes -= crate::named_append::entry_bytes(name);
        }
        let mut entry = self
            .table
            .find_entry(self.hashes.hash_one(name), |p| named[p.first].0 == *name)
            .ok()
            .expect("named graph is indexed");
        let positions = entry.get_mut();
        if positions.first == i {
            if positions.duplicates.is_empty() {
                entry.remove();
            } else {
                positions.first = positions.duplicates.remove(0);
            }
        } else {
            positions.duplicates.retain(|p| *p != i);
        }
        for positions in self.table.iter_mut() {
            if positions.first > i {
                positions.first -= 1;
            }
            for p in &mut positions.duplicates {
                if *p > i {
                    *p -= 1;
                }
            }
        }
    }

    pub fn heap_bytes(&self) -> usize {
        self.table.allocation_size()
            + self
                .table
                .iter()
                .map(|p| p.duplicates.capacity() * std::mem::size_of::<usize>())
                .sum::<usize>()
    }
}

// Debug builds count name lookups, so a dependent crate's tests can bound an operation's work.
#[cfg(any(test, debug_assertions))]
thread_local! {
    pub(super) static COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// TEST hook (debug builds only): the exact-name comparisons made on this thread by the named-graph
/// index ([`Graph::named_graph_index`](crate::Graph::named_graph_index) and the lookups built on
/// it) since the previous call, which it resets. A dependent crate can check that an operation
/// resolves only the graphs it names.
#[cfg(any(test, debug_assertions))]
pub fn take_named_lookups() -> usize {
    COMPARISONS.with(|count| count.replace(0))
}
