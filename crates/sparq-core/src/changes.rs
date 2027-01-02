//! What changed between two states of a graph.

use super::*;
use dict::{is_inline, TermParts};

/// The triples of one graph of a dataset that only one of two states holds
/// ([`Graph::changes_since`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphChanges {
    /// The name of the graph, `None` for the default graph.
    pub name: Option<Term>,
    /// What only the later state holds, in no particular order.
    pub inserts: Vec<[Term; 3]>,
    /// What only the earlier state holds, in no particular order.
    pub deletes: Vec<[Term; 3]>,
}

impl Graph {
    /// What turns `older` into this graph, for each graph of the dataset that differs: the
    /// default graph first, then the named graphs. Graphs with the same name are compared
    /// as a union, so the changes describe triples without identifying individual slots.
    ///
    /// To replay one part per name, first ensure that each name occurs at most once in
    /// `older`. Otherwise a deletion applied to one slot can leave a copy in another.
    /// Use [`apply_delta`](Self::apply_delta) for the default graph. For named graphs,
    /// resolve or create the slot with [`ensure_named`](Self::ensure_named) and apply
    /// the part with [`apply_delta_to_named`](Self::apply_delta_to_named).
    ///
    /// Blank nodes are compared by label, so both have to be states of the same data, such as a
    /// graph and an updated [`fork`](Self::fork) of it. A named graph without triples counts as
    /// absent.
    ///
    /// Two states with the same base (one is a fork of the other, and neither was compacted
    /// since) are compared by their pending changes alone. Otherwise the triples of both are
    /// read once, as ids.
    ///
    /// # Errors
    /// The first named graph that cannot be opened.
    pub fn changes_since(&self, older: &Graph) -> std::io::Result<Vec<GraphChanges>> {
        let mut all = Vec::new();
        let mut add = |name: Option<&Term>, newer: &[&Graph], older: &[&Graph]| {
            let (inserts, deletes) = differences(newer, older);
            if !inserts.is_empty() || !deletes.is_empty() {
                all.push(GraphChanges { name: name.cloned(), inserts, deletes });
            }
        };
        add(None, &[self], &[older]);
        for (i, (name, graph)) in self.named.iter().enumerate() {
            let same = |other: &&(Term, NamedGraph)| other.0 == *name;
            match older.named.get(i).filter(same) {
                Some((_, old)) if !self.has_duplicates(name) && !older.has_duplicates(name) => {
                    add(Some(name), &[graph.try_graph()?], &[old.try_graph()?]);
                }
                _ if self.named_graph_index(name) == Some(i) => {
                    add(Some(name), &self.all_named(name)?, &older.all_named(name)?);
                }
                _ => {}
            }
        }
        for (i, (name, _)) in older.named.iter().enumerate() {
            let kept = self.named.get(i).is_some_and(|(other, _)| other == name);
            if !kept && self.named_graph_index(name).is_none() && older.named_graph_index(name) == Some(i) {
                add(Some(name), &[], &older.all_named(name)?);
            }
        }
        Ok(all)
    }

    fn has_duplicates(&self, name: &Term) -> bool {
        self.named_index.positions(&self.named, name).is_some_and(|p| p.duplicates().next().is_some())
    }

    /// Every graph called `name`: an in-memory dataset may hold several.
    fn all_named(&self, name: &Term) -> std::io::Result<Vec<&Graph>> {
        let Some(positions) = self.named_index.positions(&self.named, name) else {
            return Ok(Vec::new());
        };
        std::iter::once(positions.first)
            .chain(positions.duplicates())
            .map(|i| self.named[i].1.try_graph())
            .collect()
    }

    fn terms_of(&self, ids: [Id; 3]) -> [Term; 3] {
        ids.map(|id| self.dict.term(id))
    }
}

type Triples = Vec<[Term; 3]>;

