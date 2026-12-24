//! The opt-in `Store.compact()` binding (feature `compact`): rebuilds a store without the
//! terms and masked triples that [`Store::update_in_place`] and [`Store::apply_delta`]
//! leave behind.
//!
//! `sparq_core::Graph::compact` folds the delta overlay but keeps the dictionary, because
//! native callers rely on stable ids. No id crosses the wasm boundary, so this rebuild also
//! drops the terms no live triple uses. Survivors keep their relative id order, so an index
//! scan yields them in the order it did before.

use sparq_core::dict::{is_inline, Id};
use sparq_core::Graph;
use wasm_bindgen::prelude::*;

use crate::Store;

#[wasm_bindgen]
impl Store {
    /// Rebuilds the store in place without the space that deleted triples still take.
    ///
    /// `updateInPlace` and `applyDelta` mask deleted triples and never remove a term, so a
    /// store under steady writes grows until it is rebuilt. `compact()` merges the pending
    /// changes into fresh indexes and drops every term that no triple uses, in the default
    /// graph and in each named graph. Queries keep their solutions, blank node labels
    /// included, though rows without an `ORDER BY` may come in another order. A store
    /// loaded with `loadCompressed` stays compressed, and one with nothing to reclaim is
    /// left as it is.
    ///
    /// **WebAssembly memory never shrinks.** The freed space goes back to this module's
    /// allocator, so later writes reuse it and `heapBytes()` falls, but the tab keeps the
    /// pages it has already grown to. To return those, drop the whole wasm instance.
    ///
    /// The rebuild is O(store) and holds the old and new forms of one graph at a time, so
    /// call it when a batch of deletes is done rather than after each write.
    pub fn compact(&mut self) -> Result<(), JsError> {
        compact(&mut self.graph).map_err(|e| JsError::new(&e))
    }
}

/// Compacts the default graph and every named graph of an in-memory `graph`.
fn compact(graph: &mut Graph) -> Result<(), String> {
    let named = graph.take_named()?;
    let mut compacted = rebuilt(std::mem::take(graph));
    // Named graphs keep their position, and an empty one stays declared.
    let named = named.into_iter().map(|(name, g)| (name, rebuilt(g)));
    let result = compacted.extend_named(named);
    *graph = compacted;
    result
}

