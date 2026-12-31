//! Updates that write several graphs, in turns: the engine finds each graph by its name, also
//! after a `DROP` has moved the others (#8165).

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::{query, update, update_in_place_capturing, QueryBudget, UpdateEffect};

const DATA: &str = "PREFIX : <http://e/> :a :p 0 . \
    :g1 { :a :p 1 } :g2 { :a :p 2 } :g3 { :a :p 3 }";

/// The triples of every graph, after `sparql` as `update` and as `update_in_place` apply it, with
/// the graphs that the effects write, in their order.
fn apply(sparql: &str) -> (Vec<String>, Vec<String>) {
    let sparql = format!("PREFIX : <http://e/> {sparql}");
    let short = |term: &Term| term.to_string().replace("http://e/", "");
    let lines = |graph: &Graph| {
        let all = "SELECT ?g ?s ?p ?o { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }";
        let line = |row: &Vec<Option<Term>>| {
            let terms: Vec<_> = row.iter().flatten().map(short).collect();
            terms
                .join(" ")
                .replace("\"^^<http://www.w3.org/2001/XMLSchema#integer>", "")
                .replace('"', "")
        };
        let mut lines: Vec<_> = query(graph, all).unwrap().rows.iter().map(line).collect();
        lines.sort();
        lines
    };
    let mut graph = Graph::load_dataset(DATA, "trig").unwrap();
    let rebuilt = update(&graph, &sparql).unwrap();
    let effects = update_in_place_capturing(&mut graph, &sparql, &QueryBudget::unlimited());
    assert_eq!(lines(&rebuilt), lines(&graph), "{sparql}");
    let written = effects
        .unwrap()
        .into_iter()
        .filter_map(|effect| match effect {
            UpdateEffect::Delta { slot, .. } => Some(slot.as_ref().map_or("DEFAULT".into(), short)),
            _ => None,
        });
    (lines(&graph), written.collect())
}

#[test]
fn graphs_that_take_turns() {
    let (lines, written) = apply(
        "INSERT DATA { GRAPH :new { :b :p 1 } GRAPH :g2 { :b :p 2 } :b :p 3 . \
         GRAPH :new { :b :p 4 } GRAPH :g2 { :b :p 5 } GRAPH :new { :b :p 6 } }",
    );
    assert_eq!(
        lines,
        [
            "<a> <p> 0",
            "<b> <p> 3",
            "<g1> <a> <p> 1",
            "<g2> <a> <p> 2",
            "<g2> <b> <p> 2",
            "<g2> <b> <p> 5",
            "<g3> <a> <p> 3",
            "<new> <b> <p> 1",
            "<new> <b> <p> 4",
            "<new> <b> <p> 6",
        ]
    );
    assert_eq!(written, ["<new>", "<g2>", "DEFAULT"]);
}

#[test]
fn graphs_that_a_drop_has_moved() {
    let (lines, _) = apply(
        "DROP GRAPH :g1 ; INSERT DATA { GRAPH :g3 { :b :p 1 } GRAPH :g1 { :b :p 2 } } ; \
         DELETE DATA { GRAPH :g2 { :a :p 2 } GRAPH :none { :a :p 2 } } ; CLEAR GRAPH :g1 ; \
         INSERT { GRAPH :copy { ?s ?p ?o } } WHERE { GRAPH :g3 { ?s ?p ?o } }",
    );
    assert_eq!(
        lines,
        [
            "<a> <p> 0",
            "<copy> <a> <p> 3",
            "<copy> <b> <p> 1",
            "<g3> <a> <p> 3",
            "<g3> <b> <p> 1"
        ]
    );
    for drop in ["DROP NAMED", "DROP ALL"] {
        let (lines, _) = apply(&format!(
            "{drop} ; INSERT DATA {{ GRAPH :g3 {{ :b :p 1 }} }}"
        ));
        let named: Vec<_> = lines.iter().filter(|line| line.starts_with("<g")).collect();
        assert_eq!(named, ["<g3> <b> <p> 1"], "{drop}");
    }
}
