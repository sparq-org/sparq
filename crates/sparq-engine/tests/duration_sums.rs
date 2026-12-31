//! SUM and AVG of durations, as `fn:sum` and `fn:avg` of XPath define them.
#![cfg(feature = "sep-0002")]

use sparq_core::Graph;
use sparq_engine::{QueryBudget, query, query_with_budget};

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";
const ERROR: &str = "-";

/// `P1D^dayTimeDuration` for the first cell of a result, and `-` for an error.
fn first(graph: &Graph, body: &str, budget: &QueryBudget) -> String {
    let result = query_with_budget(graph, &format!("{PREFIXES}{body}"), budget).unwrap_or_else(|e| panic!("{body}: {e}"));
    result.rows[0][0].as_ref().map_or(ERROR.to_owned(), |term| {
        term.to_string().replace("^^<http://www.w3.org/2001/XMLSchema#", "^").replace(['"', '>'], "")
    })
}

/// Checks SUM and AVG of the members, whose datatypes are written as in the results. Each query
/// takes another way through the engine: stored members, computed ones, groups and DISTINCT.
fn check(members: &str, sum: &str, avg: &str) {
    let terms: Vec<String> = members
        .split_whitespace()
        .map(|m| {
            let (value, datatype) = m.split_once('^').unwrap();
            format!("\"{value}\"^^xsd:{datatype}")
        })
        .collect();
    let mut data = String::from("@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n");
    for (i, term) in terms.iter().enumerate() {
        data += &format!(":s{i} :p {term} ; :q {i} ; :g :one .\n");
    }
    let graph = Graph::load_str(&data, "turtle").unwrap();
    let rows = terms.iter().enumerate().map(|(i, t)| format!("({t} {i})")).collect::<Vec<_>>().join(" ");
    for (name, expected) in [("SUM", sum), ("AVG", avg)] {
        for body in [
            format!("SELECT ({name}(?v) AS ?r) {{ ?s :p ?v }}"),
            format!("SELECT ({name}(?v) AS ?r) {{ ?s :p ?v ; :q ?i }}"),
            format!("SELECT ({name}(?v) AS ?r) {{ ?s :p ?v ; :g ?g }} GROUP BY ?g"),
            format!("SELECT ({name}(IF(?i >= 0, ?v, 0)) AS ?r) {{ ?s :p ?v ; :q ?i }}"),
            format!("SELECT ({name}(COALESCE(?v, 0)) AS ?r) {{ ?s :p ?v ; :g ?g }} GROUP BY ?g"),
            format!("SELECT ({name}(?v) AS ?r) {{ VALUES (?v ?i) {{ {rows} }} }}"),
            format!("SELECT ({name}(?v) AS ?r) {{ VALUES (?v ?i) {{ {rows} (UNDEF 9) }} }}"),
            format!("SELECT ({name}(DISTINCT ?v) AS ?r) {{ VALUES (?v ?i) {{ {rows} {rows} }} }}"),
            format!("SELECT (({name}(?v)) AS ?r) {{ VALUES (?v ?i) {{ {rows} }} }} HAVING (COUNT(*) > 0)"),
        ] {
            assert_eq!(first(&graph, &body, &QueryBudget::default()), expected, "{body}");
        }
    }
}

#[test]
fn durations_add_up() {
    check("P1DT2H^dayTimeDuration PT30M^dayTimeDuration", "P1DT2H30M^dayTimeDuration", "PT13H15M^dayTimeDuration");
    check("P1Y^yearMonthDuration P3M^yearMonthDuration P4M^yearMonthDuration", "P1Y7M^yearMonthDuration", "P6M^yearMonthDuration");
    check("PT1.5S^dayTimeDuration -PT2S^dayTimeDuration", "-PT0.5S^dayTimeDuration", "-PT0.25S^dayTimeDuration");
    check("PT1H^dayTimeDuration", "PT1H^dayTimeDuration", "PT1H^dayTimeDuration");
    check("PT1S^dayTimeDuration PT1.0S^dayTimeDuration PT0S^dayTimeDuration", "PT2S^dayTimeDuration", "PT0.666666666666666667S^dayTimeDuration");
    // One sign for months and days, whatever the order.
    check("P1M^duration -P2D^duration P3D^duration", "P1M1D^duration", ERROR);
}

