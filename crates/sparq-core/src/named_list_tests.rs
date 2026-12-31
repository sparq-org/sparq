use super::*;
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

fn iri(s: impl std::fmt::Display) -> Term {
    Term::NamedNode(oxrdf::NamedNode::new_unchecked(format!("urn:{s}")))
}

fn triple(i: u8) -> [Term; 3] {
    [iri(format!("s/{}", i % 3)), iri("p"), iri(format!("o/{i}"))]
}

fn graph_of(triples: impl IntoIterator<Item = u8>) -> Graph {
    let mut graph = Graph::default();
    graph.apply_delta(&triples.into_iter().map(triple).collect::<Vec<_>>(), &[]).unwrap();
    graph.compact().unwrap();
    graph
}

/// Graphs `0..count`, each with one triple of its own.
fn dataset(count: u8) -> Graph {
    let mut dataset = graph_of([200]);
    for i in 0..count {
        dataset.add_named(iri(i), graph_of([i])).unwrap();
    }
    dataset
}

fn triples(graph: &Graph) -> BTreeSet<String> {
    graph.iter_ids().map(|ids| format!("{:?}", ids.map(|id| graph.dict.term(id)))).collect()
}

fn expected(numbers: &BTreeSet<u8>) -> BTreeSet<String> {
    numbers.iter().map(|&i| format!("{:?}", triple(i))).collect()
}

/// How many named graphs at the same position are one graph for both.
fn shared(a: &Graph, b: &Graph) -> usize {
    a.named.iter().zip(&b.named).filter(|((_, a), (_, b))| a.is_shared_with(b)).count()
}

fn with_prefix(graph: &Graph, prefix: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    graph.for_named_graphs_with_prefix(prefix, |name, _| {
        names.insert(name.to_string());
    });
    names
}

type Model = BTreeMap<u8, BTreeSet<u8>>;

fn assert_is(graph: &Graph, model: &Model) {
    assert_eq!(graph.named().len(), model.len());
    for (name, numbers) in model {
        let graph = graph.named_graph(&iri(name)).expect("the graph is listed");
        assert_eq!(triples(graph), expected(numbers), "graph {name}");
    }
    let names = |prefix: &str| -> BTreeSet<String> {
        let all = model.keys().map(|name| iri(name).to_string());
        all.filter(|name| name.starts_with(&format!("<{prefix}"))).collect()
    };
    assert_eq!(with_prefix(graph, "urn:1"), names("urn:1"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(if cfg!(miri) { 2 } else { 64 }))]

    /// Datasets that share graphs behave as if each had its own.
    #[test]
    fn a_change_is_seen_by_its_own_dataset_only(
        steps in prop::collection::vec((0u8..9, any::<prop::sample::Index>(), 0u8..12, 0u8..8), 1..60),
    ) {
        let mut all = vec![(dataset(4), (0..4).map(|i| (i, BTreeSet::from([i]))).collect::<Model>())];
        for (step, which, name, number) in steps {
            let at = which.index(all.len());
            let (graph, model) = &mut all[at];
            let position = graph.named_graph_index(&iri(name));
            match step {
                0 | 1 => {
                    let copy = (graph.fork(), model.clone());
                    all.push(copy);
                }
                2 => {
                    graph.set_named(iri(name), graph_of([number])).unwrap();
                    model.insert(name, BTreeSet::from([number]));
                }
                3 => {
                    graph.remove_named(&iri(name)).unwrap();
                    model.remove(&name);
                }
                4 | 5 => if let Some(i) = position {
                    graph.apply_delta_to_named(i, &[triple(number)], &[]).unwrap();
                    model.get_mut(&name).unwrap().insert(number);
                },
                6 => if let Some(i) = position {
                    graph.apply_delta_to_named(i, &[], &[triple(number)]).unwrap();
                    model.get_mut(&name).unwrap().remove(&number);
                },
                7 => {
                    graph.compact().unwrap();
                    prop_assert_eq!(graph.pending_delta_len(), 0);
                }
                _ => if all.len() > 1 {
                    all.remove(at);
                },
            }
            for (graph, model) in &all {
                assert_is(graph, model);
            }
        }
    }
}

