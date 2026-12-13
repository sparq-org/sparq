use oxrdf::{NamedNode, Term};
use sparq_core::Graph;
use sparq_engine::{
    describe, query, theta_antijoin_testing, update_in_place, with_view, DatasetView,
    DefaultGraphMode,
};
use std::collections::HashSet;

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

fn named_copies() -> Graph {
    // The same triple in every graph makes the inner solutions identical.
    let data: String = (0..64)
        .map(|i| format!("<urn:s> <urn:p> <urn:t> <urn:g{i}> .\n"))
        .collect();
    Graph::load_dataset(&data, "nquads").unwrap()
}

#[test]
fn bnode_string_is_scoped_to_each_graph_solution() {
    let dataset = named_copies();
    let result = query(
        &dataset,
        "SELECT ?g ?a ?b WHERE { GRAPH ?g {
            ?x <urn:p> ?y
            BIND(BNODE('x') AS ?a)
            BIND(BNODE('x') AS ?b)
        } }",
    )
    .unwrap();
    assert_eq!(result.len(), dataset.named().len());
    let mut graphs = HashSet::new();
    let mut nodes = HashSet::new();
    for row in &result.rows {
        let name = row[0].as_ref().unwrap();
        assert!(graphs.insert(name));
        assert_eq!(row[1], row[2]);
        let node = row[1].as_ref().unwrap();
        assert!(node.is_blank_node());
        assert!(nodes.insert(node), "repeated {node} in {name}");
    }
    assert!(dataset
        .named()
        .iter()
        .all(|(name, _)| graphs.contains(name)));
}

#[test]
fn bnode_string_inserts_one_subject_per_graph_solution() {
    let mut dataset = named_copies();
    update_in_place(
        &mut dataset,
        "INSERT { ?b <urn:p> <urn:value> }
         WHERE { GRAPH ?g { ?x <urn:p> ?y BIND(BNODE('x') AS ?b) } }",
    )
    .unwrap();
    let inserted = query(&dataset, "SELECT ?b WHERE { ?b <urn:p> <urn:value> }").unwrap();
    assert_eq!(inserted.len(), dataset.named().len());
    assert!(inserted
        .rows
        .iter()
        .all(|row| row[0].as_ref().unwrap().is_blank_node()));
}

#[test]
fn bnode_string_preserves_solution_identity_across_exists_and_filter() {
    // Include enough rows for the optional columnar FILTER path.
    let filtered = format!(
        "SELECT ?a (BNODE('x') AS ?b) WHERE {{
            VALUES ?x {{ {} 1 1 }}
            BIND(BNODE('x') AS ?a)
            FILTER(?x > 0)
        }}",
        "0 ".repeat(300)
    );
    for text in [
        "SELECT ?a ?b WHERE {
            VALUES ?x { 1 1 }
            BIND(BNODE('x') AS ?a)
            BIND(IF(EXISTS { BIND(BNODE('x') AS ?inner) }, BNODE('x'), 0) AS ?b)
        }",
        "SELECT ?a ?b WHERE {
            VALUES ?x { 1 1 }
            BIND(BNODE('x') AS ?a)
            BIND(BNODE('x') AS ?b)
            FILTER(sameTerm(?a, BNODE('x')))
        }",
        &filtered,
    ] {
        let result = query(&Graph::new(), text).unwrap();
        assert_eq!(result.len(), 2);
        for row in &result.rows {
            assert!(row[0].as_ref().unwrap().is_blank_node());
            assert_eq!(row[0], row[1], "{text}");
        }
        assert_ne!(result.rows[0], result.rows[1]);
    }
}

#[test]
fn bnode_string_in_order_by_uses_each_input_solution() {
    // The highest key belongs to neither the first nor the last input row.
    for (limit, expected) in [("", vec![3, 2, 1]), ("LIMIT 1", vec![3])] {
        let result = query(
            &Graph::new(),
            &format!(
                "SELECT ?x WHERE {{
                VALUES ?x {{ 1 3 2 }} BIND(BNODE('x') AS ?a)
            }} ORDER BY DESC(IF(sameTerm(?a, BNODE('x')), ?x, 0)) {limit}"
            ),
        )
        .unwrap();
        let rows: Vec<_> = expected
            .into_iter()
            .map(|n| vec![Some(Term::Literal(n.into()))])
            .collect();
        assert_eq!(result.rows, rows);
    }
}

#[test]
fn bnode_string_in_aggregate_distinguishes_duplicate_solutions() {
    let result = query(
        &Graph::new(),
        "SELECT (COUNT(DISTINCT BNODE('x')) AS ?n) WHERE { VALUES ?x { 1 1 } }",
    )
    .unwrap();
    assert_eq!(result.rows, [[Some(Term::Literal(2.into()))]]);
}

#[test]
fn describe_bnode_retry_uses_the_active_default_graph() {
    // Cover the counter in any test order. Each named candidate forces a
    // retry whose label also occurs in the store's default graph.
    let mut data = String::new();
    for i in 0..16 {
        data.push_str(&format!(
            "_:fnb{i} <urn:p> <urn:a> <urn:g> .\n_:fnb{i}_0 <urn:q> <urn:b> .\n"
        ));
    }
    let dataset = Graph::load_dataset(&data, "nquads").unwrap();
    let view = DatasetView {
        base: &dataset,
        named: std::sync::Arc::new(
            [NamedNode::new("urn:g").unwrap().into()]
                .into_iter()
                .collect(),
        ),
        default: DefaultGraphMode::Empty,
    };
    with_view(&view, || {
        let triples = describe(&dataset, "DESCRIBE ?n WHERE { BIND(BNODE() AS ?n) }").unwrap();
        assert!(triples.is_empty(), "{triples:?}");

        // FROM has already folded the view into a new default graph.
        let triples = describe(
            &dataset,
            "DESCRIBE ?n FROM <urn:g> WHERE { ?n <urn:p> <urn:a> }",
        )
        .unwrap();
        assert_eq!(triples.len(), 16);
        assert!(triples.iter().all(|t| t.predicate.as_str() == "urn:p"));
    });
}
