use oxrdf::NamedNode;
use sparq_core::Graph;
use sparq_engine::{
    apply_effects, ask, parse_update_rec2013, query, update, update_graph_scope, update_in_place,
    update_in_place_algebra_capturing, where_update_effects, where_update_effects_over,
    QueryBudget,
};
use std::sync::Arc;

// This binary has its own BNODE() counter. Cover every call in any test order,
// placing the first retry in a different graph from the base candidate.
fn dataset(source: &str, destination: &str) -> Graph {
    let mut data = String::new();
    for i in 0..32 {
        data.push_str(&format!(
            "_:fnb{i} <urn:src> <urn:v> {source} .\n\
             _:fnb{i}_0 <urn:existing> <urn:v> {destination} .\n"
        ));
    }
    Graph::load_dataset(&data, "nquads").unwrap()
}

fn check_templates(base: &Graph, result: &Graph, insert: bool) {
    let existing = "SELECT ?s WHERE { ?s <urn:existing> <urn:v> }";
    assert_eq!(query(result, existing).unwrap().len(), base.len());
    let rows = query(result, "SELECT ?s WHERE { ?s <urn:new> <urn:v> }").unwrap();
    assert_eq!(rows.len(), usize::from(insert));
    if insert {
        let node = rows.rows[0][0].as_ref().unwrap();
        assert!(node.is_blank_node());
        assert!(base.id_of(node).is_none());
        assert!(base.named().iter().all(|(_, g)| g.id_of(node).is_none()));
    }
}

#[test]
fn bnode_using_delete_keeps_existing_subjects() {
    check_using("DELETE", "existing");
}

#[test]
fn bnode_using_insert_creates_a_distinct_subject() {
    check_using("INSERT", "new");
}

fn check_using(verb: &str, predicate: &str) {
    let base = dataset("<urn:src>", "");
    let text = format!(
        "{verb} {{ ?n <urn:{predicate}> <urn:v> }} USING <urn:src>
             WHERE {{ FILTER EXISTS {{ ?s <urn:src> <urn:v> }}
                      FILTER NOT EXISTS {{ ?s <urn:existing> <urn:v> }}
                      BIND(BNODE() AS ?n) }}"
    );
    let check = |result: &Graph| check_templates(&base, result, verb == "INSERT");
    check(&update(&base, &text).unwrap());
    let mut live = base.fork();
    update_in_place(&mut live, &text).unwrap();
    check(&live);

    let parsed = parse_update_rec2013(&text).unwrap();
    let budget = QueryBudget::unlimited();
    let effects = where_update_effects(&base, &parsed, None, &budget)
        .unwrap()
        .unwrap();
    let mut replay = base.fork();
    apply_effects(&mut replay, &effects).unwrap();
    check(&replay);

    let mut working = base.fork();
    let effects =
        update_in_place_algebra_capturing(&mut working, &parsed, None, None, &budget).unwrap();
    check(&working);
    let mut replay = base.fork();
    apply_effects(&mut replay, &effects).unwrap();
    check(&replay);
}

#[test]
fn bnode_read_view_keeps_patterns_restricted_and_reserves_destination() {
    let base = dataset("<urn:src>", "");
    let reads = Arc::new(
        [NamedNode::new("urn:src").unwrap().into()]
            .into_iter()
            .collect(),
    );
    let parsed = parse_update_rec2013(
        "INSERT { ?n <urn:new> <urn:v> } WHERE {
            GRAPH <urn:src> { BIND(BNODE() AS ?n) }
            FILTER NOT EXISTS { ?s <urn:existing> <urn:v> }
        }",
    )
    .unwrap();
    let effects = where_update_effects(&base, &parsed, Some(&reads), &QueryBudget::unlimited())
        .unwrap()
        .unwrap();
    let mut replay = base.fork();
    apply_effects(&mut replay, &effects).unwrap();
    check_templates(&base, &replay, true);
}

#[test]
fn bnode_over_a_derived_dataset_reserves_the_store() {
    let base = dataset("<urn:src>", "");
    // What is left of the store for a reader who sees none of it.
    let active = Graph::new();
    for using in ["", "USING <urn:src>"] {
        let parsed = parse_update_rec2013(&format!(
            "INSERT {{ ?n <urn:new> <urn:v> }} {using} WHERE {{
                FILTER NOT EXISTS {{ ?s <urn:existing> <urn:v> }} BIND(BNODE() AS ?n) }}"
        ))
        .unwrap();
        let budget = QueryBudget::unlimited();
        let effects = where_update_effects_over(&active, &base, &parsed, None, &budget)
            .unwrap()
            .unwrap();
        let mut replay = base.fork();
        apply_effects(&mut replay, &effects).unwrap();
        check_templates(&base, &replay, true);
    }
}

#[test]
fn bnode_scope_matches_full_fork_after_replay() {
    let base = dataset("", "<urn:other>");
    let parsed = parse_update_rec2013(
        "DELETE WHERE { ?s <urn:src> <urn:v> } ;
         INSERT { ?n <urn:new> <urn:v> } WHERE { BIND(BNODE() AS ?n) }",
    )
    .unwrap();
    let scope = update_graph_scope(&parsed);
    let chosen = scope
        .as_ref()
        .map_or_else(|| base.fork(), |names| base.fork_scoped(names));
    for mut working in [base.fork(), chosen] {
        let effects = update_in_place_algebra_capturing(
            &mut working,
            &parsed,
            None,
            None,
            &QueryBudget::unlimited(),
        )
        .unwrap();
        let mut replay = base.fork();
        apply_effects(&mut replay, &effects).unwrap();
        assert!(!ask(&replay, "ASK { ?s <urn:src> <urn:v> }").unwrap());
        assert!(ask(&replay, "ASK { ?n <urn:new> <urn:v> }").unwrap());
        assert!(ask(
            &replay,
            "ASK { GRAPH <urn:other> { ?s <urn:existing> ?v } }"
        )
        .unwrap());
        assert!(!ask(
            &replay,
            "ASK { ?n <urn:new> <urn:v> . GRAPH <urn:other> { ?n <urn:existing> ?v } }"
        )
        .unwrap());
    }
    assert_eq!(scope, None);
}

#[test]
fn nested_bnode_expressions_require_full_forks() {
    for call in ["BNODE()", "BNODE('x')"] {
        let text = format!(
            "INSERT {{ <urn:s> <urn:p> 1 }} WHERE {{
                FILTER EXISTS {{ BIND(IF(true, {call}, 0) AS ?n) }}
            }}"
        );
        assert_eq!(
            update_graph_scope(&parse_update_rec2013(&text).unwrap()),
            None
        );
    }
}
