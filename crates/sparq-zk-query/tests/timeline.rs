//! Dates outside the 64-bit timeline, malformed zones and `dateTimeStamp`.
//! A valid value without an instant refuses every use that needs one. The
//! engine reads such a value as malformed.
#[path = "support/fixture.rs"]
mod fixture_support;

use fixture_support::{assert_engine, assert_engine_sequence, dataset, FixtureEncoder};
use sparq_zk_query::{
    answer::Answer,
    capacity::Bounds,
    interp::{evaluate_with_vocabulary, ResultValue},
    lower::lower,
    Error,
};

const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 8,
};
const FAR: [(&str, &str, &str); 3] = [
    ("date", "999999999999-01-01", "2024-01-01"),
    (
        "dateTime",
        "-999999999999999-01-01T00:00:00",
        "2024-01-01T00:00:00",
    ),
    (
        "dateTimeStamp",
        "292277026596-12-04T15:30:08Z",
        "2024-01-01T00:00:00Z",
    ),
];

fn typed(value: &str, datatype: &str) -> String {
    format!("\"{value}\"^^<http://www.w3.org/2001/XMLSchema#{datatype}>")
}

fn run(query: &str, rdf: &str) -> Result<(ResultValue, Answer), Error> {
    let plan = lower(query, BOUNDS)?;
    let (cells, vocabulary) = dataset(rdf);
    let trace = evaluate_with_vocabulary(&plan, &cells, &FixtureEncoder, vocabulary.clone())?;
    let answer = Answer::release(&trace.result, &plan, &vocabulary, &FixtureEncoder)?;
    Ok((trace.result, answer))
}

fn refused(query: &str, rdf: &str) {
    let result = run(query, rdf);
    assert!(
        matches!(&result, Err(Error::Capacity(_))),
        "{query}\n{rdf}\n{result:?}"
    );
}

#[test]
fn a_far_value_is_refused_wherever_its_instant_matters() {
    for (datatype, far, near) in FAR {
        let (far, near) = (typed(far, datatype), typed(near, datatype));
        let rdf = format!(
            "<urn:a> <urn:p> {far} .\n<urn:b> <urn:p> {near} .\n<urn:a> <urn:q> {near} .\n"
        );
        for test in [
            "?x < {n}",
            "{n} >= ?x",
            "?x = {n}",
            "?x != {n}",
            "?x IN (1, {n})",
            "?x NOT IN ({n})",
        ] {
            let test = test.replace("{n}", &near);
            for body in [
                format!("?s <urn:p> ?x FILTER({test})"),
                format!("?s <urn:p> ?x BIND(({test}) AS ?r)"),
                format!("?s <urn:p> ?x FILTER EXISTS {{ ?s <urn:q> ?y FILTER({test}) }}"),
                format!("?s <urn:p> ?x OPTIONAL {{ ?s <urn:q> ?y FILTER({test}) }}"),
                format!("VALUES ?x {{ {far} }} ?s <urn:q> ?y FILTER({test})"),
                format!(
                    "?s <urn:q> ?y BIND({} AS ?r)",
                    format!("({test})").replace("?x", &far)
                ),
            ] {
                refused(&format!("SELECT * {{ {body} }}"), &rdf);
            }
        }
        for query in [
            format!("SELECT ?s {{ ?s <urn:p> ?x FILTER(?x > {far}) }}"),
            "SELECT ?s { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER(?x > ?y) }".into(),
            "SELECT ?x { ?s <urn:p> ?x } ORDER BY ?x".into(),
            "SELECT ?s { ?s <urn:p> ?x } ORDER BY DESC(?x) LIMIT 1".into(),
            "SELECT (MIN(?x) AS ?m) { ?s <urn:p> ?x }".into(),
            "SELECT ?s (MAX(?x) AS ?m) { ?s <urn:p> ?x } GROUP BY ?s".into(),
            format!("SELECT (MAX(?x) AS ?m) {{ VALUES ?x {{ {far} {near} }} }}"),
        ] {
            refused(&query, &rdf);
        }
        if datatype == "dateTime" {
            for f in [
                "YEAR", "MONTH", "DAY", "HOURS", "MINUTES", "SECONDS", "TZ", "TIMEZONE",
            ] {
                refused(
                    &format!("SELECT ?s ({f}(?x) AS ?r) {{ ?s <urn:p> ?x }}"),
                    &rdf,
                );
                refused(&format!("SELECT ({f}({far}) AS ?r) {{ }}"), &rdf);
            }
        }
    }
    let rdf = "<urn:a> <urn:p> \" 999999999999-01-01T00:00:00 \" .";
    let cast = "<http://www.w3.org/2001/XMLSchema#dateTime>";
    refused(
        &format!("SELECT ({cast}(?x) AS ?r) {{ ?s <urn:p> ?x }}"),
        rdf,
    );
    refused(
        &format!("SELECT ({cast}(\"999999999999-01-01T00:00:00\") AS ?r) {{ }}"),
        rdf,
    );
}

