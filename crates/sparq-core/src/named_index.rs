//! Exact-name side index. Positions refer only to the in-memory Vec, never durable slot ids.
//!
//! The table keeps *serials*, not positions: a graph's serial is the number of graphs that were
//! appended before it, and never changes. Its position is the serial minus the number of removed
//! graphs before it. So a removal changes one entry and a sorted list of removed serials, and not
//! the entry of every later graph.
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

/// The serials of the graphs with one name, ascending.
#[derive(Clone)]
struct Serials {
    first: usize,
    // Only duplicate names allocate; add_named deliberately permits them.
    duplicates: Vec<usize>,
}

/// Where the graphs with one name are in the list.
pub(super) struct Positions<'a> {
    pub first: usize,
    duplicates: &'a [usize],
    removed: &'a [usize],
}

impl<'a> Positions<'a> {
    /// The positions after the first one, ascending.
    pub fn duplicates(&self) -> impl Iterator<Item = usize> + 'a {
        let removed = self.removed;
        self.duplicates.iter().map(|s| position(removed, *s))
    }
}

fn position(removed: &[usize], serial: usize) -> usize {
    serial - removed.partition_point(|r| *r < serial)
}

#[derive(Clone, Default)]
pub(super) struct NamedIndex {
    table: HashTable<Serials>,
    hashes: NameHashes,
    /// The serials of removed graphs, ascending. Never more than there are graphs.
    removed: Vec<usize>,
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

    pub fn positions(&self, named: &[(Term, NamedGraph)], name: &Term) -> Option<Positions<'_>> {
        let removed = &self.removed[..];
        let found = self.table.find(self.hashes.hash_one(name), |s| {
            #[cfg(any(test, debug_assertions))]
            COMPARISONS.with(|count| count.set(count.get().wrapping_add(1)));
            named[position(removed, s.first)].0 == *name
        })?;
        Some(Positions {
            first: position(removed, found.first),
            duplicates: &found.duplicates,
            removed,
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
        let removed = &self.removed[..];
        let name = |s: &Serials| &named[position(removed, s.first)].0;
        let serial = i + removed.len();
        let hash = self.hashes.hash_one(&named[i].0);
        if let Some(s) = self.table.find_mut(hash, |s| *name(s) == named[i].0) {
            s.duplicates.push(serial);
        } else {
            self.table.insert_unique(
                hash,
                Serials {
                    first: serial,
                    duplicates: Vec::new(),
                },
                |s| self.hashes.hash_one(name(s)),
            );
        }
    }

    // Called before Vec::remove, while the old positions still identify their name terms.
    pub fn remove(&mut self, named: &[(Term, NamedGraph)], i: usize) {
        let name = &named[i].0;
        #[cfg(feature = "mmap")]
        {
            self.manifest_entry_bytes -= crate::named_append::entry_bytes(name);
        }
        let at = |serial: usize| position(&self.removed, serial);
        let mut entry = self
            .table
            .find_entry(self.hashes.hash_one(name), |s| {
                #[cfg(test)]
                VISITED.with(|count| count.set(count.get() + 1));
                named[at(s.first)].0 == *name
            })
            .ok()
            .expect("named graph is indexed");
        let serials = entry.get_mut();
        let serial = if at(serials.first) != i {
            let which = serials.duplicates.binary_search_by_key(&i, |s| at(*s));
            let which = which.expect("named graph is indexed");
            serials.duplicates.remove(which)
        } else if serials.duplicates.is_empty() {
            entry.remove().0.first
        } else {
            std::mem::replace(&mut serials.first, serials.duplicates.remove(0))
        };
        let before = self.removed.partition_point(|r| *r < serial);
        self.removed.insert(before, serial);
        if self.removed.len() >= named.len() {
            self.renumber();
        }
    }

    /// Makes every serial the position that it stands for. This visits all entries, but only
    /// after as many removals as there are graphs.
    fn renumber(&mut self) {
        let removed = std::mem::take(&mut self.removed);
        for serials in self.table.iter_mut() {
            #[cfg(test)]
            VISITED.with(|count| count.set(count.get() + 1));
            serials.first = position(&removed, serials.first);
            for serial in &mut serials.duplicates {
                *serial = position(&removed, *serial);
            }
        }
    }

    pub fn heap_bytes(&self) -> usize {
        self.table.allocation_size()
            + self.removed.capacity() * std::mem::size_of::<usize>()
            + self
                .table
                .iter()
                .map(|s| s.duplicates.capacity() * std::mem::size_of::<usize>())
                .sum::<usize>()
    }
}

// Debug builds count name lookups, so a dependent crate's tests can bound an operation's work.
#[cfg(any(test, debug_assertions))]
thread_local! {
    pub(super) static COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// The entries that removals look at or change.
#[cfg(test)]
thread_local! {
    pub(super) static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// TEST hook (debug builds only): the exact-name comparisons made on this thread by the named-graph
/// index ([`Graph::named_graph_index`](crate::Graph::named_graph_index) and the lookups built on
/// it) since the previous call, which it resets. A dependent crate can check that an operation
/// resolves only the graphs it names.
#[cfg(any(test, debug_assertions))]
pub fn take_named_lookups() -> usize {
    COMPARISONS.with(|count| count.replace(0))
}
