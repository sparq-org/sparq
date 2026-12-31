use super::*;
use crate::rewrite::rewrite_query;
use crate::rewrite::test_queries::{parse, text};
use spargebra::Query;

/// The query after this pass alone, if it changes anything.
fn computed(q: &Query) -> Option<Query> {
    let mut new = q.clone();
    let Query::Select { pattern, .. } = &mut new else {
        unreachable!()
    };
    *pattern = compute(pattern)?;
    Some(new)
}

/// The first query becomes the second one.
fn becomes(q: &str, expected: &str) {
    let new = computed(&parse(q)).unwrap_or_else(|| panic!("no change: {q}"));
    assert_eq!(text(&new), text(&parse(expected)), "{q}");
    assert_eq!(computed(&new), None, "a second time: {q}");
}

fn stays(q: &str) {
    assert_eq!(computed(&parse(q)).map(|q| text(&q)), None, "{q}");
}

const XSD: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// Both conditions stand in a group with these variables.
fn condition_becomes(e: &str, expected: &str) {
    let q = |e: &str| format!("{XSD} SELECT * {{ ?a :p ?b ; :q ?c FILTER({e}) }}");
    becomes(&q(e), &q(expected));
}

fn condition_stays(e: &str) {
    stays(&format!(
        "{XSD} SELECT * {{ ?a :p ?b ; :q ?c FILTER({e}) }}"
    ));
}

#[test]
fn constant_parts_are_computed() {
    for (e, expected) in [
        ("?b > 1900 + 50", "?b > 1950"),
        ("?b > -(-(2)) * 3 - 1", "?b > 5"),
        ("?b < 1 / 4", "?b < 0.25"),
        ("?b = CONCAT(\"a\", \"b\", STR(1))", "?b = \"ab1\""),
        ("LCASE(?b) = LCASE(\"AB\")", "LCASE(?b) = \"ab\""),
        ("CONTAINS(?b, UCASE(\"ab\"))", "CONTAINS(?b, \"AB\")"),
        ("REGEX(?b, CONCAT(\"^\", \"a\"))", "REGEX(?b, \"^a\")"),
        ("?b = STRLANG(\"a\", \"en\")", "?b = \"a\"@en"),
        ("?b = STRDT(\"a\", :d)", "?b = \"a\"^^:d"),
        ("?b >= xsd:integer(\"19\")", "?b >= 19"),
        (
            "?b >= xsd:date(\"2020-01-01\")",
            "?b >= \"2020-01-01\"^^xsd:date",
        ),
        ("?b >= xsd:double(\"0.1\")", "?b >= \"1E-1\"^^xsd:double"),
        ("?b IN (1 + 1, ?c)", "?b IN (2, ?c)"),
        ("?b NOT IN (1 + 1, ?c)", "?b NOT IN (2, ?c)"),
        ("COALESCE(?b, 1 + 1) > ?c", "COALESCE(?b, 2) > ?c"),
        ("sameTerm(?b, 1 + 1)", "sameTerm(?b, 2)"),
        ("IF(?b > ?c, 1 + 1, 3) = ?b", "IF(?b > ?c, 2, 3) = ?b"),
        ("STR(IRI(\"http://ex/a\")) = ?b", "\"http://ex/a\" = ?b"),
        ("?b = IRI(<http://ex/.a>)", "?b = <http://ex/.a>"),
        ("STR(true && \"1\"^^xsd:boolean) = ?b", "\"true\" = ?b"),
    ] {
        condition_becomes(e, expected);
    }
    // Errors, and values that differ from one evaluation to the next.
    for e in [
        "?b > 1 / 0",
        "?b > \"a\" + 1",
        "?b = xsd:integer(\"a\")",
        "?b > NOW()",
        "?b > RAND()",
        "?b = STRUUID()",
        "?b = :f(1)",
        "?b = REPLACE(\"a\", \"a\", \"b\")",
        "?b = IRI(\"relative\")",
        "?b = IRI(\"http://ex/a/../b\")",
        // The cast writes more digits than the value has as a term.
        "?b = xsd:double(1.50 * 1)",
        "?b = xsd:double(?c + 1.50 * 1)",
        "?b = xsd:string(IF(?c > 1, 0.5e0 * 1, 1))",
        "?b = xsd:string(IF(?c > 1, \"0.5\"^^xsd:float * 1, 1))",
    ] {
        condition_stays(e);
    }
    let long = "a".repeat(MAX_TEXT);
    condition_stays(&format!("?b = CONCAT(\"{long}\", \"a\")"));
    condition_becomes(
        &format!("?b = CONCAT(\"{long}\", \"\")"),
        &format!("?b = \"{long}\""),
    );
}