/// The triples that only the graphs `newer` hold together, and those that only `older` do.
fn differences(newer: &[&Graph], older: &[&Graph]) -> (Triples, Triples) {
    match (newer, older) {
        ([newer], [older]) => compare(newer, older),
        _ => {
            let all = |graphs: &[&Graph]| -> rustc_hash::FxHashSet<[Term; 3]> {
                graphs.iter().flat_map(|g| g.iter_ids().map(|ids| g.terms_of(ids))).collect()
            };
            let (mut newer, mut older) = (all(newer), all(older));
            let both: Vec<_> = newer.intersection(&older).cloned().collect();
            for triple in &both {
                newer.remove(triple);
                older.remove(triple);
            }
            (newer.into_iter().collect(), older.into_iter().collect())
        }
    }
}

fn compare(newer: &Graph, older: &Graph) -> (Triples, Triples) {
    let here = |id| id_in(&newer.dict, &older.dict, id);
    let (inserts, deletes) = newer
        .store
        .pending_changes_since(&older.store, here)
        .unwrap_or_else(|| compare_all(newer, older));
    let terms = |graph: &Graph, rows: Vec<[Id; 3]>| {
        rows.into_iter().map(|ids| graph.terms_of(ids)).collect()
    };
    (terms(newer, inserts), terms(older, deletes))
}

/// Merges the sorted triples of both graphs. Each result has the ids of its own graph.
fn compare_all(newer: &Graph, older: &Graph) -> (Vec<[Id; 3]>, Vec<[Id; 3]>) {
    #[cfg(test)]
    FULL_COMPARISONS.with(|n| n.set(n.get() + 1));
    let ids: Vec<Id> =
        (1..=older.dict.len() as Id).map(|id| id_in(&newer.dict, &older.dict, id)).collect();
    // A damaged file can hold a number that no term has.
    let known = |id: Id| ids.get((id as usize).wrapping_sub(1)).copied().unwrap_or(dict::NO_ID);
    let here = |id| if is_inline(id) { id } else { known(id) };
    let rows = older.iter_ids().map(|row| (row.map(here), row));
    let rows: Box<dyn Iterator<Item = ([Id; 3], [Id; 3])> + '_> =
        if ids.iter().zip(1..).all(|(&new, old)| new == old) {
            Box::new(rows)
        } else {
            let mut sorted: Vec<_> = rows.collect();
            sorted.sort_unstable();
            Box::new(sorted.into_iter())
        };
    let mut rows = rows.peekable();
    let (mut inserts, mut deletes) = (Vec::new(), Vec::new());
    for new in newer.iter_ids() {
        while let Some((_, row)) = rows.next_if(|(ids, _)| *ids < new) {
            deletes.push(row);
        }
        if rows.next_if(|(ids, _)| *ids == new).is_none() {
            inserts.push(new);
        }
    }
    deletes.extend(rows.map(|(_, row)| row));
    (inserts, deletes)
}

/// The id in `newer` of the term that `older` calls `id`, `NO_ID` when it lacks the term.
fn id_in(newer: &Dict, older: &Dict, id: Id) -> Id {
    if same_term(newer, older, id) {
        id
    } else {
        newer.lookup(&older.term(id))
    }
}

/// Whether both dictionaries give `id` to the same term.
fn same_term(a: &Dict, b: &Dict, id: Id) -> bool {
    if is_inline(id) {
        return true;
    }
    if id as usize > a.len().min(b.len()) {
        return false;
    }
    match (a.term_parts(id), b.term_parts(id)) {
        (TermParts::Iri { prefix: a, suffix: x }, TermParts::Iri { prefix: b, suffix: y }) => (a, x) == (b, y),
        (
            TermParts::Lit { value: a, datatype: x, lang: l },
            TermParts::Lit { value: b, datatype: y, lang: m },
        ) => (a, x, l) == (b, y, m),
        (TermParts::Blank(a), TermParts::Blank(b)) => a == b,
        (TermParts::Triple(x), TermParts::Triple(y)) => {
            x == y && x.into_iter().all(|id| same_term(a, b, id))
        }
        _ => false,
    }
}

#[cfg(test)]
thread_local! {
    static FULL_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How often `run` reads all triples of two graphs.
#[cfg(test)]
fn full_comparisons(run: impl FnOnce()) -> usize {
    let before = FULL_COMPARISONS.with(std::cell::Cell::get);
    run();
    FULL_COMPARISONS.with(std::cell::Cell::get) - before
}

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;
