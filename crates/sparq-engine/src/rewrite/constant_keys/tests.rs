use crate::rewrite::rewrite_query_ref;
use crate::rewrite::test_queries::{parse, text};
use crate::{query_prepared, PreparedQuery};
use sparq_core::Graph;

fn becomes(q: &str, expected: &str) {
    let new = rewrite_query_ref(&parse(q)).unwrap_or_else(|| panic!("{q} stays"));
    assert_eq!(text(&new), text(&parse(expected)), "{q}");
}

fn stays(q: &str) {
    if let Some(new) = rewrite_query_ref(&parse(q)) {
        panic!("{q} becomes {}", text(&new));
    }
}

#[test]
fn a_constant_key_leaves_the_group() {
    for (q, expected) in [
        (
            "SELECT ?t (COUNT(*) AS ?n) { ?a a ?t } GROUP BY ?t HAVING(?t = :x)",
            "SELECT (:x AS ?t) (COUNT(*) AS ?n) { ?a a :x } HAVING(COUNT(*) > 0)",
        ),
        (
            "SELECT ?t (MAX(?b) AS ?n) { ?a a ?t ; :p ?b } GROUP BY ?t HAVING(?t = :x)",
            "SELECT (:x AS ?t) (MAX(?b) AS ?n) { ?a a :x ; :p ?b } HAVING(COUNT(*) > 0)",
        ),
        (
            "SELECT ?t ?u { ?a a ?t ; :p ?u } GROUP BY ?t ?u HAVING(?t = :x && ?u = :y)",
            "SELECT (:x AS ?t) (:y AS ?u) { ?a a :x ; :p :y } HAVING(COUNT(*) > 0)",
        ),
        (
            "SELECT ?t (COUNT(*) AS ?n) { ?a a ?t } GROUP BY ?t ?t HAVING(?t = :x)",
            "SELECT (:x AS ?t) (COUNT(*) AS ?n) { ?a a :x } HAVING(COUNT(*) > 0)",
        ),
        (
            "SELECT ?t (COUNT(*) AS ?n) { ?a a ?t FILTER(?t = :x) } GROUP BY ?t",
            "SELECT (:x AS ?t) (COUNT(*) AS ?n) { ?a a :x } HAVING(COUNT(*) > 0)",
        ),
        // Another key makes the groups.
        (
            "SELECT ?t ?b (COUNT(*) AS ?n) { ?a a ?t ; :p ?b } GROUP BY ?t ?b HAVING(?t = :x)",
            "SELECT (:x AS ?t) ?b (COUNT(*) AS ?n) { ?a a :x ; :p ?b } GROUP BY ?b",
        ),
        // Literals too, without a condition.
        (
            "SELECT ?t (COUNT(*) AS ?n) { ?a :p ?b BIND(\"x\" AS ?t) } GROUP BY ?t",
            "SELECT (\"x\" AS ?t) (COUNT(*) AS ?n) { ?a :p ?b } HAVING(COUNT(*) > 0)",
        ),
        // The constants that aggregates read stay below.
        (
            "SELECT ?t (SUM(?c) AS ?n) { ?a a ?t ; :p ?b BIND(2 AS ?c) } GROUP BY ?t HAVING(?t = :x)",
            "SELECT (:x AS ?t) (SUM(?c) AS ?n) { ?a a :x ; :p ?b BIND(2 AS ?c) } HAVING(COUNT(*) > 0)",
        ),
        // DISTINCT needs one solution.
        (
            "SELECT DISTINCT ?t { ?a :p ?b BIND(:x AS ?t) }",
            "SELECT (:x AS ?t) { ?a :p ?b } LIMIT 1",
        ),
        (
            "SELECT DISTINCT ?t { ?a a ?t FILTER(?t = :x) }",
            "SELECT (:x AS ?t) { ?a a :x } LIMIT 1",
        ),
        (
            "SELECT * { { SELECT DISTINCT ?t { ?a a ?t } } FILTER(?t = :x) }",
            "SELECT * { { SELECT (:x AS ?t) { ?a a :x } LIMIT 1 } }",
        ),
        (
            "SELECT DISTINCT ?t ?a { ?a a ?t FILTER(?t = :x) }",
            "SELECT DISTINCT (:x AS ?t) ?a { ?a a :x }",
        ),
    ] {
        becomes(q, expected);
    }
    // The aggregate reads the key.
    let q = "SELECT ?t (COUNT(DISTINCT ?t) AS ?n) { ?a a ?t } GROUP BY ?t HAVING(?t = :x)";
    let new = text(&rewrite_query_ref(&parse(q)).unwrap());
    assert!(
        new.contains("BIND(<x> AS ?t)") && new.contains("HAVING"),
        "{new}"
    );
}

#[test]
fn groups_and_distinct_that_stay() {
    for q in [
        "SELECT ?t (COUNT(*) AS ?n) { ?a a ?t } GROUP BY ?t",
        // No key, so there is always a result.
        "SELECT (COUNT(*) AS ?n) (MIN(?t) AS ?m) { ?a a :x BIND(:x AS ?t) }",
        // Not constant.
        "SELECT ?t (COUNT(*) AS ?n) { ?a :p ?b BIND(?b + 1 AS ?t) } GROUP BY ?t",
        "SELECT DISTINCT ?t ?a { ?a :p ?b BIND(:x AS ?t) }",
        // Fewer calls could hide that one fails.
        "SELECT DISTINCT ?t { { ?a :p ?b FILTER(:f(?a)) } BIND(:x AS ?t) }",
    ] {
        stays(q);
    }
}

#[test]
fn an_empty_group_has_no_result() {
    let graph = Graph::load_str(
        "@prefix : <http://ex/> . :a a :x ; :p 1 . :b a :x ; :p 2, 3 . :c a :y .",
        "turtle",
    )
    .unwrap();
    for (q, rows) in [
        (
            "SELECT ?t (COUNT(*) AS ?n) { ?a a ?t } GROUP BY ?t HAVING(?t = :x)",
            1,
        ),
        (
            "SELECT ?t (COUNT(*) AS ?n) { ?a a ?t } GROUP BY ?t HAVING(?t = :z)",
            0,
        ),
        (
            "SELECT ?t (MAX(?b) AS ?n) { ?a a ?t ; :p ?b } GROUP BY ?t HAVING(?t = :x)",
            1,
        ),
        (
            "SELECT ?t (MAX(?b) AS ?n) { ?a a ?t ; :p ?b } GROUP BY ?t HAVING(?t = :y)",
            0,
        ),
        (
            "SELECT ?t ?b { ?a a ?t ; :p ?b } GROUP BY ?t ?b HAVING(?t = :x)",
            3,
        ),
        ("SELECT DISTINCT ?t { ?a a ?t FILTER(?t = :x) }", 1),
        ("SELECT DISTINCT ?t { ?a a ?t FILTER(?t = :z) }", 0),
    ] {
        let query = PreparedQuery::from(rewrite_query_ref(&parse(q)).unwrap());
        assert_eq!(
            query_prepared(&graph, &query).unwrap().rows.len(),
            rows,
            "{q}"
        );
    }
}