#[test]
fn an_equal_constant_goes_into_the_triples() {
    for q in [
        "SELECT * { ?a :p ?b ; :q ?c FILTER(?c = IRI(\"http://ex/x\")) }",
        "SELECT * { ?a :p ?b ; :q ?c FILTER(?c = IRI(CONCAT(STR(:), \"x\"))) }",
        "SELECT * { ?a :p ?b ; :q ?c FILTER((?c = :x) = true) }",
        "SELECT * { ?a :p ?b ; :q ?c FILTER(!(?c != :x)) }",
        "SELECT * { ?a :p ?b ; :q ?c FILTER((?c != :x) = false) }",
        "SELECT * { ?a :p ?b ; :q ?c FILTER(IF(?c = :x, true, false)) }",
        "SELECT * { ?a :p ?b ; :q ?c FILTER(1 = 1 && ?c = :x) }",
    ] {
        let q = text(&rewrite_query(parse(q)));
        assert!(q.contains("<q> <x> .") && !q.contains("FILTER"), "{q}");
    }
}

#[test]
fn conditions_with_a_known_part() {
    for (e, expected) in [
        ("?b > 1 && true", "?b > 1"),
        ("true && ?b > 1", "?b > 1"),
        ("?b > 1 || false", "?b > 1"),
        ("1 = 2 || ?b > 1", "?b > 1"),
        ("?b || false", "?b"),
        ("(?b > 1) = true", "?b > 1"),
        ("true = (?b > 1)", "?b > 1"),
        ("(?b > 1) = \"1\"^^xsd:boolean", "?b > 1"),
        ("(?b > 1) != true", "!(?b > 1)"),
        ("(?b > 1) = false", "!(?b > 1)"),
        ("(?b > 1) != false", "?b > 1"),
        ("CONTAINS(?b, \"a\") = true", "CONTAINS(?b, \"a\")"),
        ("REGEX(?b, \"a\") = false", "!REGEX(?b, \"a\")"),
        ("!!(?b > 1)", "?b > 1"),
        ("!!!(?b > 1)", "!(?b > 1)"),
        ("!!?b", "?b"),
        ("IF(?b > 1, true, false)", "?b > 1"),
        ("IF(?b, true, false)", "?b"),
        ("IF(true, ?b, ?c)", "?b"),
        ("IF(false, ?b, ?c)", "?c"),
        ("BOUND(?b) && ?c > 1", "?c > 1"),
        ("(!!(?b > 1)) = ?c", "(?b > 1) = ?c"),
        ("(true && ?b > 1) = ?c", "(?b > 1) = ?c"),
        ("((?b || false) && !!?a) = ?c", "(?b && ?a) = ?c"),
        ("(!!?a || (?b && true)) = ?c", "(?a || ?b) = ?c"),
        ("(IF(?b > 1, true, false)) = ?c", "(?b > 1) = ?c"),
        ("?b > 1 || \"0\"^^xsd:boolean", "?b > 1"),
    ] {
        condition_becomes(e, expected);
    }
    for e in [
        // The text of a number is not its truth.
        "?b = true",
        "(!!?b) = ?c",
        "(?b && true) = ?c",
        "(?b || false) = ?c",
        "IF(?b, true, false) = ?c",
        "?b IN (!!?c, 1)",
        "(!!?b) IN (?c, 1)",
        "IF(?b > 1, false, true)",
        "COALESCE(?b > 1, true)",
        // A caller can see that it is called.
        ":f(?b) || true",
        ":f(?b) && false",
        "!BOUND(?d)",
    ] {
        condition_stays(e);
    }
    becomes(
        "SELECT * { BIND(2.50 * 1 AS ?a) }",
        "SELECT * { BIND(2.5 AS ?a) }",
    );
    for e in ["true", "1 = 1", "\"\" = \"\" || ?b > 1", "BOUND(?b)"] {
        becomes(
            &format!("SELECT * {{ ?a :p ?b FILTER({e}) }}"),
            "SELECT * { ?a :p ?b }",
        );
    }
    for e in [
        "false",
        "1 = 2",
        "?b > 1 && 1 = 2",
        "false && :f(?b)",
        "!BOUND(?b)",
    ] {
        becomes(
            &format!("SELECT ?a ?b {{ ?a :p ?b FILTER({e}) }}"),
            "SELECT ?a ?b { VALUES () {} }",
        );
    }
    stays("SELECT * { ?a :p ?b BIND(:f(?b) AS ?c) FILTER(false) }");
    stays("SELECT * { ?a :p ?b SERVICE :s { ?a :q ?c } FILTER(false) }");
    // The condition of an OPTIONAL.
    let q = |s: &str| format!("SELECT ?a ?b {{ ?a :p ?b {s} }}");
    becomes(
        &q("OPTIONAL { ?b :q ?c FILTER(1 = 1) }"),
        &q("OPTIONAL { ?b :q ?c }"),
    );
    becomes(
        &q("OPTIONAL { ?b :q ?c FILTER(true) }"),
        &q("OPTIONAL { ?b :q ?c }"),
    );
    becomes(&q("OPTIONAL { ?b :q ?c FILTER(1 = 2) }"), &q(""));
    becomes(
        &q("OPTIONAL { ?b :q ?c FILTER(BOUND(?a) && BOUND(?c) && ?a = ?c) }"),
        &q("OPTIONAL { ?b :q ?c FILTER(?a = ?c) }"),
    );
    stays(&q("OPTIONAL { SERVICE :s { ?b :q ?c } FILTER(false) }"));
    stays(&q("OPTIONAL { ?b :q ?c } FILTER(!BOUND(?c) || ?c = ?a)"));
}

