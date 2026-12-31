use super::*;
use crate::rewrite::rewrite_query;
use crate::rewrite::test_queries::{parse, text};
use oxrdf::NamedNode;
use spargebra::SparqlParser;

/// The first query becomes the second one.
fn becomes(q: &str, expected: &str) {
    let new = leave_out(&parse(q)).unwrap_or_else(|| panic!("nothing left out: {q}"));
    assert_eq!(text(&new), text(&parse(expected)), "{q}");
    assert_eq!(leave_out(&new), None, "a second time: {q}");
}

fn stays(q: &str) {
    assert_eq!(leave_out(&parse(q)).map(|q| text(&q)), None, "{q}");
}

/// Whether the word is still there afterwards.
fn keeps(q: &str, word: &str) -> bool {
    let q = parse(q);
    text(&leave_out(&q).unwrap_or(q)).contains(word)
}

/// The same for the algebra. The text of a query has no aggregate that nothing reads.
fn keeps_aggregate(q: &Query, word: &str) -> bool {
    format!("{:?}", leave_out(q).as_ref().unwrap_or(q)).contains(word)
}

#[test]
fn unread_values_are_not_computed() {
    becomes(
        "SELECT ?a { ?a :p ?b BIND(STR(?b) AS ?c) }",
        "SELECT ?a { ?a :p ?b }",
    );
    becomes(
        "SELECT ?a { ?a :p ?b BIND(STR(?b) AS ?c) BIND(STR(?c) AS ?d) }",
        "SELECT ?a { ?a :p ?b }",
    );
    becomes(
        "SELECT ?a { { SELECT ?a (STR(?b) AS ?c) { ?a :p ?b } } ?a :q ?d }",
        "SELECT ?a { { SELECT ?a { ?a :p ?b } } ?a :q ?d }",
    );
    becomes(
        "SELECT ?a { { BIND(1 AS ?c) ?a :p ?b } UNION { ?a :q ?b } }",
        "SELECT ?a { { {} ?a :p ?b } UNION { ?a :q ?b } }",
    );
    becomes(
        "DESCRIBE ?a { ?a :p ?b BIND(1 AS ?c) }",
        "DESCRIBE ?a { ?a :p ?b }",
    );
    becomes(
        "CONSTRUCT { ?a :x ?b } { ?a :p ?b BIND(1 AS ?c) }",
        "CONSTRUCT { ?a :x ?b } { ?a :p ?b }",
    );
    becomes(
        "SELECT ?a { ?a :p ?b BIND(EXISTS { ?b :q ?d } AS ?c) }",
        "SELECT ?a { ?a :p ?b }",
    );
    becomes(
        "SELECT ?a { ?a :q ?d { SELECT ?a (STR(?b) AS ?c) { ?a :p ?b } LIMIT 5 } }",
        "SELECT ?a { ?a :q ?d { SELECT ?a { ?a :p ?b } LIMIT 5 } }",
    );
    // The triple patterns around it come together.
    becomes(
        "SELECT ?a { ?a :p ?b BIND(1 AS ?c) ?b :q ?d }",
        "SELECT ?a { ?a :p ?b . ?b :q ?d }",
    );
    // The only reader is gone after the first round.
    becomes(
        "SELECT DISTINCT ?a { { ?a :p ?b MINUS { ?b :r ?a } BIND(1 AS ?c) } { ?a :q ?e OPTIONAL { ?e :q ?d FILTER(?c = 1) } } }",
        "SELECT DISTINCT ?a { { ?a :p ?b MINUS { ?b :r ?a } } { ?a :q ?e } }",
    );
}

