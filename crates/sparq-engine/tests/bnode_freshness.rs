use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::{query, theta_antijoin_testing};

// This integration binary has its own BNODE() counter. Cover the initial
// candidates, including any extra evaluations of the left side of OPTIONAL.
fn ranks() -> Graph {
    let mut ttl =
        String::from("@prefix ex: <http://example.org/> . ex:d ex:selected true; ex:rank 5 .\n");
    for i in 0..8 {
        ttl.push_str(&format!("_:fnb{i} ex:rank 1 .\n"));
    }
    Graph::load_str(&ttl, "turtle").unwrap()
}

#[test]
fn bnode_does_not_match_a_stored_node_in_optional() {
    let graph = ranks();
    let text = "PREFIX ex: <http://example.org/>
        SELECT ?d WHERE {
            ?d ex:selected true; ex:rank ?r
            BIND(BNODE() AS ?k)
            OPTIONAL { ?k2 ex:rank ?r2 FILTER(sameTerm(?k, ?k2) && ?r2 < ?r) }
            FILTER(!bound(?k2))
        }";
    let d = Term::NamedNode(NamedNode::new("http://example.org/d").unwrap());
    for enabled in [false, true] {
        let previous = theta_antijoin_testing::set_enabled(enabled);
        let result = query(&graph, text);
        theta_antijoin_testing::set_enabled(previous);
        assert_eq!(
            result.unwrap().rows,
            [[Some(d.clone())]],
            "theta = {enabled}"
        );
    }
}

#[test]
fn bnode_inside_graph_is_fresh_after_translation() {
    let mut dataset = ranks();
    dataset
        .add_named(NamedNode::new("urn:g").unwrap().into(), Graph::new())
        .unwrap();
    let result = query(
        &dataset,
        "SELECT ?k WHERE { GRAPH <urn:g> { VALUES ?x { 1 1 } BIND(BNODE() AS ?k) } }",
    )
    .unwrap();
    assert_eq!(result.len(), 2);
    for row in &result.rows {
        let node = row[0].as_ref().unwrap();
        assert!(node.is_blank_node());
        assert_eq!(dataset.id_of(node), None);
    }
    assert_ne!(result.rows[0], result.rows[1]);
}