#[test]
fn values_of_variables() {
    let q = |set: &str, m: &str| format!("SELECT * {{ {set} ?a :p ?b FILTER(?b > {m}) }}");
    for set in [
        "BIND(1950 AS ?m)",
        "VALUES ?m { 1950 }",
        "VALUES (?x ?m) { (:x 1950) }",
        "{ SELECT ?m { BIND(1950 AS ?m) } }",
        "{ SELECT DISTINCT ?m { VALUES ?m { 1950 } } ORDER BY ?m LIMIT 1 }",
        "{ SELECT ?m (COUNT(*) AS ?n) { VALUES ?m { 1950 } ?x :r ?m } GROUP BY ?m }",
        "BIND(1950 AS ?m) OPTIONAL { ?m :r ?x }",
        "BIND(1950 AS ?m) MINUS { ?m :r ?x }",
        "BIND(1950 AS ?m) BIND(?m AS ?m2)",
        "GRAPH ?g { ?a :r ?x BIND(1950 AS ?m) }",
        "?a :r+ ?x { BIND(1950 AS ?m) }",
        "{ BIND(1950 AS ?m) } { SELECT ?x { ?x :r ?y } LIMIT 5 }",
    ] {
        let new = text(&rewrite_query(parse(&q(set, "?m"))));
        assert!(new.contains("(?b > \"1950\"^^<"), "{new}");
    }
    becomes(
        "SELECT * { ?a :p ?b BIND(CONCAT(\"a\", \"b\") AS ?m) FILTER(?b = ?m) }",
        "SELECT * { ?a :p ?b BIND(\"ab\" AS ?m) FILTER(?b = \"ab\") }",
    );
    becomes(
        "SELECT * { ?a :p ?b BIND(1 + 1 AS ?m) BIND(?m + 1 AS ?n) FILTER(?b = ?n) }",
        "SELECT * { ?a :p ?b BIND(2 AS ?m) BIND(3 AS ?n) FILTER(?b = 3) }",
    );
    becomes(
        "SELECT * { BIND(1950 AS ?m) ?a :p ?b OPTIONAL { ?a :q ?c FILTER(?c > ?m) } }",
        "SELECT * { BIND(1950 AS ?m) ?a :p ?b OPTIONAL { ?a :q ?c FILTER(?c > 1950) } }",
    );
    for set in [
        "VALUES ?m { 1950 1951 }",
        "VALUES (?x ?m) { (:x UNDEF) }",
        "VALUES ?m { <<( :a :b :c )>> }",
        "{ BIND(1950 AS ?m) } UNION { BIND(1951 AS ?m) }",
        "{ SELECT ?x { ?x :q ?y BIND(1950 AS ?m) } }",
        "{ SELECT (COUNT(*) AS ?n) { BIND(1950 AS ?m) } }",
        "MINUS { BIND(1950 AS ?m) }",
        "SERVICE :s { BIND(1950 AS ?m) }",
        "BIND(1 / 0 AS ?m)",
    ] {
        let new = text(&rewrite_query(parse(&q(set, "?m"))));
        assert!(new.contains("(?b > ?m)"), "{new}");
    }
    stays(&q("OPTIONAL { BIND(1950 AS ?m) }", "COALESCE(?m, ?b)"));
    becomes(
        "SELECT * { ?a :p ?b BIND(1950 AS ?m) FILTER(BOUND(?m) && ?b > 1) }",
        "SELECT * { ?a :p ?b BIND(1950 AS ?m) FILTER(?b > 1) }",
    );
    // The executor looks up the matches of an OPTIONAL by such an equality.
    for e in ["?b = ?m", "sameTerm(?m, ?b)"] {
        stays(&format!(
            "SELECT * {{ BIND(:x AS ?m) OPTIONAL {{ ?a :p ?b FILTER({e} && ?a != :y) }} }}"
        ));
    }
    // A group reads only its own variables.
    stays("SELECT * { BIND(1950 AS ?m) { ?a :p ?b BIND(?m + 1 AS ?n) } }");
    stays("SELECT * { BIND(1950 AS ?m) { ?a :p ?b FILTER(?b > ?m) } }");
    // EXISTS stays as it is.
    stays("SELECT * { BIND(1950 AS ?m) ?a :p ?b FILTER EXISTS { ?a :q ?c FILTER(?c > ?m) } }");
}