#[test]
fn a_far_value_answers_every_question_that_needs_no_instant() {
    for (datatype, far, _) in FAR {
        let far = typed(far, datatype);
        let other = if datatype == "date" {
            typed("2024-01-01T00:00:00", "dateTime")
        } else {
            typed("2024-01-01", "date")
        };
        let rdf = format!("<urn:a> <urn:p> {far} .\n<urn:a> <urn:q> \"b\"@en .\n");
        for (test, expected) in [
            (format!("?x = {far}"), Some(true)),
            (format!("?x IN ({far}, 1)"), Some(true)),
            (format!("?x = {other}"), Some(false)),
            (format!("?x < {other}"), None),
            ("?x = \"a\"@en".into(), Some(false)),
            ("?x = ?y".into(), Some(false)),
            ("?x = \"a\"".into(), Some(false)),
            ("?x = \"a\\uFFFE\"".into(), None),
            ("?x > 1".into(), None),
            (format!("?x = {}", typed("2024-13-01", "date")), None),
            ("isLiteral(?x)".into(), Some(true)),
        ] {
            let check = match expected {
                Some(true) => "?r",
                Some(false) => "!?r",
                None => "!BOUND(?r)",
            };
            for query in [
                format!("ASK {{ ?s <urn:p> ?x . ?s <urn:q> ?y BIND(({test}) AS ?r) FILTER({check}) }}"),
                format!("ASK {{ ?s <urn:q> ?y VALUES ?x {{ {far} }} BIND(({test}) AS ?r) FILTER({check}) }}"),
            ] {
                let (result, _) = run(&query, &rdf).unwrap_or_else(|e| panic!("{query}: {e}"));
                assert_eq!(result, ResultValue::Ask(true), "{query}");
            }
        }
        for query in [
            "SELECT DISTINCT ?x { ?s <urn:p> ?x }",
            "SELECT ?x { ?s <urn:p> ?x } ORDER BY ABS(?x)",
            "SELECT (STR(?x) AS ?r) (DATATYPE(?x) AS ?d) { ?s <urn:p> ?x }",
            "SELECT ?x (COUNT(*) AS ?n) { ?s <urn:p> ?x } GROUP BY ?x",
        ] {
            let (result, _) = run(query, &rdf).unwrap_or_else(|e| panic!("{query}: {e}"));
            assert_engine(query, &rdf, &result);
        }
    }
}

/// Every reading of one instant, in both datatypes, and malformed forms.
fn stamps() -> Vec<String> {
    let mut terms = vec![];
    for value in [
        "2024-01-01T00:00:00Z",
        "2024-01-01T00:00:00",
        "2024-01-01T01:00:00+01:00",
        "2023-12-31T23:59:59.9999Z",
        "2024-01-01T00:00:00.0001Z",
        "2023-12-31T24:00:00Z",
        "2024-01-01T00:00:00Z05:30",
        "now",
    ] {
        terms.push(typed(value, "dateTimeStamp"));
        terms.push(typed(value, "dateTime"));
    }
    terms.extend([
        typed("2024-01-01", "date"),
        typed("2024-01-01Z05:30", "date"),
    ]);
    terms.extend(["\"2024\"".into(), typed("3", "integer"), "<urn:x>".into()]);
    terms
}

/// Whether the engine gives both terms one position.
fn tied(a: &str, b: &str) -> bool {
    let first = |a, b| {
        let rdf = format!("<urn:a> <urn:p> {a} .\n<urn:b> <urn:p> {b} .\n");
        let graph = sparq_core::Graph::load_str(&rdf, "ntriples").unwrap();
        let query = "SELECT ?s { ?s <urn:p> ?x } ORDER BY ?x ?s";
        sparq_engine::query(&graph, query).unwrap().rows.remove(0)
    };
    first(a, b) == first(b, a)
}

#[test]
fn stamps_and_malformed_zones_order_like_the_engine() {
    let every = stamps();
    for a in &every {
        for b in &every {
            let rdf = format!("<urn:a> <urn:p> {a} .\n<urn:b> <urn:p> {b} .\n");
            for query in [
                "SELECT ?s ?x { ?s <urn:p> ?x } ORDER BY ?x ?s",
                "SELECT ?s ?x { ?s <urn:p> ?x } ORDER BY DESC(?x) ?s LIMIT 1",
                "SELECT (MIN(?x) AS ?a) (MAX(?x) AS ?b) { ?s <urn:p> ?x }",
            ] {
                // Either of two equal members is a minimum and a maximum.
                if query.contains("MIN") && a != b && tied(a, b) {
                    continue;
                }
                let (_, answer) =
                    run(query, &rdf).unwrap_or_else(|e| panic!("{query}: {e}\n{rdf}"));
                assert_engine_sequence(query, &rdf, &answer);
            }
        }
    }
}

#[test]
fn a_malformed_zone_is_ill_typed_in_every_position() {
    let bad = [
        typed("2024-01-01T00:00:00Z05:30", "dateTime"),
        typed("2024-01-01Z05:30", "date"),
    ];
    let every = stamps();
    for bad in &bad {
        for value in &every {
            let rdf = format!("<urn:a> <urn:p> {value} .\n<urn:a> <urn:q> <urn:o> .\n");
            for op in ["=", "!=", "<", ">="] {
                for query in [
                    format!("SELECT ?s {{ ?s <urn:p> ?x FILTER(?x {op} {bad}) }}"),
                    format!("SELECT ?s ({bad} {op} ?x AS ?r) {{ ?s <urn:p> ?x }}"),
                    format!("SELECT ?s {{ ?s <urn:p> ?x FILTER NOT EXISTS {{ ?s <urn:q> ?o FILTER(?x {op} {bad}) }} }}"),
                    format!("SELECT ?s ?r {{ ?s <urn:p> ?z VALUES ?x {{ {bad} }} BIND(?x {op} {value} AS ?r) }}"),
                    format!("SELECT ?s ?o {{ ?s <urn:p> ?x OPTIONAL {{ ?s <urn:q> ?o FILTER(?x {op} {bad}) }} }}"),
                    format!("SELECT ?s (YEAR({bad}) AS ?r) {{ ?s <urn:p> ?x }}"),
                ] {
                    let (result, _) = run(&query, &rdf).unwrap_or_else(|e| panic!("{query}: {e}\n{rdf}"));
                    assert_engine(&query, &rdf, &result);
                }
            }
        }
    }
}