/// `graph` (without named graphs) rebuilt over the terms its triples use.
fn rebuilt(graph: Graph) -> Graph {
    let mut triples: Vec<[Id; 3]> = graph.iter_ids().collect();
    let mut live = vec![false; graph.dict().len()];
    for &id in triples.iter().flatten().filter(|&&id| !is_inline(id)) {
        live[id as usize - 1] = true;
    }
    if !graph.store().has_overlay() && live.iter().all(|&l| l) {
        return graph;
    }
    let compressed = graph.store().is_compressed();
    // `into_dict` frees the old indexes before the new ones are built.
    let (dict, remap) = graph
        .into_dict()
        .rebuild_filtered(|id| live[id as usize - 1]);
    for id in triples.iter_mut().flatten().filter(|id| !is_inline(**id)) {
        *id = remap[*id as usize - 1];
    }
    let graph = Graph::from_parts(dict, triples);
    if compressed {
        graph.into_compressed()
    } else {
        graph
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROBES: [&str; 6] = [
        "SELECT * WHERE { ?s ?p ?o }",
        "SELECT * WHERE { GRAPH ?g { ?s ?p ?o } }",
        "SELECT ?s ?n WHERE { ?s <http://ex/n> ?n FILTER(?n > 40) } ORDER BY DESC(?n)",
        "SELECT ?s ?d WHERE { ?s <http://ex/d> ?d FILTER(?d > \"2026-01-05\"^^<http://www.w3.org/2001/XMLSchema#date>) }",
        "SELECT (COUNT(*) AS ?c) (SUM(?n) AS ?t) WHERE { ?s <http://ex/n> ?n }",
        "SELECT ?t WHERE { ?s <http://ex/says> ?t }",
    ];

    fn answers(store: &Store) -> Vec<String> {
        PROBES.iter().map(|q| store.query(q).unwrap()).collect()
    }

    /// The masked-delete workload: `rows` subjects in the default graph and a named graph,
    /// of which all but every tenth are deleted again.
    fn churn(store: &mut Store, rows: std::ops::Range<usize>) {
        let row = |i: usize| {
            let day = i % 9 + 1;
            let xsd = "http://www.w3.org/2001/XMLSchema#";
            format!(
                "<http://ex/s{i}> <http://ex/n> \"{i}.5\"^^<{xsd}decimal> .\n\
                 <http://ex/s{i}> <http://ex/c> \"{i}\"^^<{xsd}integer> .\n\
                 <http://ex/s{i}> <http://ex/d> \"2026-01-0{day}\"^^<{xsd}date> .\n\
                 _:b{i} <http://ex/says> <<( <http://ex/s{i}> <http://ex/p> \"q{i}\"@en )>> .\n\
                 <http://ex/s{i}> <http://ex/label> \"a label for row {i}\" <http://ex/g> .\n"
            )
        };
        let all: String = rows.clone().map(row).collect();
        let gone: String = rows.filter(|i| i % 10 != 0).map(row).collect();
        store.apply_delta(&all, "").unwrap();
        store.apply_delta("", &gone).unwrap();
    }

    fn dataset_heap(store: &Store) -> usize {
        let named = store.graph.named().iter().map(|(_, g)| g.heap_bytes());
        store.graph.heap_bytes() + named.sum::<usize>()
    }

    fn check(mut store: Store) {
        churn(&mut store, 0..400);
        let (before, heap, terms) = (
            answers(&store),
            dataset_heap(&store),
            store.graph.dict().len(),
        );
        assert!(
            before[1].contains("a label for row 390"),
            "the named graph is probed"
        );

        store.compact().unwrap();
        assert_eq!(answers(&store), before);
        assert!(
            dataset_heap(&store) < heap,
            "{} is not below {heap}",
            dataset_heap(&store)
        );
        assert!(
            store.graph.dict().len() < terms / 5,
            "dead terms are dropped"
        );
        assert!(!store.graph.store().has_overlay());

        // The store stays writable, and blank nodes keep their labels.
        store
            .apply_delta(
                "",
                "_:b390 <http://ex/says> <<( <http://ex/s390> <http://ex/p> \"q390\"@en )>> .",
            )
            .unwrap();
        assert!(!store.query(PROBES[5]).unwrap().contains("q390"));
        churn(&mut store, 400..500);
        let before = answers(&store);
        store.compact().unwrap();
        assert_eq!(answers(&store), before);
    }

    #[test]
    fn compact_keeps_answers_and_frees_space() {
        check(Store::new().unwrap());
        check(Store::load("<http://ex/a> <http://ex/n> 41.5 .", "turtle").unwrap());
    }

    #[test]
    fn compact_keeps_a_compressed_store_compressed() {
        let data = "<http://ex/a> <http://ex/n> 41.5 .";
        let store = Store::load_compressed(data, "turtle").unwrap();
        check(store);
        let mut store = Store::load_compressed(data, "turtle").unwrap();
        churn(&mut store, 0..50);
        store.compact().unwrap();
        assert!(store.graph.store().is_compressed());
    }

    /// Steady churn over one live row must not accumulate anything across compactions.
    #[test]
    fn repeated_churn_does_not_grow_a_compacted_store() {
        let mut store = Store::new().unwrap();
        let mut heap = None;
        for i in 0..20 {
            let row = |i: usize| format!("<http://ex/s> <http://ex/p> \"value {i:04}\" .");
            let gone = if i == 0 { String::new() } else { row(i - 1) };
            store.apply_delta(&row(i), &gone).unwrap();
            store.compact().unwrap();
            assert_eq!(*heap.get_or_insert(store.heap_bytes()), store.heap_bytes());
        }
    }

    #[test]
    fn compact_is_a_no_op_with_nothing_to_reclaim() {
        let mut empty = Store::new().unwrap();
        empty.compact().unwrap();
        assert_eq!(empty.size(), 0);
        let data = "GRAPH <http://ex/g> { <http://ex/a> <http://ex/p> 1, 2 } <http://ex/a> <http://ex/p> 3 .";
        let mut store = Store::load_dataset(data, "trig").unwrap();
        let (before, heap) = (answers(&store), dataset_heap(&store));
        store.compact().unwrap();
        assert_eq!((answers(&store), dataset_heap(&store)), (before, heap));
        // A graph that was created or emptied stays declared.
        store
            .update_in_place("CREATE GRAPH <http://ex/e> ; CLEAR GRAPH <http://ex/g>")
            .unwrap();
        store.compact().unwrap();
        let names: Vec<_> = store
            .graph
            .named()
            .iter()
            .map(|(n, _)| n.to_string())
            .collect();
        assert_eq!(names, ["<http://ex/g>", "<http://ex/e>"]);
    }
}