#[test]
fn read_values_are_computed() {
    for rest in [
        "FILTER(?c = 1)",
        "FILTER EXISTS { ?a :q ?c }",
        "FILTER NOT EXISTS { ?a :q ?d FILTER(?c = ?d) }",
        "BIND(?c AS ?d) FILTER(?d = 1)",
        "OPTIONAL { ?b :q ?d FILTER(?c = ?d) }",
        "?c :q ?a",
        "?c :q+ ?a",
        "GRAPH ?c { ?a :q ?b }",
        "SERVICE SILENT ?c { ?a :q ?b }",
        "MINUS { ?a :q ?c }",
        "VALUES ?c { 1 }",
        "{ SELECT ?c { ?c :q ?a } }",
        "LATERAL { SELECT ?d { ?a :q ?d FILTER(?c = ?d) } }",
    ] {
        stays(&format!(
            "SELECT ?a {{ ?a :p ?b {{ ?b :p ?x BIND(1 AS ?c) }} {rest} }}"
        ));
    }
    stays("SELECT * { ?a :p ?b BIND(1 AS ?c) }");
    stays("SELECT DISTINCT * { ?a :p ?b BIND(1 AS ?c) }");
    stays("SELECT ?a { ?a :p ?b BIND(1 AS ?c) } ORDER BY ?c");
    stays("SELECT ?a { ?a :p ?b BIND(1 AS ?c) } GROUP BY ?a ?c");
    stays("SELECT ?a (MAX(?c) AS ?m) { ?a :p ?b BIND(1 AS ?c) } GROUP BY ?a");
    stays("SELECT (COUNT(DISTINCT *) AS ?n) { ?a :p ?b BIND(RAND() AS ?c) }");
    stays("SELECT (COUNT(DISTINCT *) AS ?n) { { ?a :p ?b BIND(RAND() AS ?c) } { ?a :p ?d } }");
    for c in ["?c", "<<( ?a :y ?c )>>"] {
        becomes(
            &format!("CONSTRUCT {{ ?a :x {c} }} {{ ?a :p ?b BIND(1 AS ?c) }}"),
            &format!("CONSTRUCT {{ ?a :x {c} }} {{ SELECT ?a (1 AS ?c) {{ ?a :p ?b }} }}"),
        );
    }
    // Casts are no extension functions.
    for f in [
        "<http://www.w3.org/2001/XMLSchema#integer>(?b)",
        "NOW()",
        "RAND()",
        "UUID()",
        "BNODE()",
    ] {
        becomes(
            &format!("SELECT ?a {{ ?a :p ?b BIND({f} AS ?c) }}"),
            "SELECT ?a { ?a :p ?b }",
        );
    }
    // The caller sees these calls.
    stays("SELECT ?a { ?a :p ?b BIND(:f(?b) AS ?c) }");
    stays("SELECT ?a { ?a :p ?b BIND(IF(EXISTS { ?b :q ?d FILTER(:f(?d)) }, 1, 2) AS ?c) }");
}

#[test]
fn a_pattern_without_a_projection_shows_all_variables() {
    for q in [
        "SELECT ?a { { ?a :p ?b BIND(1 AS ?c) } { ?a :q ?d } }",
        "SELECT ?b { ?a :p ?b BIND(STR(?a) AS ?c) } GROUP BY ?b HAVING(COUNT(?c) > 1)",
    ] {
        let Query::Select { mut pattern, .. } = parse(q) else {
            panic!()
        };
        while let GraphPattern::Project { inner, .. } | GraphPattern::Filter { inner, .. } = pattern
        {
            pattern = *inner;
        }
        let distinct = GraphPattern::Distinct {
            inner: Box::new(pattern.clone()),
        };
        for pattern in [pattern, distinct] {
            let query = Query::Select {
                pattern,
                dataset: None,
                base_iri: None,
            };
            assert_eq!(leave_out(&query), None);
        }
    }
}

