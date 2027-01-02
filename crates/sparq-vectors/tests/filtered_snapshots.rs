//! A filtered `vec:` query reads one generation of the graph: the filter, the vectors and the join
//! all see the graph that was passed in, also when a writer publishes new generations meanwhile.
#![cfg(all(feature = "vec-predicate", feature = "filtered-ann"))]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_vectors::{query_vec, VectorStore};

const THINGS: usize = 12;
const K: usize = 3;

fn thing(i: usize) -> Term {
    Term::NamedNode(NamedNode::new(format!("http://ex/{i}")).unwrap())
}

/// The store of `graph`: thing `i` lies at an angle that grows with `i`, so 0 is the nearest to
/// `1,0` and the order of the neighbours is the order of the numbers.
fn store(graph: &Graph, name: &str) -> VectorStore {
    let path: PathBuf =
        std::env::temp_dir().join(format!("sparq_vec_snapshots_{}_{name}.spqv", std::process::id()));
    let mut store = VectorStore::create(&path, 2).unwrap().with_fingerprint(graph);
    for i in 0..THINGS {
        let (sin, cos) = (i as f32 * 0.2).sin_cos();
        store.put(graph.id_of(&thing(i)).unwrap(), &[cos, sin]).unwrap();
    }
    store.finalize().unwrap();
    let _ = std::fs::remove_file(&path);
    store
}

fn kinds(cars: impl Fn(usize) -> bool) -> Vec<String> {
    (0..THINGS)
        .map(|i| format!("<http://ex/{i}> <http://ex/kind> <http://ex/{}> .\n", if cars(i) { "Car" } else { "Boat" }))
        .collect()
}

/// The `K` cars that are the nearest to `1,0`.
fn nearest_cars(graph: &Graph, store: &VectorStore) -> Vec<Term> {
    let query = format!(
        "PREFIX vec: <http://sparq.dev/vec#>
         SELECT ?n {{ (?n ?score) vec:search (\"1,0\" {K}) . ?n <http://ex/kind> <http://ex/Car> }}
         ORDER BY DESC(?score)"
    );
    let result = query_vec(graph, &query, store).unwrap();
    result.rows.into_iter().map(|mut row| row.remove(0).unwrap()).collect()
}

/// An update that changes which things are cars, but neither the terms nor the number of triples.
fn swap(graph: &mut Graph, from: usize, to: usize) {
    let update = format!(
        "PREFIX ex: <http://ex/>
         DELETE DATA {{ ex:{from} ex:kind ex:Car . ex:{to} ex:kind ex:Boat }} ;
         INSERT DATA {{ ex:{from} ex:kind ex:Boat . ex:{to} ex:kind ex:Car }}"
    );
    sparq_engine::update_in_place(graph, &update).unwrap();
}

#[test]
fn an_update_that_keeps_the_terms_changes_the_filter() {
    let mut graph = Graph::load_str(&kinds(|i| i < 3).concat(), "ntriples").unwrap();
    let store = store(&graph, "swap");
    assert_eq!(nearest_cars(&graph, &store), [thing(0), thing(1), thing(2)]);
    swap(&mut graph, 1, 7);
    assert_eq!(nearest_cars(&graph, &store), [thing(0), thing(2), thing(7)]);
}

/// Two datasets with the same terms and as many triples, one after the other on one thread.
#[test]
fn another_dataset_has_its_own_filter() {
    let mut lines = kinds(|i| i % 2 == 0);
    for (name, first) in [("forward", 0), ("backward", 0), ("odd", 1)] {
        if name == "odd" {
            lines = kinds(|i| i % 2 == 1);
        }
        lines.reverse();
        let graph = Graph::load_str(&lines.concat(), "ntriples").unwrap();
        let expected: Vec<_> = (0..K).map(|n| thing(first + 2 * n)).collect();
        assert_eq!(nearest_cars(&graph, &store(&graph, name)), expected, "{name}");
    }
}

/// Readers take the newest generation while a writer publishes others. Each answer has to fit the
/// generation that the reader took, and no other.
#[test]
fn concurrent_readers_each_see_one_generation() {
    let first = Graph::load_str(&kinds(|i| i < K).concat(), "ntriples").unwrap();
    let store = store(&first, "concurrent");
    let newest = Mutex::new((Arc::new(first), (0..K).collect::<Vec<_>>()));
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                for _ in 0..200 {
                    let (graph, cars) = newest.lock().unwrap().clone();
                    let expected: Vec<_> = cars.into_iter().map(thing).collect();
                    assert_eq!(nearest_cars(&graph, &store), expected);
                }
            });
        }
        for step in 0..200 {
            let (graph, mut cars) = newest.lock().unwrap().clone();
            let to = (0..THINGS).cycle().skip(step * 5).find(|i| !cars.contains(i)).unwrap();
            let from = cars.remove(step % K);
            cars.push(to);
            cars.sort_unstable();
            let mut next = graph.fork();
            swap(&mut next, from, to);
            *newest.lock().unwrap() = (Arc::new(next), cars);
        }
    });
}
