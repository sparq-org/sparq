//! A query over enough rows evaluates its expressions on Rayon workers, which have to know the
//! custom aggregates of the calling thread, and only as long as they work for it.
#![cfg(all(feature = "parallel", feature = "window-functions"))]

use oxrdf::{Literal, Term};
use sparq_core::Graph;
use sparq_engine::{CustomAggregateRegistry, query_with_aggregates};

/// Above the engine's threshold for parallel expression evaluation.
const ROWS: usize = 50_100;

fn graph() -> Graph {
    let nt: String = (0..ROWS)
        .map(|i| format!("<http://e/s{i}> <http://e/p> \"{i}\" .\n"))
        .chain((0..3).map(|i| format!("<http://e/t> <http://e/q> \"{i}\" .\n")))
        .collect();
    Graph::load_str(&nt, "ntriples").unwrap()
}

/// `<http://e/f>` counts its members in steps of `step`.
fn registry(step: usize) -> CustomAggregateRegistry {
    let mut registry = CustomAggregateRegistry::new();
    registry.register("http://e/f", move |values: &[Option<Term>]| {
        Ok(Some(Literal::from((values.len() * step) as u64).into()))
    });
    registry
}

/// How many subjects have 3 members in the group of an `EXISTS`, which depends on the row.
fn answer(graph: &Graph, registry: &CustomAggregateRegistry, members: usize) -> usize {
    let exists = format!(
        "EXISTS {{ SELECT ?t {{ ?t <http://e/q> ?v FILTER(?v != ?s) }} GROUP BY ?t HAVING(<http://e/f>(?v) = {members}) }}"
    );
    let query = format!("SELECT ?s {{ ?s <http://e/p> ?o BIND({exists} AS ?b) FILTER(?b && STRLEN(?o) > 0) }}");
    query_with_aggregates(graph, &query, registry).unwrap().rows.len()
}

#[test]
fn workers_know_the_custom_aggregates_of_the_query() {
    let graph = graph();
    assert_eq!(answer(&graph, &registry(1), 3), ROWS);
    // The next query brings other functions under the same name.
    assert_eq!(answer(&graph, &registry(2), 3), 0);
    assert_eq!(answer(&graph, &registry(2), 6), ROWS);
}