#[test]
fn unread_optionals_below_a_set() {
    for (before, after) in [
        ("SELECT DISTINCT ?a {", "}"),
        ("SELECT DISTINCT ?a ?b {", "} ORDER BY ?b"),
        ("SELECT DISTINCT ?a { { ?a :r ?x } UNION {", "} }"),
        ("SELECT (COUNT(DISTINCT ?a) AS ?n) {", "}"),
        (
            "SELECT ?b (MIN(?a) AS ?n) (MAX(?a) AS ?m) {",
            "} GROUP BY ?b",
        ),
        ("SELECT (SUM(DISTINCT ?a) AS ?n) {", "}"),
        (
            "SELECT (AVG(DISTINCT <http://www.w3.org/2001/XMLSchema#integer>(?a)) AS ?n) {",
            "}",
        ),
        (
            "SELECT (COUNT(DISTINCT NOW()) AS ?n) (MAX(STR(?a)) AS ?m) {",
            "}",
        ),
        ("SELECT ?b {", "} GROUP BY ?b"),
        ("SELECT ?x { ?x :r ?y MINUS {", "} }"),
        ("SELECT (COUNT(*) AS ?n) { SELECT DISTINCT ?a {", "} }"),
        ("SELECT (COUNT(DISTINCT *) AS ?n) { SELECT ?a {", "} }"),
    ] {
        let q = |optional: &str| format!("{before} ?a :p ?b {optional} {after}");
        becomes(&q("OPTIONAL { ?b :q ?c }"), &q(""));
        becomes(&q("OPTIONAL { ?b :q ?c OPTIONAL { ?c :q ?d } }"), &q(""));
        becomes(
            &q("OPTIONAL { ?b :q ?c . ?c :r ?a FILTER(?c != ?a) }"),
            &q(""),
        );
        becomes(&q("OPTIONAL { ?b :q ?c } OPTIONAL { ?a :q ?d }"), &q(""));
        // Each counts as a reader of the other one.
        stays(&q("OPTIONAL { ?b :q ?c } OPTIONAL { ?a :q ?c }"));
        // Another part reads what the first one binds.
        stays(&q("OPTIONAL { ?b :q ?c } FILTER(BOUND(?c))"));
        stays(&q("OPTIONAL { ?b :q ?c } FILTER NOT EXISTS { ?c :r ?a }"));
        stays(&q("OPTIONAL { ?b :q ?c } ?c :r ?d"));
        stays(&q("OPTIONAL { SERVICE SILENT :s { ?b :q ?c } }"));
        stays(&q("OPTIONAL { ?b :q ?c FILTER(:f(?c)) }"));
        stays(&q("OPTIONAL { ?b :q ?c BIND(:f(?c) AS ?d) FILTER(?d) }"));
    }
    becomes(
        "ASK { ?a :p ?b OPTIONAL { ?b :q ?c } }",
        "ASK { SELECT ?a { ?a :p ?b } }",
    );
    becomes(
        "CONSTRUCT { ?a :x ?b } { ?a :p ?b OPTIONAL { ?b :q ?c } }",
        "CONSTRUCT { ?a :x ?b } { ?a :p ?b }",
    );
}

#[test]
fn an_optional_can_be_the_only_reader() {
    becomes(
        "SELECT DISTINCT ?a { ?b :r ?a { SELECT ?a ?d { ?a :p ?b . ?a :q ?d } } OPTIONAL { ?d :q ?f } }",
        "SELECT DISTINCT ?a { ?b :r ?a { SELECT ?a { ?a :p ?b . ?a :q ?d } } }",
    );
}

#[test]
fn long_queries_keep_some_parts() {
    // Each one is searched in full, so the time would grow with the square of their number.
    let optionals = "OPTIONAL { ?b :q [] } ".repeat(100);
    let q = parse(&format!("SELECT DISTINCT ?a {{ ?a :p ?b {optionals} }}"));
    let kept = text(&leave_out(&q).unwrap()).matches("OPTIONAL").count();
    assert!((30..70).contains(&kept), "{kept}");
}

