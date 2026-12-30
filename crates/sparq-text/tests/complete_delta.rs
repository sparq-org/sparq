//! An index that follows updates must equal one built from the updated graph.

use oxrdf::{Literal, NamedNode, Term};
use sparq_core::Graph;
use sparq_text::{CompletionIndex, CompletionQuery};

const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const SKOS_PREF_LABEL: &str = "http://www.w3.org/2004/02/skos/core#prefLabel";

fn iri(value: &str) -> Term {
    Term::NamedNode(NamedNode::new_unchecked(value))
}

fn text(value: &str) -> Term {
    Term::Literal(Literal::new_simple_literal(value))
}

fn apply(graph: &mut Graph, index: &mut CompletionIndex, ins: &[[Term; 3]], del: &[[Term; 3]]) {
    graph.apply_delta(ins, del).unwrap();
    index.apply_delta(graph, ins, del);
    assert_eq!(*index, CompletionIndex::build(graph));
}

fn keys(graph: &Graph, index: &CompletionIndex, prefix: &str) -> Vec<String> {
    index
        .complete(graph, &CompletionQuery::new(prefix, 100))
        .into_iter()
        .map(|c| c.key.into())
        .collect()
}

#[test]
fn a_deleted_label_is_gone_and_a_shared_iri_stays() {
    let mut graph = Graph::load_str(
        "<http://e/s1> <http://e/p> <http://e/zebra> .
         <http://e/s2> <http://e/p> <http://e/zebra> .",
        "turtle",
    )
    .unwrap();
    let mut index = CompletionIndex::build(&graph);
    let label = [iri("http://e/s1"), iri(RDFS_LABEL), text("Zed")];
    apply(&mut graph, &mut index, std::slice::from_ref(&label), &[]);
    assert_eq!(keys(&graph, &index, "ze"), ["zebra", "zed"]);
    apply(&mut graph, &mut index, &[], &[label]);
    assert_eq!(keys(&graph, &index, "ze"), ["zebra"]);

    // The IRI goes only with its last triple.
    let edge = |s: &str| [iri(s), iri("http://e/p"), iri("http://e/zebra")];
    apply(&mut graph, &mut index, &[], &[edge("http://e/s1")]);
    assert_eq!(keys(&graph, &index, "ze"), ["zebra"]);
    apply(&mut graph, &mut index, &[], &[edge("http://e/s2")]);
    assert!(index.is_empty());

    // The dictionary already knows the term when it returns.
    apply(&mut graph, &mut index, &[edge("http://e/s1")], &[]);
    assert_eq!(keys(&graph, &index, "ze"), ["zebra"]);
}

#[test]
fn a_triple_both_deleted_and_inserted_is_kept() {
    let mut graph = Graph::load_str("", "turtle").unwrap();
    let mut index = CompletionIndex::build(&graph);
    let label = [iri("http://e/s"), iri(SKOS_PREF_LABEL), text("Kept")];
    let batch = std::slice::from_ref(&label);
    apply(&mut graph, &mut index, batch, batch);
    assert_eq!(keys(&graph, &index, "kept"), ["kept"]);
    // Terms that were never stored are ignored.
    apply(
        &mut graph,
        &mut index,
        &[],
        &[[iri("http://e/x"), iri(RDFS_LABEL), text("No")]],
    );
}

#[test]
fn entities_sharing_a_key_stay_in_order() {
    let entity = |i: usize| iri(&format!("http://e/{i}/profile"));
    let labels: Vec<_> = (0..6)
        .map(|i| [entity(i), iri(RDFS_LABEL), text("Profile")])
        .collect();
    let edges: Vec<_> = (0..6)
        .map(|i| [entity(i), iri("http://e/p"), iri("http://e/o")])
        .collect();
    let mut graph = Graph::load_str("", "turtle").unwrap();
    graph.apply_delta(&edges, &[]).unwrap();
    graph.apply_delta(&labels, &[]).unwrap();
    let mut index = CompletionIndex::build(&graph);
    for label in labels {
        apply(&mut graph, &mut index, &[], &[label]);
    }
}