#[test]
fn texts_of_iris() {
    for q in [
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) = \"http://ex/x\") }",
        "SELECT ?b { ?a :p ?b FILTER(\"http://ex/x\" = STR(?a)) }",
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) = STR(:x) && ?b > 1) }",
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) = CONCAT(\"http://ex/\", \"x\")) }",
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) IN (\"http://ex/x\")) }",
        "SELECT ?b { ?b :q ?a . ?a :p ?b FILTER(STR(?a) = \"http://ex/x\") }",
        "SELECT ?b { ?a ?q ?b FILTER(STR(?q) = \"http://ex/x\") }",
        "SELECT ?b { ?a :p ?b . ?b :q+ ?a FILTER(STR(?a) = \"http://ex/x\") }",
        "SELECT ?b { GRAPH ?g { ?a :p ?b } FILTER(STR(?g) = \"http://ex/x\") }",
        "SELECT ?b { { ?a :p ?b } UNION { ?a :q ?b } FILTER(STR(?a) = \"http://ex/x\") }",
        "SELECT ?b { { SELECT ?a ?b { ?a :p ?b } } FILTER(STR(?a) = \"http://ex/x\") }",
    ] {
        let new = text(&rewrite_query(parse(q)));
        assert!(!new.contains("STR") && new.contains("<x>"), "{new}");
    }
    for q in [
        // The value can be a literal with this text.
        "SELECT ?b { ?b :p ?a FILTER(STR(?a) = \"http://ex/x\") }",
        "SELECT ?b { ?b :p+ ?a FILTER(STR(?a) = \"http://ex/x\") }",
        "SELECT ?b { ?b :q ?a { ?a :p ?b } UNION { ?b :p ?a } FILTER(STR(?a) = \"http://ex/x\") }",
        "SELECT ?b { ?b :q ?a OPTIONAL { ?a :p ?b } FILTER(STR(?a) = \"http://ex/x\") }",
        "SELECT * { { SELECT (?a AS ?c) { ?a :p ?b } } FILTER(STR(?c) = \"http://ex/x\") }",
        // An error for a blank node, but not the comparison.
        "SELECT ?b { ?a :p ?b FILTER(!(STR(?a) = \"http://ex/x\")) }",
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) != \"http://ex/x\") }",
        "SELECT ?b { ?a :p ?b FILTER((STR(?a) = \"http://ex/x\") = ?b) }",
        "SELECT ?b { ?a :p ?b FILTER(COALESCE(STR(?a) = \"http://ex/x\", true)) }",
        "SELECT ?b { ?a :p ?b FILTER(COALESCE(STR(?a) = \"http://ex/x\" && ?b > 1, true)) }",
        "SELECT ?b { ?a :p ?b FILTER(COALESCE(IF(?b > 1, ?b, STR(?a) = \"http://ex/x\"), true)) }",
        "SELECT ?b { ?a :p ?b FILTER(IF(STR(?a) = \"http://ex/x\", false, true)) }",
        "SELECT ?b { ?a :p ?b FILTER(!(STR(?a) IN (\"http://ex/x\", \"http://ex/y\"))) }",
        // Another variable of the same name.
        "SELECT ?b { { SELECT ?b { ?a :p ?b } } FILTER(STR(?a) = \"http://ex/x\") }",
        // Not an IRI, or not a plain text.
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) = \"x\") }",
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) = \"http://ex/x\"@en) }",
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) IN (\"http://ex/x\", ?b)) }",
        "SELECT ?b { ?a :p ?b FILTER(STR(?a) IN (\"http://ex/x\", \"y\")) }",
    ] {
        stays(q);
    }
}