#[test]
fn optionals_that_count_stay() {
    for (before, after) in [
        ("SELECT ?a {", "}"),
        ("SELECT REDUCED ?a {", "}"),
        ("SELECT DISTINCT ?a ?c {", "}"),
        ("SELECT (COUNT(*) AS ?n) {", "}"),
        ("SELECT (COUNT(?a) AS ?n) {", "}"),
        ("SELECT (COUNT(DISTINCT ?a) AS ?n) (COUNT(?a) AS ?m) {", "}"),
        ("SELECT (SUM(?a) AS ?n) {", "}"),
        ("SELECT (AVG(?a) AS ?n) {", "}"),
        ("SELECT (SAMPLE(?a) AS ?n) {", "}"),
        ("SELECT (GROUP_CONCAT(DISTINCT ?a) AS ?n) {", "}"),
        ("SELECT (COUNT(DISTINCT *) AS ?n) {", "}"),
        ("SELECT (COUNT(DISTINCT RAND()) AS ?n) {", "}"),
        ("SELECT (MIN(RAND()) AS ?n) {", "}"),
        ("SELECT (COUNT(DISTINCT UUID()) AS ?n) {", "}"),
        ("SELECT (COUNT(DISTINCT STRUUID()) AS ?n) {", "}"),
        ("SELECT (COUNT(DISTINCT BNODE()) AS ?n) {", "}"),
        ("SELECT (COUNT(DISTINCT :f(?a)) AS ?n) {", "}"),
        ("SELECT DISTINCT ?a {", "} ORDER BY RAND()"),
        (
            "SELECT DISTINCT ?a ?x {",
            "OPTIONAL { ?a :r ?x FILTER(RAND() < 0.5) } }",
        ),
        ("SELECT DISTINCT ?a ?x {", "BIND(RAND() AS ?x) }"),
        ("SELECT DISTINCT ?a {", "FILTER(RAND() < 0.5) }"),
        ("SELECT DISTINCT ?a { SELECT ?a {", "} LIMIT 5 }"),
        ("SELECT DISTINCT ?a { SELECT ?a {", "} OFFSET 5 }"),
        (
            "SELECT DISTINCT ?a { SELECT ?a (COUNT(*) AS ?x) {",
            "} GROUP BY ?a HAVING(?x > 1) }",
        ),
        ("SELECT DISTINCT ?a {", "} ORDER BY ?c"),
        ("DESCRIBE ?a {", "}"),
    ] {
        assert!(
            keeps(
                &format!("{before} ?a :p ?b OPTIONAL {{ ?b :q ?c }} {after}"),
                "<q>"
            ),
            "{before} {after}"
        );
    }
    // Each solution has a blank node of its own.
    becomes(
        "CONSTRUCT { ?a :x [] } { ?a :p ?b OPTIONAL { ?b :q ?c } }",
        "CONSTRUCT { ?a :x [] } { SELECT ?a { ?a :p ?b OPTIONAL { ?b :q ?c } } }",
    );
    for node in ["[] :x ?a", "?a :x <<( [] :y ?a )>>"] {
        assert!(keeps(
            &format!("CONSTRUCT {{ {node} }} {{ ?a :p ?b OPTIONAL {{ ?b :q ?c }} }}"),
            "OPTIONAL"
        ));
    }
    stays("SELECT ?a { ?a :p ?b OPTIONAL { ?b :q ?c } MINUS { ?b :r ?d } }");
    // The second one can give a value to a variable that the first one left unbound.
    stays("SELECT DISTINCT ?a ?c { ?a :p ?b OPTIONAL { ?b :q ?c } OPTIONAL { ?a :q ?c } }");
    // Here it can only repeat the value.
    becomes(
        "SELECT DISTINCT ?a ?c { ?a :p ?b . ?b :q ?c OPTIONAL { ?a :q ?c } }",
        "SELECT DISTINCT ?a ?c { ?a :p ?b . ?b :q ?c }",
    );
}

#[test]
fn works_together_with_the_other_rewrites() {
    let new = |q: &str| text(&rewrite_query(parse(q)));
    // Without the OPTIONAL, the filter becomes a constant in the pattern.
    let found = new("ASK { ?a :p ?b OPTIONAL { ?b :q ?c } FILTER(?a = :n1) }");
    assert!(
        found.contains("<n1> <p> ?b") && !found.contains("FILTER"),
        "{found}"
    );
    assert_eq!(
        new("SELECT ?b { ?a :p ?b FILTER(?a = :n1) }"),
        text(&parse("SELECT ?b { :n1 :p ?b }"))
    );
}

/// It counts the solutions that are equal in all columns, also in those that nothing reads.
#[test]
fn multiplicity_reads_all_columns() {
    let q =
        |e: &str| format!("SELECT ?b ({e} AS ?m) {{ {{ SELECT ?b {{ ?a :p ?b }} }} }} GROUP BY ?b");
    stays(&q("MAX(MULTIPLICITY())"));
    assert_ne!(leave_out(&parse(&q("MAX(?b)"))), None);
}