#[test]
fn a_fork_copies_the_list_and_a_graph_when_it_changes_them() {
    let mut first = dataset(5);
    let mut second = first.fork();
    assert!(first.named.is_shared_with(&second.named));

    // The default graph is not on the list.
    second.apply_delta(&[triple(100)], &[]).unwrap();
    assert!(first.named.is_shared_with(&second.named));

    second.apply_delta_to_named(3, &[triple(101)], &[]).unwrap();
    assert!(!first.named.is_shared_with(&second.named));
    assert_eq!(shared(&first, &second), 4);
    assert!(!first.named[3].1.is_shared_with(&second.named[3].1));

    // So does the dataset that was forked.
    let third = first.fork();
    first.apply_delta_to_named(0, &[triple(102)], &[]).unwrap();
    assert_eq!(shared(&first, &third), 4);
    assert_eq!(shared(&first, &second), 3);
    assert_eq!(triples(&third.named[0].1), expected(&BTreeSet::from([0])));

    // The only owner of a graph changes it in place.
    drop((second, third));
    let before: *const Graph = first.named[1].1.opened().unwrap();
    first.apply_delta_to_named(1, &[triple(103)], &[]).unwrap();
    assert!(std::ptr::eq(before, first.named[1].1.opened().unwrap()));
}

#[test]
fn a_graph_taken_from_one_dataset_stays_in_the_other() {
    let mut first = dataset(3);
    let second = first.fork();
    let taken = first.take_named().unwrap();
    assert_eq!(taken.len(), 3);
    assert!(first.named().is_empty());
    for (i, (name, graph)) in (0..).zip(taken) {
        assert_eq!(name, iri(i));
        assert_eq!(triples(&graph), expected(&BTreeSet::from([i])));
    }
    assert_eq!(second.named().len(), 3);
    assert_eq!(triples(&second.named[2].1), expected(&BTreeSet::from([2])));
}

#[test]
fn compaction_folds_the_changed_graphs_only() {
    let first = dataset(5);
    let mut second = first.fork();
    second.apply_delta_to_named(3, &[triple(101)], &[triple(3)]).unwrap();
    // A new triple with two new terms, and a deletion.
    assert_eq!(second.pending_delta_len(), 4);
    second.compact().unwrap();
    assert_eq!(second.pending_delta_len(), 0);
    assert_eq!(second.named[3].1.pending_delta_len(), 0);
    assert_eq!(shared(&first, &second), 4);
    assert_eq!(triples(&second.named[3].1), expected(&BTreeSet::from([101])));

    // Graphs inside a named graph count too.
    let mut outer = Graph::default();
    outer.add_named(iri("outer"), second).unwrap();
    let mut fork = outer.fork();
    fork.named[0].1.apply_delta_to_named(0, &[triple(102)], &[]).unwrap();
    assert_eq!(fork.pending_delta_len(), 2);
    fork.compact().unwrap();
    assert_eq!(fork.pending_delta_len(), 0);
    assert_eq!(outer.named[0].1.named[0].1.len(), 1);
    assert_eq!(fork.named[0].1.named[0].1.len(), 2);
    assert_eq!(shared(&outer.named[0].1, &fork.named[0].1), 4);
}

#[test]
fn the_order_of_the_names_is_kept_until_they_change() {
    let order = |graph: &Graph| graph.graph_prefix_index.lock().unwrap().clone();
    let first = dataset(12);
    assert_eq!(with_prefix(&first, "urn:1").len(), 3);
    let mut second = first.fork();
    let (_, before) = order(&first).unwrap();
    second.apply_delta_to_named(3, &[triple(101)], &[]).unwrap();
    assert!(Arc::ptr_eq(&before, &order(&second).unwrap().1));

    second.remove_named(&iri(0)).unwrap();
    second.add_named(iri(100), Graph::default()).unwrap();
    assert_eq!(second.named().len(), 12);
    assert_eq!(with_prefix(&second, "urn:1").len(), 4);
    assert_eq!(with_prefix(&first, "urn:1").len(), 3);
}

#[cfg(feature = "mmap")]
#[test]
fn the_graphs_of_a_store_are_forked_at_once() {
    let dir = std::env::temp_dir().join(format!("sparq_named_list_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dataset(3).save(&dir).unwrap();
    let reader = Graph::open_read_only(&dir).unwrap();
    assert!(!reader.is_in_memory());
    drop(reader);

    let mut store = Graph::open(&dir).unwrap();
    assert!(store.named.share().is_none());
    for i in 0..3 {
        store.apply_delta_to_named(i, &[triple(101)], &[]).unwrap();
    }
    assert!(store.named.share().is_none(), "also when all of them are open for writing");
    let mut fork = store.fork();
    assert_eq!(shared(&store, &fork), 0);
    assert!(fork.is_in_memory());
    let second = fork.fork();
    assert!(fork.named.is_shared_with(&second.named));
    fork.apply_delta_to_named(1, &[], &[triple(101)]).unwrap();
    store.apply_delta_to_named(0, &[triple(102)], &[]).unwrap();
    assert_eq!([0, 1, 2].map(|i| second.named[i].1.len()), [2, 2, 2]);
    drop((store, fork, second));

    let store = Graph::open(&dir).unwrap();
    assert_eq!([0, 1, 2].map(|i| store.named[i].1.len()), [3, 2, 2]);
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}
