//! Grouping in every form of a query, and the places where an aggregate may stand
//! (SPARQ-PATCHES.md §29).

#![allow(clippy::tests_outside_test_module)]

use spargebra::algebra::GraphPattern;
use spargebra::{Query, SparqlParser};

const FORMS: [&str; 6] = [
    "ASK { ?s ?p ?o }",
    "ASK FROM <urn:g> WHERE { ?s ?p ?o }",
    "CONSTRUCT { ?s <urn:q> ?p } WHERE { ?s ?p ?o }",
    "CONSTRUCT WHERE { ?s ?p ?o }",
    "DESCRIBE * { ?s ?p ?o }",
    "DESCRIBE <urn:a> { ?s ?p ?o }",
];

/// Solution modifiers with the variables that are left after them.
const MODIFIERS: [(&str, &[&str]); 14] = [
    ("GROUP BY ?s", &["s"]),
    ("GROUP BY ?s ?p", &["p", "s"]),
    ("GROUP BY ?p ?s ?p", &["p", "s"]),
    ("GROUP BY (STR(?o) AS ?t)", &["t"]),
    ("HAVING (COUNT(*) > 1)", &[]),
    ("HAVING (COUNT(*) > 1) (SUM(?o) < 9)", &[]),
    ("GROUP BY ?s HAVING (COUNT(DISTINCT ?o) > 1)", &["s"]),
    ("GROUP BY ?s HAVING (BOUND(?s))", &["s"]),
    ("ORDER BY COUNT(*)", &[]),
    ("GROUP BY ?s ORDER BY DESC(MAX(?o)) ?s LIMIT 2", &["s"]),
    (
        "GROUP BY ?s HAVING (MIN(?o) = 1) ORDER BY MIN(?o) OFFSET 1",
        &["s"],
    ),
    ("GROUP BY ?s VALUES ?v { 1 }", &["s", "v"]),
    (
        "GROUP BY ?s HAVING (COUNT(*) > 1) VALUES ?s { <urn:a> }",
        &["s"],
    ),
    ("HAVING (EXISTS { ?s ?p ?o } && COUNT(*) > 1)", &[]),
];

fn parse(text: &str) -> Query {
    let query = SparqlParser::new().parse_query(text);
    assert!(query.is_ok(), "{text}: {query:?}");
    query.unwrap()
}

fn refused(text: &str, message: &str) {
    let query = SparqlParser::new().parse_query(text);
    assert!(query.is_err(), "{text}: {query:?}");
    let error = query.unwrap_err().to_string();
    assert!(error.contains(message), "{text}: {error}");
}

fn projected(query: &Query) -> Vec<&str> {
    let (Query::Ask { pattern, .. }
    | Query::Construct { pattern, .. }
    | Query::Describe { pattern, .. }
    | Query::Select { pattern, .. }) = query;
    let pattern = if let GraphPattern::Slice { inner, .. } = pattern {
        inner
    } else {
        pattern
    };
    let GraphPattern::Project { variables, .. } = pattern else {
        unreachable!("{query}: no projection")
    };
    variables.iter().map(|v| v.as_str()).collect()
}

#[test]
fn every_form_can_group() {
    for form in FORMS {
        for (modifiers, variables) in MODIFIERS {
            let text = format!("{form} {modifiers}");
            let query = parse(&text);
            if !form.contains("DESCRIBE <") {
                assert_eq!(projected(&query), variables, "{text}");
            }
            // The groups are printed as groups, not as a query inside the query.
            let printed = query.to_string();
            assert!(!printed.contains("SELECT"), "{text}: {printed}");
            assert_eq!(parse(&printed).to_string(), printed, "{text}");
        }
    }
}

