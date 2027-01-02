//! A comparison is refused before any data is read, or agrees with the
//! specification on every value it can meet, including those without a
//! comparison key. The engine evaluates the rest of each query.
#[path = "support/fixture.rs"]
mod fixture_support;
#[path = "support/operators.rs"]
mod operators;

use fixture_support::{assert_engine, dataset, iri, FixtureEncoder};
use sparq_zk_query::{
    capacity::Bounds,
    codegen::generate_suite_fixture,
    credential::assemble_dataset,
    interp::{evaluate_dataset, evaluate_with_vocabulary, EncodeTerm},
    lower::lower,
    plan::Plan,
    Error,
};
use std::panic::{catch_unwind, AssertUnwindSafe};

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 16,
    rows_per_table: 8,
};

fn typed(value: &str, datatype: &str) -> String {
    format!("\"{value}\"^^<{XSD}{datatype}>")
}

/// One or more members of every family the comparison key distinguishes.
fn terms() -> Vec<String> {
    vec![
        typed("2024-01-01T00:00:00Z", "dateTimeStamp"),
        typed("2024-01-01T01:00:00+01:00", "dateTimeStamp"),
        typed("2024-01-01T00:00:00", "dateTimeStamp"),
        typed("2024-01-01T00:00:00Z", "dateTime"),
        typed("2024-01-01T00:00:00", "dateTime"),
        typed("2024-01-01T00:00:00.0001Z", "dateTime"),
        typed("bad", "dateTime"),
        typed("2024-01-01", "date"),
        typed("123456-01-01", "date"),
        typed("292277026595-01-01", "date"),
        typed("bad", "date"),
        typed("1", "integer"),
        typed("1", "int"),
        typed("1.0000000000000000001", "decimal"),
        typed("1.00000000000000000010", "decimal"),
        typed("1", "double"),
        typed("1", "float"),
        typed("NaN", "double"),
        typed("bad", "integer"),
        typed("true", "boolean"),
        typed("bad", "boolean"),
        "\"abc\"".into(),
        "\"a\\uFFFEb\"".into(),
        "\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"".into(),
        "\"abc\"@en".into(),
        "\"abd\"@en".into(),
        "\"\"@en".into(),
        typed("10:00:00", "time"),
        typed("11:00:00", "time"),
        "\"x\"^^<urn:dt>".into(),
        "\"y\"^^<urn:dt>".into(),
        "<urn:i>".into(),
    ]
}

/// Constants that select a different lowering path from one another.
fn constants() -> Vec<String> {
    let every = terms();
    [0, 2, 3, 5, 7, 8, 9, 11, 13, 15, 19, 21, 22, 24, 27, 29, 31]
        .map(|i| every[i].clone())
        .into()
}

fn graph(objects: &[String]) -> String {
    let row = |(i, term): (usize, &String)| {
        format!("<urn:s{i}> <urn:p> {term} .\n<urn:s{i}> <urn:q> <urn:o{i}> .\n")
    };
    objects.iter().enumerate().map(row).collect()
}

// Outside a read site, a value without a comparison key has no truth value.
fn refused(e: Error, query: &str, rdf: &str) -> Result<(), String> {
    let wide = [
        "1.0000000000000000001",
        "123456-01-01",
        "292277026595",
        ".0001Z",
    ];
    let opaque = |text: &str| wide.iter().any(|w| text.contains(w));
    if e.to_string().contains("effective boolean value") && (opaque(rdf) || opaque(query)) {
        return Ok(());
    }
    Err(format!("evaluation: {e}"))
}

fn plain(query: &str, plan: &Plan, rdf: &str) -> Result<(), String> {
    let (cells, vocabulary) = dataset(rdf);
    let trace = match evaluate_with_vocabulary(plan, &cells, &FixtureEncoder, vocabulary) {
        Ok(trace) => trace,
        Err(e) => return refused(e, query, rdf),
    };
    let same = || assert_engine(query, rdf, &trace.result);
    catch_unwind(AssertUnwindSafe(same)).map_err(|_| "answer".into())
}