#[test]
fn unread_aggregates() {
    becomes(
        "SELECT ?b { SELECT ?b (COUNT(?a) AS ?n) (GROUP_CONCAT(?a) AS ?g) { ?a :p ?b } GROUP BY ?b }",
        "SELECT ?b { ?a :p ?b } GROUP BY ?b",
    );
    becomes(
        "SELECT ?b ?n { SELECT ?b (COUNT(?a) AS ?n) (GROUP_CONCAT(?a) AS ?g) { ?a :p ?b } GROUP BY ?b }",
        "SELECT ?b (COUNT(?a) AS ?n) { ?a :p ?b } GROUP BY ?b",
    );
    // Then nothing reads ?c either.
    becomes(
        "SELECT ?b { SELECT ?b (COUNT(?c) AS ?n) { ?a :p ?b BIND(STR(?a) AS ?c) } GROUP BY ?b }",
        "SELECT ?b { ?a :p ?b } GROUP BY ?b",
    );
    stays("SELECT ?b (COUNT(?a) AS ?n) { ?a :p ?b } GROUP BY ?b HAVING(MAX(?a) > 2)");
    let unread = "SELECT ?b { SELECT ?b (COUNT(:f(?a)) AS ?n) { ?a :p ?b } GROUP BY ?b }";
    assert!(keeps_aggregate(&parse(unread), "Count"));
    // A caller sees an aggregate of its own.
    let custom =
        "{ SELECT ?b (<http://ex/product>(?a) AS ?n) { ?a <http://ex/p> ?b } GROUP BY ?b }";
    for q in [
        format!("SELECT ?b {custom}"),
        format!("SELECT DISTINCT ?b {{ ?a <http://ex/p> ?b OPTIONAL {custom} }}"),
    ] {
        let q = SparqlParser::new()
            .with_custom_aggregate_function(NamedNode::new("http://ex/product").unwrap())
            .parse_query(&q)
            .unwrap();
        assert!(keeps_aggregate(&q, "http://ex/product"));
    }
    // One solution, even of nothing.
    let unread = "SELECT ?k { ?x :r ?y { SELECT (1 AS ?k) (COUNT(?a) AS ?n) { ?a :p ?b } } }";
    assert!(keeps_aggregate(&parse(unread), "Count"));
    let q = parse("SELECT ?x { ?x :r ?y { SELECT (COUNT(?a) AS ?n) { ?a :p ?b } } }");
    assert_eq!(leave_out(&q).map(|q| text(&q)), None);
}

#[test]
fn unseen_orders() {
    // Then nothing reads ?c either.
    becomes(
        "SELECT (COUNT(*) AS ?n) { SELECT ?a (STR(?b) AS ?c) { ?a :p ?b } ORDER BY ?c }",
        "SELECT (COUNT(*) AS ?n) { ?a :p ?b }",
    );
    for (before, after) in [
        ("SELECT (COUNT(*) AS ?n) {", "}"),
        ("SELECT (COUNT(?a) AS ?n) (COUNT(DISTINCT ?b) AS ?m) {", "}"),
        ("ASK {", "}"),
        ("SELECT ?x { ?x :r ?y MINUS {", "} }"),
        (
            "SELECT (COUNT(*) AS ?m) { SELECT ?b (COUNT(*) AS ?n) {",
            "} GROUP BY ?b }",
        ),
    ] {
        let q = |order: &str| format!("{before} SELECT ?a ?b {{ ?a :p ?b }} {order} {after}");
        assert!(!keeps(&q("ORDER BY ?b"), "ORDER BY"), "{before} {after}");
        for limited in [
            "ORDER BY ?b LIMIT 3",
            "ORDER BY ?b OFFSET 3",
            "ORDER BY :f(?b)",
        ] {
            assert!(keeps(&q(limited), "ORDER BY"), "{before} {after} {limited}");
        }
    }
    for (before, after) in [
        ("SELECT ?a ?c { ?b :q ?c {", "} }"),
        ("SELECT (GROUP_CONCAT(?a) AS ?n) {", "}"),
        ("SELECT (SAMPLE(?a) AS ?n) {", "}"),
        ("SELECT (SUM(?a) AS ?n) {", "}"),
        ("SELECT ?b (COUNT(*) AS ?n) {", "} GROUP BY ?b"),
        ("SELECT DISTINCT ?b {", "}"),
        ("CONSTRUCT { ?a :x ?b } {", "}"),
    ] {
        assert!(
            keeps(
                &format!("{before} SELECT ?a ?b {{ ?a :p ?b }} ORDER BY ?b {after}"),
                "ORDER BY"
            ),
            "{before}"
        );
    }
}

