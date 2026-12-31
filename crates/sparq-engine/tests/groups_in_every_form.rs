//! `GROUP BY`, `HAVING` and aggregates in `ASK`, `CONSTRUCT` and `DESCRIBE`: each answer equals
//! that of the same groups in a subquery, and the values that a reader counts by hand.

#![allow(clippy::tests_outside_test_module)]

use sparq_core::Graph;
use sparq_engine::{construct, describe, query, query_json, PreparedQuery};

/// `:a` has three values with the sum 6, `:b` two with the sum 9, `:c` one with the sum 1.
const DATA: &str = "@prefix : <http://e/> .
    :a :p 1, 2, 3 . :b :p 4, 5 . :c :p 1 .";

fn graph() -> Graph {
    Graph::load_str(DATA, "turtle").unwrap()
}

fn with_prefix(text: &str) -> String {
    format!("PREFIX : <http://e/> {text}")
}

#[test]
fn ask() {
    let graph = graph();
    for (text, expected) in [
        ("ASK { ?s :p ?o } HAVING (COUNT(*) = 6)", true),
        ("ASK { ?s :p ?o } HAVING (COUNT(*) > 6)", false),
        ("ASK { ?s :p ?o } HAVING (COUNT(DISTINCT ?s) = 3)", true),
        ("ASK { ?s :p ?o } GROUP BY ?s HAVING (SUM(?o) = 9)", true),
        ("ASK { ?s :p ?o } GROUP BY ?s HAVING (SUM(?o) = 7)", false),
        (
            "ASK { ?s :p ?o } GROUP BY ?s HAVING (COUNT(*) = 2 && MIN(?o) = 4)",
            true,
        ),
        (
            "ASK { ?s :p ?o } GROUP BY ?s HAVING (COUNT(*) = 2 && MIN(?o) = 5)",
            false,
        ),
        ("ASK { ?s :p ?o } GROUP BY ?s OFFSET 2", true),
        ("ASK { ?s :p ?o } GROUP BY ?s OFFSET 3", false),
        // Without GROUP BY there is always one group, also of nothing.
        ("ASK { ?s :q ?o } HAVING (COUNT(*) = 0)", true),
        ("ASK { ?s :q ?o } GROUP BY ?s", false),
        ("ASK { ?s :q ?o } ORDER BY COUNT(*)", true),
        (
            "ASK { ?s :p ?o } GROUP BY ?s HAVING (COUNT(*) = 1) VALUES ?s { :c }",
            true,
        ),
        (
            "ASK { ?s :p ?o } GROUP BY ?s HAVING (COUNT(*) = 1) VALUES ?s { :a }",
            false,
        ),
    ] {
        let text = with_prefix(text);
        assert_eq!(sparq_engine::ask(&graph, &text), Ok(expected), "{text}");
        assert_eq!(
            query(&graph, &text).unwrap().rows.is_empty(),
            !expected,
            "{text}"
        );
        assert!(
            query_json(&graph, &text)
                .unwrap()
                .contains(&expected.to_string()),
            "{text}"
        );
        let printed = PreparedQuery::parse(&text).unwrap().query().to_string();
        assert_eq!(
            sparq_engine::ask(&graph, &printed),
            Ok(expected),
            "{printed}"
        );
    }
}

fn subjects(triples: &[oxrdf::Triple]) -> Vec<String> {
    let mut all: Vec<_> = triples.iter().map(|t| t.subject.to_string()).collect();
    all.sort_unstable();
    all.dedup();
    all
}

#[test]
fn construct_and_describe() {
    let graph = graph();
    let (a, b, c) = ("<http://e/a>", "<http://e/b>", "<http://e/c>");
    for (modifiers, expected) in [
        ("GROUP BY ?s", &[a, b, c][..]),
        ("GROUP BY ?s HAVING (COUNT(*) > 1)", &[a, b]),
        ("GROUP BY ?s HAVING (SUM(?o) < 7) (COUNT(?o) < 3)", &[c]),
        ("GROUP BY ?s ORDER BY DESC(SUM(?o)) LIMIT 1", &[b]),
        ("GROUP BY ?s ORDER BY COUNT(*) OFFSET 1", &[a, b]),
        (
            "GROUP BY ?s HAVING (COUNT(*) > 1) VALUES ?s { :b :c }",
            &[b],
        ),
        ("GROUP BY ?s HAVING (COUNT(*) > 3)", &[]),
    ] {
        let text = with_prefix(&format!(
            "CONSTRUCT {{ ?s :in :g }} {{ ?s :p ?o }} {modifiers}"
        ));
        assert_eq!(
            subjects(&construct(&graph, &text).unwrap()),
            expected,
            "{text}"
        );
        for target in ["*", "?s"] {
            let text = with_prefix(&format!("DESCRIBE {target} {{ ?s :p ?o }} {modifiers}"));
            assert_eq!(
                subjects(&describe(&graph, &text).unwrap()),
                expected,
                "{text}"
            );
        }
    }
    // The short form constructs its own pattern. `?o` has no value in a group.
    let text = with_prefix("CONSTRUCT WHERE { ?s :p ?o } GROUP BY ?s");
    assert!(construct(&graph, &text).unwrap().is_empty());
    let text = with_prefix("CONSTRUCT WHERE { ?s :p ?o } GROUP BY ?s ?o HAVING (?o > 3)");
    assert_eq!(construct(&graph, &text).unwrap().len(), 2);
    // An aggregate that is an IRI is no variable of the query.
    let text = with_prefix("DESCRIBE * { ?s :p ?o } HAVING (MIN(?s) = :a)");
    assert!(describe(&graph, &text).unwrap().is_empty());
}

#[test]
fn an_aggregate_in_a_filter_is_an_error() {
    let graph = graph();
    for text in [
        "SELECT (COUNT(*) AS ?n) { ?s :p ?o FILTER(COUNT(*) > 1) }",
        "SELECT ?s { ?s :p ?o FILTER(SUM(?o) > 1) } GROUP BY ?s",
        "SELECT ?s { ?s :p ?o BIND(SUM(?o) AS ?n) } GROUP BY ?s",
    ] {
        let error = query(&graph, &with_prefix(text)).unwrap_err();
        assert!(error.contains("HAVING"), "{text}: {error}");
    }
}

#[test]
fn a_variable_selected_twice_is_one_column() {
    let result = query(&graph(), &with_prefix("SELECT ?s ?o ?s { ?s :p ?o }")).unwrap();
    let names: Vec<_> = result.vars.iter().map(ToString::to_string).collect();
    assert_eq!(names, ["?s", "?o"]);
    assert!(result.rows.iter().all(|row| row.len() == 2));
    assert_eq!(result.rows.len(), 6);
}