/// One credential is one named graph, which holds exactly the triples of the
/// default graph, so the engine needs no graph name.
fn named_graph(query: &str, plan: &Plan, rdf: &str) -> Result<(), String> {
    let (cells, vocabulary) = dataset(rdf);
    let issuer = FixtureEncoder.encode(&iri("urn:issuer")).unwrap();
    let data = assemble_dataset(&cells, &[issuer], [7; 32])
        .unwrap()
        .with_vocabulary(vocabulary);
    let trace =
        evaluate_dataset(plan, &data, &FixtureEncoder).map_err(|e| format!("evaluation: {e}"))?;
    let query = query.replace("GRAPH ?g ", "");
    let same = || assert_engine(&query, rdf, &trace.result);
    catch_unwind(AssertUnwindSafe(same)).map_err(|_| "answer".into())
}

/// `{c}` stands for the public constant. The check gets the query of the
/// engine.
fn sweep(shapes: &[&str], check: fn(&str, &Plan, &str) -> Result<(), String>) {
    let mut failures = vec![];
    let mut accepted = std::collections::BTreeSet::new();
    let every = terms();
    let data: Vec<_> = every.chunks(8).map(|terms| (graph(terms), terms)).collect();
    for shape in shapes {
        for constant in constants() {
            let written = shape.replace("{c}", &constant);
            let query = operators::split(&written, &[]).0;
            let plan = match lower(&query, BOUNDS) {
                Ok(plan) => plan,
                Err(Error::Unsupported(_) | Error::Capacity(_)) => continue,
                Err(e) => panic!("{query}: {e}"),
            };
            accepted.insert(*shape);
            if let Err(e) = generate_suite_fixture(&plan) {
                failures.push(format!("generation: {e}: {query}"));
                continue;
            }
            for (rdf, terms) in &data {
                let row = |(i, x): (usize, &'_ String)| {
                    let values = ["x", "y", "z"].map(|v| (v, x.clone()));
                    let constant = ("v", constant.clone());
                    let values: Vec<_> = values.into_iter().chain([constant]).collect();
                    (format!("<urn:s{i}>"), values)
                };
                let rows: Vec<_> = terms.iter().enumerate().map(row).collect();
                let expected = operators::split(&written, &rows).1;
                if let Err(e) = check(&expected, &plan, rdf) {
                    failures.push(format!("{e}: {query}\n{rdf}"));
                }
            }
        }
    }
    for shape in shapes {
        if !accepted.contains(shape) {
            failures.push(format!("never accepted: {shape}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures\n{}",
        failures.len(),
        failures[..failures.len().min(40)].join("\n")
    );
}

macro_rules! sweeps {
    ($($name:ident with $check:ident: [$($shape:expr),+ $(,)?];)+) => {
        $(#[test] fn $name() { sweep(&[$($shape),+], $check); })+
    };
}

sweeps! {
    filters with plain: [
        "SELECT ?s { ?s <urn:p> ?x FILTER(⟦?x = {c}⟧) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(!(⟦{c} = ?x⟧)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(!(⟦?x IN ({c}, 1e0)⟧)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(⟦?x < {c}⟧ || !(⟦?x = {c}⟧)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(!(⟦{c} >= ?x⟧)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(IF(⟦?x = {c}⟧, false, ⟦?x != {c}⟧)) }",
    ];
    term_functions with plain: [
        "SELECT ?s { ?s <urn:p> ?x FILTER(sameTerm(⟦?x = {c}⟧, false)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(sameTerm(⟦IF(true, ?x, ?x) IN ({c}) ≡ ?x IN ({c})⟧, true)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(!sameTerm(COALESCE(⟦?x IN ({c}, 1)⟧, 1), 1)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(isLiteral(⟦{c} = ?x⟧)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(sameTerm(IF(⟦?x⟧, 1, 2), 1)) }",
    ];
    bindings with plain: [
        "SELECT ?s ?e { ?s <urn:p> ?x BIND(⟦?x = {c}⟧ AS ?e) }",
        "SELECT ?s ?e { ?s <urn:p> ?x BIND(COALESCE(!(⟦?x IN ({c}, <urn:i>)⟧), 7) AS ?e) }",
        "SELECT ?s ?e { ?s <urn:p> ?x BIND(sameTerm(⟦?x = {c}⟧, true) AS ?e) }",
        "SELECT ?s (IF(⟦?x = {c}⟧, 1, 2) AS ?e) { ?s <urn:p> ?x }",
        "SELECT ?s (⟦?x < {c}⟧ AS ?e) { ?s <urn:p> ?x }",
    ];
    correlated with plain: [
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { ?s <urn:q> ?o FILTER(!(⟦?x = {c}⟧)) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER NOT EXISTS { ?s <urn:q> ?o FILTER(!(⟦{c} = ?x⟧)) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { ?s <urn:q> ?o FILTER(!(⟦?x IN ({c}, \"def\"@en)⟧)) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { VALUES ?v { 1 } FILTER(⟦?x <= {c}⟧) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { VALUES ?v { {c} } FILTER(!(⟦?x = ?v⟧)) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { VALUES ?v { 1 } FILTER(sameTerm(⟦?x = {c}⟧, false)) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { VALUES ?v { 1 } BIND(⟦?x = {c}⟧ AS ?e) FILTER(BOUND(?e)) } }",
    ];
    effective_booleans with plain: [
        "SELECT ?s { ?s <urn:p> ?x FILTER(⟦?x⟧) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(!⟦?x⟧) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { VALUES ?v { 1 } FILTER(⟦?x⟧) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { VALUES ?v { 1 } FILTER(!⟦IF(true, ?x, {c}) ≡ ?x⟧) } }",
        "SELECT ?s ?v { ?s <urn:p> ?x OPTIONAL { VALUES ?v { {c} } FILTER(⟦?x⟧ || ⟦?v⟧) } }",
        "SELECT ?s ?v { ?s <urn:p> ?x OPTIONAL { VALUES ?v { {c} } FILTER(⟦?v⟧) } }",
    ];
    optional_and_minus with plain: [
        "SELECT ?s ?o { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?o FILTER(!(⟦?x = {c}⟧)) } }",
        "SELECT ?s ?o { ?s <urn:q> ?o OPTIONAL { ?s <urn:p> ?x FILTER(!(⟦?x IN ({c}, 3)⟧)) } }",
        "SELECT ?s ?x { ?s <urn:q> ?o OPTIONAL { ?s <urn:p> ?x FILTER(sameTerm(⟦{c} = ?x⟧, false)) } }",
        "SELECT ?s ?v { ?s <urn:p> ?x OPTIONAL { VALUES ?v { {c} } FILTER(!(⟦?x = ?v⟧)) } }",
        "SELECT ?s { ?s <urn:p> ?x MINUS { ?s <urn:p> ?y FILTER(!(⟦?y = {c}⟧)) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { ?s <urn:q> ?o OPTIONAL { ?s <urn:p> ?z FILTER(!(⟦?z = {c}⟧)) } FILTER(BOUND(?z)) } }",
    ];
    named_graphs with named_graph: [
        "SELECT ?s { GRAPH ?g { ?s <urn:p> ?x } FILTER(!(⟦?x = {c}⟧)) }",
        "SELECT ?s { GRAPH ?g { ?s <urn:p> ?x FILTER(sameTerm(⟦{c} = ?x⟧, false)) } }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { GRAPH ?g { ?s <urn:q> ?o FILTER(!(⟦?x = {c}⟧)) } } }",
        "SELECT ?s { GRAPH ?g { ?s <urn:p> ?x FILTER NOT EXISTS { ?s <urn:q> ?o FILTER(!(⟦?x IN ({c}, 1e0)⟧)) } } }",
        "SELECT ?s ?o { GRAPH ?g { ?s <urn:q> ?o OPTIONAL { ?s <urn:p> ?x FILTER(!(⟦{c} = ?x⟧)) } } }",
    ];
    public_values with plain: [
        "SELECT (COALESCE(⟦?x = ?x ≡ {c} = {c}⟧, false) AS ?e) { VALUES ?x { {c} } }",
        "SELECT (COALESCE(⟦?x = ?y ≡ {c} = \"2024-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp>⟧, 7) AS ?e) { VALUES (?x ?y) { ({c} \"2024-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp>) } }",
        "SELECT (COALESCE(⟦?x = ?y ≡ {c} = 1e0⟧, 7) AS ?e) { VALUES (?x ?y) { ({c} 1e0) } }",
        "SELECT (COALESCE(⟦?x = ?y ≡ {c} = \"abc\"@en⟧, 7) AS ?e) { VALUES (?x ?y) { ({c} \"abc\"@en) } }",
        "SELECT ?x { VALUES ?x { {c} } FILTER(!(⟦?x = \"2024-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp> ≡ {c} = \"2024-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTimeStamp>⟧)) }",
        "SELECT ?x { VALUES ?x { {c} } FILTER(sameTerm(⟦?x IN (\"abc\"@en, 1e0) ≡ {c} IN (\"abc\"@en, 1e0)⟧, false)) }",
        "SELECT ?s ?v { ?s <urn:p> ?x VALUES ?v { {c} } FILTER(!(⟦?x = ?v⟧)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER(⟦{c} = {c}⟧ && !(⟦{c} = 1⟧)) }",
        "SELECT ?s { ?s <urn:p> ?x FILTER EXISTS { VALUES ?v { 1 } FILTER(⟦{c} = {c}⟧) } }",
    ];
    groups_and_order with plain: [
        "SELECT ?s ?x (COUNT(*) AS ?n) { ?s <urn:p> ?x } GROUP BY ?s ?x HAVING(!(⟦?x = {c}⟧))",
        "SELECT ?s (COUNT(*) AS ?n) { ?s <urn:p> ?x } GROUP BY ?s HAVING(!(⟦SAMPLE(?x) IN ({c}) ≡ ?x IN ({c})⟧))",
        "SELECT ?s { ?s <urn:p> ?x BIND(⟦?x = {c}⟧ AS ?e) } ORDER BY ?e ?s LIMIT 3",
        "SELECT (SUM(IF(⟦?x = {c}⟧, 1, 10)) AS ?n) { ?s <urn:p> ?x }",
        "SELECT ?s { ?s <urn:p> ?x { SELECT ?s { ?s <urn:p> ?y FILTER(!(⟦?y = {c}⟧)) } } }",
    ];
}

#[test]
fn column_pairs_agree_in_every_position() {
    let every = terms();
    let mut rdf = vec![];
    for (i, left) in every.iter().enumerate() {
        for step in [1, 3, 7, 11, 13] {
            let right = &every[(i + step) % every.len()];
            let row = vec![
                ("x", left.clone()),
                ("y", right.clone()),
                ("z", left.clone()),
            ];
            rdf.push((
                format!("<urn:s> <urn:p> {left} .\n<urn:s> <urn:r> {right} .\n"),
                [("<urn:s>".to_owned(), row)],
            ));
        }
    }
    for body in [
        "FILTER(!⟦?x = ?y⟧)",
        "FILTER(!⟦?x IN (?y, 5)⟧)",
        "FILTER(!⟦?x < ?y⟧)",
        "BIND(COALESCE(⟦?x = ?y⟧, 7) AS ?e)",
        "FILTER EXISTS { ?s <urn:p> ?z FILTER(!⟦?x = ?y⟧) }",
        "OPTIONAL { VALUES ?v { 1 } FILTER(!⟦?y = ?x⟧) }",
    ] {
        let written = format!("SELECT * {{ ?s <urn:p> ?x . ?s <urn:r> ?y {body} }}");
        let query = operators::split(&written, &[]).0;
        let bounds = Bounds {
            quads_per_credential: 2,
            rows_per_table: 2,
            ..BOUNDS
        };
        let plan = lower(&query, bounds).expect(&query);
        generate_suite_fixture(&plan).expect(&query);
        for (rdf, rows) in &rdf {
            let (cells, vocabulary) = dataset(rdf);
            let trace = evaluate_with_vocabulary(&plan, &cells, &FixtureEncoder, vocabulary)
                .unwrap_or_else(|e| panic!("{e}: {query}\n{rdf}"));
            assert_engine(&operators::split(&written, rows).1, rdf, &trace.result);
        }
    }
}

/// Evaluating the condition once per right row keeps the plan independent of
/// the number of left rows.
#[test]
fn right_only_condition_lowers_at_the_largest_table() {
    let query = "SELECT ?s ?y { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?y FILTER(?y = 1) } }";
    let bounds = Bounds {
        credentials: 1,
        quads_per_credential: 64,
        rows_per_table: 64,
    };
    let plan = lower(query, bounds).unwrap();
    generate_suite_fixture(&plan).unwrap();
    let small = lower(query, BOUNDS).unwrap();
    assert_eq!(plan.nodes().len(), small.nodes().len());
    let mut rdf = String::new();
    for i in 0..32 {
        let value = match i % 4 {
            0 => typed("1.0", "decimal"),
            1 => typed("1.0000000000000000001", "decimal"),
            2 => typed("2024-01-01T00:00:00Z", "dateTimeStamp"),
            _ => typed("1", "double"),
        };
        rdf += &format!("<urn:s{i}> <urn:p> <urn:x> .\n<urn:s{i}> <urn:q> {value} .\n");
    }
    let (cells, vocabulary) = dataset(&rdf);
    let trace = evaluate_with_vocabulary(&plan, &cells, &FixtureEncoder, vocabulary).unwrap();
    assert_engine(query, &rdf, &trace.result);
}