#[test]
fn repeated_distincts() {
    let distinct = "{ SELECT DISTINCT ?a ?b { ?a :p ?b } }";
    for select in ["DISTINCT ?a", "DISTINCT ?b", "(COUNT(DISTINCT ?a) AS ?n)"] {
        becomes(
            &format!("SELECT {select} {{ {distinct} }}"),
            &format!("SELECT {select} {{ ?a :p ?b }}"),
        );
    }
    becomes(
        "ASK { SELECT DISTINCT ?a { ?a :p ?b } }",
        "ASK { SELECT ?a { ?a :p ?b } }",
    );
    becomes(
        "SELECT DISTINCT ?a { SELECT REDUCED ?a ?b { SELECT DISTINCT ?a ?b ?c { ?a :p ?b . ?a :q ?c } } }",
        "SELECT DISTINCT ?a { SELECT REDUCED ?a ?b { ?a :p ?b . ?a :q ?c } }",
    );
    // Their number counts.
    stays("SELECT (COUNT(*) AS ?n) { SELECT DISTINCT ?a ?b { ?a :p ?b } }");
    stays("SELECT (COUNT(DISTINCT ?a) AS ?n) (COUNT(?a) AS ?m) { SELECT DISTINCT ?a ?b ?c { ?a :p ?b . ?b :q ?c } }");
    stays(&format!("SELECT ?a {{ ?a :q ?c {distinct} }}"));
    // An index may give the distinct solutions faster than all of them.
    stays("SELECT DISTINCT ?a { SELECT DISTINCT ?a { ?a :p ?b } }");
    stays("SELECT (COUNT(DISTINCT ?a) AS ?n) { SELECT DISTINCT ?a { ?a :p ?b } }");
    stays(
        "SELECT ?b (COUNT(DISTINCT ?a) AS ?n) { SELECT DISTINCT ?a ?b { ?a :p ?b } } GROUP BY ?b",
    );
    // Something else profits from fewer solutions.
    stays("SELECT DISTINCT (STR(?a) AS ?c) { SELECT DISTINCT ?a ?b { ?a :p ?b } }");
    stays("SELECT (MAX(?a) AS ?n) { SELECT DISTINCT ?a ?b { ?a :p ?b } }");
    stays("SELECT (COUNT(DISTINCT STR(?a)) AS ?n) { SELECT DISTINCT ?a ?b { ?a :p ?b } }");
    stays("SELECT ?a { ?a :q ?c MINUS { SELECT DISTINCT ?a ?b { ?a :p ?b } } }");
    for rest in [
        "?a :q ?c",
        "FILTER(?a != ?b)",
        "UNION { ?a :q ?b }",
        "MINUS { ?a :q ?b }",
    ] {
        stays(&format!("SELECT DISTINCT ?a {{ {distinct} {rest} }}"));
    }
    stays(&format!("SELECT DISTINCT ?a {{ GRAPH ?g {distinct} }}"));
    stays(&format!("SELECT DISTINCT ?a {{ {distinct} }} ORDER BY ?a"));
    stays("SELECT DISTINCT ?a { { SELECT DISTINCT ?a ?b { ?a :p ?b } LIMIT 5 } }");
}

#[test]
fn projections_that_hide_something_stay() {
    becomes(
        "SELECT ?a { SELECT ?a ?b { ?a :p ?b } }",
        "SELECT ?a { ?a :p ?b }",
    );
    becomes(
        "SELECT (SUM(?b) AS ?n) { SELECT ?a ?b { ?a :p ?b . ?b :q ?c } }",
        "SELECT (SUM(?b) AS ?n) { ?a :p ?b . ?b :q ?c }",
    );
    stays("SELECT ?a ?c { SELECT ?a { ?a :p ?c } }");
    stays("SELECT ?a (SUM(?c) AS ?n) { SELECT ?a { ?a :p ?c } } GROUP BY ?a");
    stays("SELECT ?a ?c (COUNT(*) AS ?n) { SELECT ?a { ?a :p ?c } } GROUP BY ?a ?c");
    stays("SELECT (COUNT(DISTINCT *) AS ?n) { SELECT ?a { ?a :p ?c } }");
    stays("SELECT (COUNT(IF(EXISTS { ?a :q ?c }, 1, ?x)) AS ?n) { SELECT ?a { ?a :p ?c } }");
}
