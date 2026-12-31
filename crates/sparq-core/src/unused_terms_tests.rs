//! Terms are counted and removed once no triple uses them, and nothing else changes.

use super::*;

/// Row `i` of a table of numbers, dates, labels and statements about statements.
fn row(i: usize) -> String {
    let xsd = "http://www.w3.org/2001/XMLSchema#";
    format!(
        "<http://e/s{i}> <http://e/n> \"{i}.5\"^^<{xsd}decimal> .\n\
         <http://e/s{i}> <http://e/c> \"{i}\"^^<{xsd}integer> .\n\
         <http://e/s{i}> <http://e/d> \"2026-01-01T00:{:02}:00Z\"^^<{xsd}dateTime> .\n\
         _:b{i} <http://e/says> <<( <http://e/s{i}> <http://e/p> \"q{i}\"@en )>> .\n\
         <http://e/s{i}> <http://e/label> \"label {i}\" <http://e/g{}> .\n",
        i % 60,
        i % 2,
    )
}

fn rows(rows: impl Iterator<Item = usize>) -> String {
    rows.map(row).collect()
}

/// Every triple of each graph in the order of a scan, with what the caches say of its object.
fn contents(graph: &Graph) -> Vec<String> {
    let graphs = std::iter::once((None, graph))
        .chain(graph.named().iter().map(|(name, g)| (Some(name), &**g)));
    let mut contents = Vec::new();
    for (name, graph) in graphs {
        contents.push(format!("{name:?}"));
        contents.extend(graph.iter_ids().map(|ids| {
            let object = ids[2];
            let values = (
                graph.numeric_value(object),
                graph.temporal_value(object),
                graph.exact_temporal_value(object),
            );
            format!("{:?} {values:?}", ids.map(|id| graph.dict.term(id)))
        }));
    }
    contents
}

/// Of the rows 0 to 99 only every tenth is left, and an empty graph.
fn mostly_deleted() -> Graph {
    let mut graph = Graph::load_dataset(&rows(0..100), "nquads").unwrap();
    graph
        .add_named(
            NamedNode::new_unchecked("http://e/empty").into(),
            Graph::new(),
        )
        .unwrap();
    graph
        .apply_delta_nquads("", &rows((0..100).filter(|i| i % 10 != 0)))
        .unwrap();
    graph
}

#[test]
fn terms_without_a_triple_are_counted() {
    let text = "<http://e/s> <http://e/p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
                <http://e/s> <http://e/p> <<( <http://e/a> <http://e/b> <<( <http://e/c> <http://e/b> \"d\" )>> )>> .\n\
                <http://e/s> <http://e/p> \"named\" <http://e/g> .\n";
    let mut graph = Graph::load_dataset(text, "nquads").unwrap();
    // s, p, a, b, c, d and two triple terms; s, p and "named" in the graph g. The integer is none.
    assert_eq!((graph.stored_terms(), graph.unused_terms()), (11, 0));
    let lines: Vec<_> = text.lines().collect();
    graph.apply_delta_nquads("", lines[0]).unwrap();
    assert_eq!(graph.unused_terms(), 0);
    graph.apply_delta_nquads("", lines[1]).unwrap();
    assert_eq!(graph.unused_terms(), 8);
    // A part of a triple term that something else uses stays in use.
    graph
        .apply_delta_nquads("<http://e/a> <http://e/p> \"d\" .", "")
        .unwrap();
    assert_eq!(graph.unused_terms(), 5);
    graph.apply_delta_nquads("", lines[2]).unwrap();
    assert_eq!((graph.stored_terms(), graph.unused_terms()), (11, 8));
    graph.vacuum().unwrap();
    assert_eq!((graph.stored_terms(), graph.unused_terms()), (3, 0));
}

#[test]
fn a_vacuum_in_memory_changes_nothing_but_the_ids() {
    let pending = mostly_deleted();
    let mut folded = mostly_deleted();
    folded.compact().unwrap();
    let expected = contents(&pending);
    for (mut graph, compressed) in [
        (pending, false),
        (folded.fork(), false),
        (folded.into_compressed(), true),
    ] {
        let stored = graph.stored_terms();
        let used = stored - graph.unused_terms();
        assert!(used < stored / 5);
        graph.vacuum().unwrap();
        assert_eq!(contents(&graph), expected);
        assert_eq!((graph.stored_terms(), graph.unused_terms()), (used, 0));
        assert_eq!(
            (graph.store.is_compressed(), graph.store.has_overlay()),
            (compressed, false)
        );

        // It takes updates as before, in each graph.
        graph
            .apply_delta_nquads(&row(5), &rows([10, 20].into_iter()))
            .unwrap();
        let kept = [0, 5, 30, 40, 50, 60, 70, 80, 90];
        let mut same = Graph::load_dataset(&rows(kept.into_iter()), "nquads").unwrap();
        same.add_named(
            NamedNode::new_unchecked("http://e/empty").into(),
            Graph::new(),
        )
        .unwrap();
        let sorted = |graph| {
            let mut contents = contents(graph);
            contents.sort();
            contents
        };
        assert_eq!(sorted(&graph), sorted(&same));
    }
}

#[test]
fn a_vacuum_leaves_forks_and_graphs_without_unused_terms_alone() {
    let mut graph = mostly_deleted();
    graph.compact().unwrap();
    let full = Graph::load_str("<http://e/s> <http://e/p> \"full\" .", "turtle").unwrap();
    graph
        .add_named(NamedNode::new_unchecked("http://e/full").into(), full)
        .unwrap();
    let older = graph.fork();
    let (expected, stored) = (contents(&graph), graph.stored_terms());
    graph.vacuum().unwrap();
    assert_eq!((contents(&older), older.stored_terms()), (expected, stored));
    let shared: Vec<_> = graph
        .named
        .iter()
        .zip(&older.named)
        .map(|((_, a), (_, b))| a.is_shared_with(b))
        .collect();
    assert_eq!(shared, [false, false, true, true]); // g0, g1, empty, full
                                                    // Again, there is nothing to do.
    let before = graph.fork();
    graph.vacuum().unwrap();
    assert!(graph
        .named
        .iter()
        .zip(&before.named)
        .all(|((_, a), (_, b))| a.is_shared_with(b)));
    // Changes that wait are folded even so.
    graph.apply_delta_nquads(&row(200), "").unwrap();
    assert!(graph.store.has_overlay() && graph.unused_terms() == 0);
    graph.vacuum().unwrap();
    assert!(!graph.store.has_overlay());
}
