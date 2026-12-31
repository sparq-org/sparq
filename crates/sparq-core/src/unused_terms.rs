//! Terms that no triple uses any more. A dictionary only grows while triples come and go, and
//! [`Graph::compact`] keeps all of it, so that ids stay the same.

use super::*;

impl Graph {
    /// How many terms the dictionaries of this graph and its named graphs hold, for a policy
    /// when to look for [unused ones](Self::unused_terms). A graph of a store that nothing has
    /// opened yet is left out.
    pub fn stored_terms(&self) -> usize {
        self.each_graph().map(|graph| graph.dict.len()).sum()
    }

    /// How many of the [`stored_terms`](Self::stored_terms) no triple uses any more. This reads
    /// every triple. [`vacuum`](Self::vacuum) removes these terms.
    pub fn unused_terms(&self) -> usize {
        self.each_graph().map(Graph::own_unused_terms).sum()
    }

    /// [`unused_terms`](Self::unused_terms) of this graph alone.
    fn own_unused_terms(&self) -> usize {
        self.dict.len() - Used::by(self.iter_ids(), &self.dict).len()
    }

    /// This graph and the named graphs that are open.
    fn each_graph(&self) -> impl Iterator<Item = &Graph> {
        std::iter::once(self).chain(self.named.iter().filter_map(|(_, graph)| graph.opened()))
    }

    /// The part of [`vacuum`](Self::vacuum) that happens in memory. A graph with nothing to
    /// remove is left as it is, and stays shared with the forks that hold it.
    pub(crate) fn vacuum_in_memory(&mut self) -> std::io::Result<()> {
        let to_do = |graph: &Graph| graph.store.has_overlay() || graph.own_unused_terms() > 0;
        for i in 0..self.named.len() {
            if to_do(self.named[i].1.try_graph()?) {
                self.named[i].1.try_graph_mut()?.vacuum_in_memory()?;
            }
        }
        if to_do(self) {
            self.renumber();
        }
        Ok(())
    }

    /// Builds the default graph anew over the terms its triples use. These keep their order, so
    /// a scan gives the triples in the order it did before.
    fn renumber(&mut self) {
        let mut triples: Vec<[Id; 3]> = self.iter_ids().collect();
        let used = Used::by(triples.iter().copied(), &self.dict);
        let compressed = self.store.is_compressed();
        // The old indexes go before there are new ones.
        self.store = TripleStore::from_triples(Vec::new());
        let dict = std::mem::take(&mut self.dict);
        let (dict, renumbered) = dict.rebuild_filtered(|id| used.has(id));
        for id in triples
            .iter_mut()
            .flatten()
            .filter(|id| !dict::is_inline(**id))
        {
            *id = renumbered[*id as usize - 1];
        }
        let mut graph = Graph::from_parts(dict, triples);
        if compressed {
            graph = graph.into_compressed();
        }
        graph.named = std::mem::take(&mut self.named);
        graph.named_index = std::mem::take(&mut self.named_index);
        *self = graph;
    }
}

/// The terms of a dictionary that are in use, one bit for each.
struct Used(Vec<u64>);

impl Used {
    /// Which terms of `dict` these triples use, also as a part of a triple term.
    fn by(triples: impl Iterator<Item = [Id; 3]>, dict: &Dict) -> Self {
        let mut used = Self(vec![0; dict.len() / 64 + 1]);
        triples.flatten().for_each(|id| used.add(id));
        // The parts of a triple term come before it.
        for id in (1..=dict.len() as Id).rev() {
            if used.has(id) {
                if let dict::TermParts::Triple(parts) = dict.term_parts(id) {
                    parts.into_iter().for_each(|part| used.add(part));
                }
            }
        }
        used
    }

    fn add(&mut self, id: Id) {
        if !dict::is_inline(id) {
            self.0[id as usize / 64] |= 1 << (id % 64);
        }
    }

    fn has(&self, id: Id) -> bool {
        self.0[id as usize / 64] >> (id % 64) & 1 == 1
    }

    fn len(&self) -> usize {
        self.0.iter().map(|bits| bits.count_ones() as usize).sum()
    }
}