#[test]
fn aggregates_need_a_group_around_them() {
    let message = "Aggregate functions are only allowed in SELECT, HAVING and ORDER BY";
    for (head, tail) in [
        ("SELECT (COUNT(*) AS ?n)", ""),
        ("SELECT ?s", "GROUP BY ?s HAVING (COUNT(*) > 1)"),
        ("SELECT *", ""),
        ("ASK", ""),
        ("ASK", "GROUP BY ?s"),
        ("CONSTRUCT { }", ""),
        ("DESCRIBE *", ""),
        ("DESCRIBE <urn:a>", ""),
    ] {
        for part in [
            "FILTER(COUNT(*) > 1)",
            "FILTER(!(1 + SUM(?o) > 1))",
            "BIND(MAX(?o) AS ?m)",
            "FILTER EXISTS { ?s ?q ?r FILTER(COUNT(*) > 1) }",
            "OPTIONAL { ?s ?q ?r FILTER(SAMPLE(?r) > 1) }",
            "{ ?s ?q ?r BIND(AVG(?r) AS ?m) } UNION { }",
        ] {
            refused(&format!("{head} {{ ?s ?p ?o {part} }} {tail}"), message);
        }
    }
    for text in [
        "SELECT ?s { ?s ?p ?o } GROUP BY ?s (COUNT(*) AS ?n)",
        "SELECT (1 AS ?one) { ?s ?p ?o } GROUP BY COUNT(*)",
        "ASK { ?s ?p ?o } GROUP BY (SUM(?o))",
        "ASK { ?s ?p ?o } HAVING (EXISTS { ?s ?p ?o FILTER(COUNT(*) > 1) })",
        "SELECT (EXISTS { ?s ?p ?o FILTER(COUNT(*) > 1) } AS ?e) { }",
    ] {
        refused(text, message);
    }
    for text in [
        "INSERT { } WHERE { ?s ?p ?o FILTER(COUNT(*) > 1) }",
        "DELETE { } WHERE { ?s ?p ?o BIND(SUM(?o) AS ?n) }",
    ] {
        let error = SparqlParser::new()
            .parse_update(text)
            .unwrap_err()
            .to_string();
        assert!(error.contains(message), "{text}: {error}");
    }
    // A query inside the pattern has its own groups.
    for text in [
        "ASK { { SELECT ?s { ?s ?p ?o } GROUP BY ?s HAVING (COUNT(*) > 1) } FILTER(BOUND(?s)) }",
        "SELECT (COUNT(*) AS ?n) { ?s ?p ?o FILTER EXISTS { SELECT (MAX(?o) AS ?m) { ?s ?p ?o } } }",
        "ASK { { SELECT (COUNT(*) AS ?n) { ?s ?p ?o } } FILTER(?n > 1) } HAVING (COUNT(*) = 1)",
    ] {
        parse(text);
    }
}

#[test]
fn a_variable_can_be_selected_twice() {
    for (columns, expected) in [
        ("?s ?s", &["s"][..]),
        ("?s ?p ?s ?o ?p", &["s", "p", "o"]),
        ("(1 AS ?n) ?n", &["n"]),
        ("?s (STR(?s) AS ?n) ?s ?n", &["s", "n"]),
    ] {
        let query = parse(&format!("SELECT {columns} {{ ?s ?p ?o }}"));
        assert_eq!(projected(&query), expected, "{columns}");
    }
    for columns in ["?n (1 AS ?n)", "(1 AS ?n) (2 AS ?n)", "?n ?s (1 AS ?n)"] {
        refused(
            &format!("SELECT {columns} {{ ?s ?p ?o }}"),
            "Duplicated variable name",
        );
    }
    refused(
        "SELECT (1 AS ?s) { ?s ?p ?o }",
        "overrides an existing variable",
    );
    refused(
        "SELECT * { ?s ?p ?o } GROUP BY ?s",
        "SELECT * is not authorized",
    );
    refused(
        "SELECT * { ?s ?p ?o } HAVING (COUNT(*) > 1)",
        "SELECT * is not authorized",
    );
}