/// The time of the pass must not grow faster than the query.
#[test]
fn long_queries_keep_some_conditions() {
    let numbers = |n: usize, f: fn(usize) -> String| (0..n).map(f).collect::<String>();
    let q = |n: usize, m: usize| {
        let triples = numbers(n, |i| format!("?x{i} :p ?y{i} . "));
        let bound = numbers(m, |i| format!("BOUND(?x{i}) && "));
        format!("SELECT ?x0 {{ {triples} FILTER({bound} ?y0 > 1) }}")
    };
    becomes(&q(MAX_SEARCHES, MAX_SEARCHES), &q(MAX_SEARCHES, 0));
    let more = computed(&parse(&q(MAX_SEARCHES + 1, MAX_SEARCHES + 1))).unwrap();
    assert_eq!(text(&more).matches("BOUND").count(), 1);
    // Constants.
    let q = |n: usize| {
        let (names, values) = (numbers(n, |i| format!("?m{i} ")), "1 ".repeat(n));
        let last = n - 1;
        format!("SELECT * {{ ?a :p ?b VALUES ({names}) {{ ({values}) }} FILTER(?b > ?m{last}) }}")
    };
    assert!(computed(&parse(&q(MAX_CONSTANTS))).is_some());
    assert!(computed(&parse(&q(MAX_CONSTANTS + 1))).is_none());
    // Operators: every BIND looks through those before it.
    let binds = |n: usize| {
        let binds = numbers(n, |i| format!("BIND(?a + {i} AS ?m{i}) "));
        format!("{{ SELECT ?a {{ ?a :p ?b {binds} }} LIMIT 5 }} ")
    };
    let q = |groups: usize| {
        let unions = vec![binds(200); groups].join(" UNION ");
        format!("SELECT * {{ {unions} UNION {{ BIND(1 AS ?m) ?a :p ?b FILTER(?b > ?m) }} }}")
    };
    assert!(computed(&parse(&q(2))).is_some());
    assert!(computed(&parse(&q(6))).is_none());
}