#[test]
fn a_mixture_is_an_error() {
    for members in [
        "PT1H^dayTimeDuration 1^integer",
        "1^integer PT1H^dayTimeDuration",
        "0^integer PT1H^dayTimeDuration",
        "PT1H^dayTimeDuration 1.5^decimal PT1H^dayTimeDuration",
        "PT1H^dayTimeDuration one^string",
        "PT1H^dayTimeDuration 1H^dayTimeDuration",
        "P1M^duration -P2D^duration",
        "2024-05-06^date 2024-05-07^date",
        "PT1H^dayTimeDuration 10:00:00^time",
    ] {
        check(members, ERROR, ERROR);
    }
    // As with `+`, months and days make an xsd:duration.
    check("P1M^yearMonthDuration P1D^dayTimeDuration", "P1M1D^duration", ERROR);
}

#[test]
fn worked_hours_per_person() {
    let data = r#"@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
        :a :who :ann ; :from "2024-03-01T08:00:00Z"^^xsd:dateTime ; :to "2024-03-01T18:30:00+01:00"^^xsd:dateTime .
        :b :who :ann ; :from "2024-03-02T09:00:00Z"^^xsd:dateTime ; :to "2024-03-02T09:59:00Z"^^xsd:dateTime .
        :c :who :bob ; :from "2024-02-29T22:00:00Z"^^xsd:dateTime ; :to "2024-03-01T06:00:00Z"^^xsd:dateTime ."#;
    let graph = Graph::load_str(data, "turtle").unwrap();
    let body = "SELECT ?who (SUM(?to - ?from) AS ?hours) { ?s :who ?who ; :from ?from ; :to ?to }
        GROUP BY ?who HAVING (SUM(?to - ?from) > \"PT8H\"^^xsd:dayTimeDuration) ORDER BY ?hours";
    let result = query(&graph, &format!("{PREFIXES}{body}")).unwrap();
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.rows[0][1].as_ref().unwrap().to_string(), "\"PT10H29M\"^^<http://www.w3.org/2001/XMLSchema#dayTimeDuration>");
}

#[test]
fn members_can_count_their_repetitions() {
    let graph = Graph::load_str("", "turtle").unwrap();
    let hour = "\"PT1H\"^^xsd:dayTimeDuration";
    let body = format!("SELECT (SUM(?v * MULTIPLICITY()) AS ?r) {{ VALUES ?v {{ {hour} {hour} \"PT2H\"^^xsd:dayTimeDuration }} }}");
    assert_eq!(first(&graph, &body, &QueryBudget::default()), "PT4H^dayTimeDuration");
}

#[test]
fn numbers_and_nothing_are_as_before() {
    check("1^integer 2.5^decimal", "3.5^decimal", "1.75^decimal");
    let graph = Graph::load_str("", "turtle").unwrap();
    for name in ["SUM", "AVG"] {
        let body = format!("SELECT ({name}(?v) AS ?r) {{ ?s ?p ?v }}");
        assert_eq!(first(&graph, &body, &QueryBudget::default()), "0^integer", "{body}");
    }
}

#[test]
fn canonical_answers_are_those_of_sparql_1_1() {
    let graph = Graph::load_str("", "turtle").unwrap();
    let budget = QueryBudget { canonical_answers: true, ..QueryBudget::default() };
    for expression in ["?v", "COALESCE(?v, 1)"] {
        let body = format!("SELECT (SUM({expression}) AS ?r) {{ VALUES ?v {{ \"PT1H\"^^xsd:dayTimeDuration }} }}");
        assert_eq!(first(&graph, &body, &budget), ERROR, "{body}");
    }
}
