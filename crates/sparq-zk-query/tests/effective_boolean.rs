//! The effective boolean value of a private term in every condition. The
//! engine evaluates the rest of each query.
#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "support/operators.rs"]
mod operators;

use fixture_support::{assert_engine, dataset, FixtureEncoder};
use sparq_zk_query::{
    capacity::Bounds, codegen::generate_suite_fixture, interp::evaluate_with_vocabulary,
    lower::lower,
};
use std::panic::{catch_unwind, AssertUnwindSafe};

const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 8,
};

fn typed(value: &str, datatype: &str) -> String {
    format!("\"{value}\"^^<http://www.w3.org/2001/XMLSchema#{datatype}>")
}

fn terms() -> Vec<String> {
    let mut terms: Vec<String> = [
        "\"a\"@en",
        "\"\"@en",
        "\"\"",
        "\"a\"",
        "\"\\uFFFF\"",
        "\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\\u0000\"",
        "\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"",
        "\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"@en",
        "<urn:i>",
        "\"x\"^^<urn:datatype>",
    ]
    .map(String::from)
    .into();
    let zeros = "0".repeat(60);
    for (value, datatype) in [
        ("0.0000000000000000001", "decimal"),
        (&*format!("-0.{zeros}1"), "decimal"),
        (&*format!("-0.{zeros}"), "decimal"),
        (&*format!("1{zeros}"), "integer"),
        (&*format!("+{zeros}"), "integer"),
        ("0", "integer"),
        ("3", "byte"),
        ("300", "byte"),
        ("bad", "integer"),
        ("bad", "decimal"),
        ("1E-400", "double"),
        ("-0.0", "double"),
        ("4.9E-324", "double"),
        ("NaN", "double"),
        ("INF", "float"),
        ("1E-50", "float"),
        ("true", "boolean"),
        ("0", "boolean"),
        ("bad", "boolean"),
        ("2024-01-01", "date"),
        ("999999999999-01-01T00:00:00", "dateTime"),
        ("10:00:00", "time"),
    ] {
        terms.push(typed(value, datatype));
    }
    terms
}

/// A valid number or dateTime without a comparison key.
fn opaque(rdf: &str) -> bool {
    let zeros = "0".repeat(60);
    let (small, large) = (format!("-0.{zeros}1\""), format!("\"1{zeros}\""));
    ["0.0000000000000000001", &small, &large, "999999999999-"]
        .iter()
        .any(|text| rdf.contains(text))
}

fn direct(query: &str) -> bool {
    query == "SELECT ?s { ?s <urn:p> ?x FILTER(⟦?x⟧) }"
}

#[test]
fn every_condition_reads_any_private_term() {
    let terms = terms();
    let mut graphs = vec![];
    for step in [1, 5, 11] {
        for start in (0..terms.len()).step_by(4) {
            let pair = |i: usize| [i, i + step].map(|i| terms[i % terms.len()].clone());
            let row = |i: usize| {
                let [x, y] = pair(i);
                format!("<urn:s{i}> <urn:p> {x} .\n<urn:s{i}> <urn:q> {y} .\n")
            };
            let values = |i: usize| {
                let [x, y] = pair(i);
                (format!("<urn:s{i}>"), vec![("x", x), ("y", y)])
            };
            let rows = start..start + 4;
            graphs.push((
                rows.clone().map(row).collect::<String>(),
                rows.map(values).collect::<Vec<_>>(),
            ));
        }
    }
    let mut failures = vec![];
    for shape in [
        "SELECT ?s { ?s <urn:p> ?x FILTER({x}) }",
        "SELECT ?s { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER({xy}) }",
        "SELECT ?s ?r { ?s <urn:p> ?x . ?s <urn:q> ?y BIND(({xy}) AS ?r) }",
        "SELECT ?s ?r { ?s <urn:p> ?x . ?s <urn:q> ?y BIND(IF({xy}, 1, 2) AS ?r) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { ?s <urn:q> ?y FILTER({x}) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { ?s <urn:q> ?y FILTER({xy}) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER NOT EXISTS { ?s <urn:q> ?y FILTER({xy}) } }",
        "SELECT ?s ?y { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?y FILTER({x}) } }",
        "SELECT ?s ?y { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?y FILTER({xy}) } }",
        "SELECT ?s { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?y } FILTER({xy}) }",
        "SELECT ?s { ?s <urn:p> ?z OPTIONAL { ?s <urn:p> ?x FILTER(isIRI(?x)) } ?s <urn:q> ?y FILTER({xy}) }",
        "SELECT ?s { { ?s <urn:p> ?x } UNION { ?s <urn:q> ?y } FILTER({xy}) }",
        "SELECT ?s { ?s <urn:p> ?z MINUS { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER({xy}) } }",
        "SELECT ?s ?x (COUNT(*) AS ?n) { ?s <urn:p> ?x } GROUP BY ?s ?x HAVING({x})",
        "SELECT ?s (SAMPLE(?x) AS ?m) { ?s <urn:p> ?x } GROUP BY ?s HAVING(⟦SAMPLE(?x) ≡ ?x⟧)",
        "SELECT ?s { ?s <urn:p> ?x BIND(!({x}) AS ?r) } ORDER BY ?r ?s",
        "SELECT (SUM(IF({x}, 1, 0)) AS ?n) { ?s <urn:p> ?x }",
    ] {
        let conditions: &[&str] = if shape.contains("{xy}") {
            &[
                "⟦?x⟧ && ⟦?y⟧",
                "⟦?x⟧ || ⟦?y⟧",
                "!⟦?x⟧ || !⟦?y⟧",
                "!(⟦?x⟧ && !⟦?y⟧)",
                "⟦?x⟧ && BOUND(?y)",
                "⟦?x = ?y⟧ || ⟦?x⟧",
            ]
        } else {
            &[
                "⟦?x⟧",
                "!⟦?x⟧",
                "!!⟦?x⟧",
                "⟦?x⟧ && true",
                "⟦COALESCE(?x, false) ≡ ?x⟧",
                "IF(⟦?x⟧, false, true)",
            ]
        };
        for condition in conditions {
            let written = shape.replace("{xy}", condition).replace("{x}", condition);
            let query = operators::split(&written, &[]).0;
            let plan = match lower(&query, BOUNDS) {
                Ok(plan) => plan,
                Err(e) => {
                    failures.push(format!("lowering: {e}: {query}"));
                    continue;
                }
            };
            if let Err(e) = generate_suite_fixture(&plan) {
                failures.push(format!("generation: {e}: {query}"));
                continue;
            }
            for (rdf, rows) in &graphs {
                let (cells, vocabulary) = dataset(rdf);
                match evaluate_with_vocabulary(&plan, &cells, &FixtureEncoder, vocabulary) {
                    // Only a filter by the term itself opens it.
                    Err(e) if opaque(rdf) && !direct(&written) => {
                        assert!(e.to_string().contains("effective boolean value"), "{e}");
                    }
                    Err(e) => failures.push(format!("evaluation: {e}: {query}\n{rdf}")),
                    Ok(trace) => {
                        let expected = operators::split(&written, rows).1;
                        let same = || assert_engine(&expected, rdf, &trace.result);
                        if catch_unwind(AssertUnwindSafe(same)).is_err() {
                            failures.push(format!("answer: {query}\n{rdf}"));
                        }
                    }
                }
            }
        }
    }
    let mut heads: Vec<_> = failures.iter().map(|f| f.lines().next().unwrap()).collect();
    heads.dedup();
    assert!(
        failures.is_empty(),
        "{} failures\n{}\n{}",
        failures.len(),
        heads.join("\n"),
        failures[0]
    );
}
