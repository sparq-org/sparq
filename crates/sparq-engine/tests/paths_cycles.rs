#![cfg(feature = "paths")]

//! Cycles through given nodes: START and END then both restrict the one node where a
//! cycle begins and ends.

use sparq_core::Graph;
use sparq_engine::query_paths;

/// Two cycles, `a b c` and `x y`, and an edge that belongs to neither.
fn cycles(rest: &str) -> Vec<String> {
    let graph = Graph::load_str(
        "@prefix : <urn:> .
         :a :p :b . :b :p :c . :c :p :a . :x :p :y . :y :p :x . :c :p :end .
         :b a :Stop . :x a :Stop . :end a :Stop .",
        "turtle",
    )
    .unwrap();
    let text = format!("PREFIX : <urn:> PATHS SHORTEST CYCLIC {rest} VIA :p");
    let result = query_paths(&graph, &text).unwrap_or_else(|e| panic!("{text}: {e}"));
    let column = |name| result.vars.iter().position(|v| v.as_str() == name).unwrap();
    let (start, end, hop) = (column("s"), column("e"), column("hopIndex"));
    let mut found = Vec::new();
    for row in &result.rows {
        assert_eq!(row[start], row[end], "a cycle ends where it began");
        if row[hop] == Some(oxrdf::Literal::from(0).into()) {
            found.push(row[start].as_ref().unwrap().to_string());
        }
    }
    found.sort();
    found
}

#[test]
fn a_cycle_begins_at_every_node_of_it() {
    assert_eq!(
        cycles("START ?s END ?e"),
        ["<urn:a>", "<urn:b>", "<urn:c>", "<urn:x>", "<urn:y>"]
    );
}

#[test]
fn the_end_of_a_cycle_restricts_its_beginning() {
    assert_eq!(cycles("START ?s END ?e = :b"), ["<urn:b>"]);
    assert_eq!(
        cycles("START ?s END ?e = { ?e a :Stop }"),
        ["<urn:b>", "<urn:x>"]
    );
    assert_eq!(cycles("START ?s = :a END ?e"), ["<urn:a>"]);
    assert_eq!(cycles("START ?s = :a END ?e = :a"), ["<urn:a>"]);
    assert_eq!(cycles("START ?s = :a END ?e = :b"), [""; 0]);
}
