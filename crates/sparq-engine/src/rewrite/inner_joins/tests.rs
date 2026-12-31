use super::*;
use crate::query;
use crate::rewrite::test_queries::{parse, text};
use crate::rewrite::{rewrite_query, rewrite_query_ref};
use sparq_core::Graph;

/// The first query becomes the second one.
fn becomes(q: &str, expected: &str) {
    let new = rewrite_query(parse(q));
    assert_eq!(text(&new), text(&parse(expected)), "{q}");
    assert_eq!(rewrite_query_ref(&new), None, "a second time: {q}");
}

fn stays(q: &str) {
    assert_eq!(rewrite_query_ref(&parse(q)).map(|q| text(&q)), None, "{q}");
}

const NEED_C: [&str; 27] = [
    "?c",
    "?c > 1",
    "2 <= ?c",
    "!(?c = 1)",
    "?c != ?b",
    "sameTerm(?c, 1)",
    "?a = 1 && ?c > 1",
    "?c > 1 && ?a = 1",
    "?c > 1 || ?c < 0",
    "BOUND(?c)",
    "BOUND(?c) && ?a != ?b",
    "?a = ?c + 1",
    "?a = 2 * -?c",
    "?a < +?c / 2 - 1",
    "?c IN (1, ?b)",
    "?c NOT IN (1, ?b)",
    "?a IN (?c, ?c + 1)",
    "STRSTARTS(STR(?c), \"x\")",
    "!CONTAINS(LCASE(STR(?c)), \"x\")",
    "isIRI(?c)",
    "<http://www.w3.org/2001/XMLSchema#integer>(?c) > 1",
    "IF(?c > 1, ?a = 1, ?b = 1)",
    "IF(?a = 1, ?c > 1, ?c < 1)",
    "!IF(?a = 1, ?c > 1, ?c < 1)",
    "IF(BOUND(?c), ?a = 1, false && ?c)",
    "COALESCE(?c > 1, BOUND(?c))",
    "NOT EXISTS { ?a :r ?b } && ?c > 1",
];

const DO_NOT_NEED_C: [&str; 25] = [
    "?a > 1",
    "?c > 1 || ?a > 1",
    "?a > 1 || ?c > 1",
    "!(?c > 1 && ?a > 1)",
    "!(?a > 1 && ?c > 1)",
    "!(?c > 1 || ?a > 1)",
    "!BOUND(?c) || ?a = 1",
    "!(BOUND(?c) && ?a = 1)",
    "COALESCE(?c > 1, true)",
    "COALESCE(?c, ?a) > 1",
    "!COALESCE(BOUND(?c))",
    "IF(BOUND(?c), ?c > 1, ?a > 1)",
    "IF(?a > 1, ?c > 1, ?b > 1)",
    "IF(?a > 1, ?b > 1, ?c > 1)",
    "!IF(?a = 1, ?c > 1, ?b > 1)",
    "!IF(?a = 1, ?b > 1, ?c > 1)",
    // The engine reads flags without a value as none.
    "REGEX(STR(?a), \"\", ?c)",
    "REPLACE(STR(?a), \"a\", \"b\", ?c) != \"\"",
    "?a NOT IN (?c, 1)",
    "?a IN (?c, 1)",
    "?a IN (1, ?c)",
    "!(?c IN ())",
    "?a NOT IN ()",
    "EXISTS { ?b :r ?d FILTER(?d = ?c) }",
    "NOT EXISTS { ?b :r ?c }",
];

#[test]
fn conditions_that_need_a_match() {
    for e in NEED_C {
        // `BOUND` says nothing after the join.
        let after = match e {
            "BOUND(?c)" => String::new(),
            "IF(BOUND(?c), ?a = 1, false && ?c)" => "FILTER(?a = 1)".to_owned(),
            e => format!(
                "FILTER({})",
                e.replace("BOUND(?c) && ", "").replace("BOUND(?c)", "true")
            ),
        };
        becomes(
            &format!("SELECT * {{ ?a :p ?b OPTIONAL {{ ?b :q ?c }} FILTER({e}) }}"),
            &format!("SELECT * {{ ?a :p ?b {{ ?b :q ?c }} {after} }}"),
        );
    }
    for e in DO_NOT_NEED_C {
        stays(&format!(
            "SELECT * {{ ?a :p ?b OPTIONAL {{ ?b :q ?c }} FILTER({e}) }}"
        ));
    }
    // A caller could see that it is called less often.
    stays("SELECT * { ?a :p ?b OPTIONAL { ?b :q ?c } FILTER(?c > 1 && :f(?a)) }");
    stays("SELECT * { ?a :p ?b OPTIONAL { ?b :q ?c } FILTER(:f(?c)) }");
    stays("SELECT * { ?a :p ?b OPTIONAL { ?b :q ?c } BIND(:f(?a) AS ?d) FILTER(?c > 1) }");
    stays("SELECT * { ?a :p ?b OPTIONAL { SERVICE SILENT :s { ?b :q ?c } } FILTER(?c > 1) }");
}

/// Every function that counts as an error for a missing value is one.
#[test]
fn conditions_refuse_missing_values() {
    let graph = Graph::load_str("<http://ex/a> <http://ex/p> 1 .", "turtle").unwrap();
    let passes = |e: &str| {
        let q = format!(
            "PREFIX : <http://ex/> SELECT * {{ ?a :p ?b OPTIONAL {{ ?b :q ?c }} FILTER({e}) }}"
        );
        query(&graph, &q).unwrap().rows.len() == 1
    };
    for e in NEED_C {
        assert!(!passes(e), "{e}");
    }
    let functions = [
        "STR(?c)",
        "LANG(?c)",
        "LANGMATCHES(?c, \"en\")",
        "LANGMATCHES(\"en\", ?c)",
        "DATATYPE(?c)",
        "IRI(?c)",
        "ABS(?c)",
        "CEIL(?c)",
        "FLOOR(?c)",
        "ROUND(?c)",
        "CONCAT(?c)",
        "CONCAT(\"a\", ?c)",
        "CONCAT(?c, \"a\")",
        "SUBSTR(?c, 1)",
        "SUBSTR(\"abc\", ?c)",
        "SUBSTR(\"abc\", 1, ?c)",
        "STRLEN(?c)",
        "UCASE(?c)",
        "LCASE(?c)",
        "ENCODE_FOR_URI(?c)",
        "CONTAINS(?c, \"\")",
        "CONTAINS(\"a\", ?c)",
        "STRSTARTS(?c, \"\")",
        "STRSTARTS(\"a\", ?c)",
        "STRENDS(?c, \"\")",
        "STRENDS(\"a\", ?c)",
        "STRBEFORE(?c, \"\")",
        "STRBEFORE(\"a\", ?c)",
        "STRAFTER(?c, \"\")",
        "STRAFTER(\"a\", ?c)",
        "YEAR(?c)",
        "MONTH(?c)",
        "DAY(?c)",
        "HOURS(?c)",
        "MINUTES(?c)",
        "SECONDS(?c)",
        "TIMEZONE(?c)",
        "TZ(?c)",
        "STRLANG(?c, \"en\")",
        "STRLANG(\"a\", ?c)",
        "STRDT(?c, :d)",
        "STRDT(\"a\", ?c)",
        "isIRI(?c)",
        "isBLANK(?c)",
        "isLITERAL(?c)",
        "isNUMERIC(?c)",
        "TRIPLE(?c, :p, :o)",
        "TRIPLE(:s, ?c, :o)",
        "TRIPLE(:s, :p, ?c)",
        "SUBJECT(?c)",
        "PREDICATE(?c)",
        "OBJECT(?c)",
        "isTRIPLE(?c)",
        "LANGDIR(?c)",
        "hasLANG(?c)",
        "hasLANGDIR(?c)",
        "STRLANGDIR(?c, \"en\", \"ltr\")",
        "STRLANGDIR(\"a\", ?c, \"ltr\")",
        "STRLANGDIR(\"a\", \"en\", ?c)",
        "MD5(?c)",
        "SHA1(?c)",
        "SHA256(?c)",
        "SHA384(?c)",
        "SHA512(?c)",
        "REGEX(?c, \"\")",
        "REGEX(\"a\", ?c)",
        "REPLACE(?c, \"a\", \"b\")",
        "REPLACE(\"a\", ?c, \"b\")",
        "REPLACE(\"a\", \"a\", ?c)",
        "<http://www.w3.org/2001/XMLSchema#string>(?c)",
        "<http://www.w3.org/2001/XMLSchema#boolean>(?c)",
        "<http://www.w3.org/2001/XMLSchema#integer>(?c)",
        "<http://www.w3.org/2001/XMLSchema#dateTime>(?c)",
        "?c = ?c",
        "?c != ?c",
        "?c < 1",
        "?c >= 1",
        "sameTerm(?c, ?c)",
        "?c + 1",
        "1 - ?c",
        "?c * 0",
        "0 / ?c",
        "-?c",
        "!?c",
        "?c IN (?c)",
        "1 IN (?c)",
        "IF(?c, 1, 1)",
    ];
    for f in functions {
        let e = parse(&format!("SELECT * {{ FILTER({f}) }}"));
        let spargebra::Query::Select {
            pattern: GraphPattern::Project { inner, .. },
            ..
        } = &e
        else {
            panic!()
        };
        let GraphPattern::Filter { expr, .. } = &**inner else {
            panic!("{inner:?}")
        };
        let c = Variable::new("c").unwrap();
        let skipped = f.starts_with("RE") && !cfg!(feature = "regex")
            || !cfg!(feature = "digest") && (f.starts_with("MD") || f.starts_with("SHA"));
        assert!(fails(expr, &[&c]), "{f}");
        assert!(
            skipped || passes(&format!("COALESCE({f}, \"error\") = \"error\"")),
            "{f}"
        );
    }
}

#[test]
fn a_bound_variable_in_an_optional() {
    becomes(
        "SELECT * { ?d :r ?a OPTIONAL { ?a :p ?b OPTIONAL { ?b :q ?c } FILTER(BOUND(?c) && ?c != ?d) } }",
        "SELECT * { ?d :r ?a OPTIONAL { ?a :p ?b { ?b :q ?c } FILTER(?c != ?d) } }",
    );
    becomes(
        "SELECT * { ?d :r ?a OPTIONAL { ?a :p ?b OPTIONAL { ?b :q ?c } FILTER(BOUND(?c)) } }",
        "SELECT * { ?d :r ?a OPTIONAL { ?a :p ?b { ?b :q ?c } } }",
    );
}

#[test]
fn where_the_optional_stands() {
    for (before, after) in [
        ("SELECT * {", "?a :r ?d FILTER(?c > 1) }"),
        ("SELECT * { { ?d :r ?e } {", "} FILTER(?c > 1) }"),
        ("SELECT * { {", "} { ?d :r ?e } FILTER(?c > 1) }"),
        ("SELECT * { {", "} UNION { ?a :r ?c } FILTER(?c > 1) }"),
        ("SELECT * { { ?a :r ?c } UNION {", "} FILTER(?c > 1) }"),
        ("SELECT * { ?d :r ?e OPTIONAL {", "FILTER(?c > 1) } }"),
        (
            "SELECT * { ?d :r ?a OPTIONAL { ?a :r ?e {",
            "} FILTER(?c > ?d) } }",
        ),
        ("SELECT * { {", "} OPTIONAL { ?b :r ?d } FILTER(?c > 1) }"),
        ("SELECT * { {", "} MINUS { ?c :r ?b } FILTER(?c > 1) }"),
        ("SELECT * {", "BIND(?c + 1 AS ?d) FILTER(?c > 1) }"),
        (
            "SELECT * { { {",
            "FILTER(?a != ?b) } BIND(1 AS ?d) } FILTER(?c > 1) }",
        ),
        ("SELECT * { GRAPH ?g {", "} FILTER(?c > 1) }"),
        ("SELECT * { GRAPH :g {", "} FILTER(?c > 1) }"),
        ("SELECT * { { SELECT ?a ?c {", "} } FILTER(?c > 1) }"),
        (
            "SELECT * { { SELECT DISTINCT ?a ?c {",
            "} ORDER BY ?a } FILTER(?c > 1) }",
        ),
        (
            "SELECT * { { SELECT REDUCED ?a ?c {",
            "} } FILTER(?c > 1) }",
        ),
        (
            "SELECT ?a ?c (COUNT(*) AS ?n) {",
            "} GROUP BY ?a ?c HAVING(?c > 1)",
        ),
        ("ASK { { SELECT ?c {", "} GROUP BY ?c } FILTER(?c > 1) }"),
    ] {
        let q = |inner: &str| format!("{before} ?a :p ?b {inner} {after}");
        becomes(&q("OPTIONAL { ?b :q ?c }"), &q("{ ?b :q ?c }"));
    }
}

#[test]
fn where_it_must_stay() {
    for (before, after) in [
        // Something else can bind the variable.
        ("SELECT * {", "?c :r ?d FILTER(?c > 1) }"),
        ("SELECT * { ?c :r ?d {", "} FILTER(?c > 1) }"),
        (
            "SELECT * { ?d :r ?e OPTIONAL { ?e :r ?c } {",
            "} FILTER(?c > 1) }",
        ),
        ("SELECT * { {", "} OPTIONAL { ?b :r ?c } FILTER(?c > 1) }"),
        ("SELECT * { ?d :r ?c OPTIONAL {", "FILTER(?c > 1) } }"),
        (
            "SELECT * { { ?a :r ?c FILTER(?a != ?c) } {",
            "} FILTER(?c > 1) }",
        ),
        (
            "SELECT * { { SELECT DISTINCT ?c { ?a :r ?c } LIMIT 5 } {",
            "} FILTER(?c > 1) }",
        ),
        ("SELECT * { GRAPH ?c {", "} FILTER(?c > 1) }"),
        ("SELECT * {", "BIND(?b AS ?d) FILTER(?c > 1 || ?d = 1) }"),
        ("SELECT * { { VALUES ?c { 1 2 } } {", "} FILTER(?c > 1) }"),
        // Another variable of the same name.
        ("SELECT * { { SELECT ?a (1 AS ?x) {", "} } FILTER(?c > 1) }"),
        (
            "SELECT * { { SELECT ?a (COUNT(?c) AS ?n) {",
            "} GROUP BY ?a } FILTER(?c > 1) }",
        ),
        // Fewer solutions make a difference.
        (
            "SELECT * { { SELECT ?a ?c {",
            "} LIMIT 5 } FILTER(?c > 1) }",
        ),
        (
            "SELECT * { { SELECT ?a ?c {",
            "} OFFSET 5 } FILTER(?c > 1) }",
        ),
        ("SELECT (COUNT(?c) AS ?n) {", "} HAVING(?n > 1)"),
        ("SELECT * { ?d :r ?a MINUS {", "} FILTER(?c > 1) }"),
        ("SELECT * { ?a :r ?d LATERAL {", "} FILTER(?c > 1) }"),
        ("SELECT * { SERVICE :s {", "} FILTER(?c > 1) }"),
        // The condition does not decide which solutions of the left side there are.
        ("SELECT * {", "OPTIONAL { ?a :r ?d FILTER(?c > 1) } }"),
    ] {
        let q = format!("{before} ?a :p ?b OPTIONAL {{ ?b :q ?c }} {after}");
        let q = parse(&q);
        let new = text(&rewrite_query_ref(&q).unwrap_or_else(|| q.clone()));
        assert_eq!(
            new.matches("OPTIONAL").count(),
            text(&q).matches("OPTIONAL").count(),
            "{new}"
        );
    }
}

/// The solutions without a match are refused, whatever the match binds.
#[test]
fn the_match_can_lack_the_variable() {
    for inner in [
        "{ ?b :q ?c } UNION { ?b :r ?d }",
        "VALUES (?b ?c) { (1 UNDEF) }",
        "?b :q ?d BIND(1 / ?d AS ?c)",
    ] {
        let q = |s: &str| format!("SELECT * {{ ?a :p ?b {s} FILTER(?c > 1) }}");
        becomes(
            &q(&format!("OPTIONAL {{ {inner} }}")),
            &q(&format!("{{ {inner} }}")),
        );
    }
}

#[test]
fn several_optionals() {
    // The condition of the OPTIONAL stays a condition.
    becomes(
        "SELECT * { ?a :p ?b OPTIONAL { ?b :q ?c FILTER(?c != ?a) } FILTER(?c > 1) }",
        "SELECT * { { ?a :p ?b { ?b :q ?c } FILTER(?c != ?a) } FILTER(?c > 1) }",
    );
    // Only one of them is needed.
    becomes(
        "SELECT * { ?a :p ?b OPTIONAL { ?b :q ?c } OPTIONAL { ?b :r ?d } FILTER(?c > 1) }",
        "SELECT * { ?a :p ?b { ?b :q ?c } OPTIONAL { ?b :r ?d } FILTER(?c > 1) }",
    );
    becomes(
        "SELECT * { ?a :p ?b OPTIONAL { ?b :r ?d } OPTIONAL { ?b :q ?c } FILTER(?c > 1) }",
        "SELECT * { { ?a :p ?b OPTIONAL { ?b :r ?d } } { ?b :q ?c } FILTER(?c > 1) }",
    );
    becomes(
        "SELECT * { ?a :p ?b OPTIONAL { ?b :r ?d } OPTIONAL { ?b :q ?c } FILTER(?c > ?d) }",
        "SELECT * { ?a :p ?b { ?b :r ?d } { ?b :q ?c } FILTER(?c > ?d) }",
    );
    // Both can bind it, so each solution without the first match can have the second.
    stays("SELECT * { ?a :p ?b OPTIONAL { ?b :r ?c } OPTIONAL { ?b :q ?c } FILTER(?c > 1) }");
    // The inner one can match only where the outer one does.
    becomes(
        "SELECT * { ?a :p ?b OPTIONAL { ?b :r ?d OPTIONAL { ?d :q ?c } } FILTER(?c > 1) }",
        "SELECT * { ?a :p ?b { ?b :r ?d { ?d :q ?c } } FILTER(?c > 1) }",
    );
    becomes(
        "SELECT * { ?a :p ?b OPTIONAL { ?b :r ?d OPTIONAL { ?d :q ?c } } FILTER(?d > 1) }",
        "SELECT * { ?a :p ?b { ?b :r ?d OPTIONAL { ?d :q ?c } } FILTER(?d > 1) }",
    );
}

/// The time of the pass must not grow faster than the query.
#[test]
fn long_queries_are_left_alone() {
    // The condition reads this many variables.
    let q = |n: usize, optional: &str| {
        let sum: String = (1..n).map(|i| format!(" + ?x{i}")).collect();
        format!("SELECT * {{ ?a :p ?b {optional} {{ ?b :q ?c }} FILTER(?c{sum} > 1) }}")
    };
    becomes(&q(16, "OPTIONAL"), &q(16, ""));
    stays(&q(17, "OPTIONAL"));
    for part in [
        ":a :p :b . ".repeat(MAX_PARTS),
        format!("VALUES ?d {{ {} }}", "1 ".repeat(MAX_PARTS)),
        "{ ?d :p ?e } UNION ".repeat(MAX_PARTS / 4) + "{ ?d :p ?e }",
    ] {
        stays(&format!(
            "SELECT * {{ {part} OPTIONAL {{ ?b :q ?c }} FILTER(?c > 1) }}"
        ));
    }
    // One more side than the pass looks at.
    let side = "{ ?a :p ?b OPTIONAL { ?b :q ?c } }";
    let sides = vec![side; MAX_OPTIONALS + 1].join(" UNION ");
    let new = rewrite_query(parse(&format!("SELECT * {{ {sides} FILTER(?c > 1) }}")));
    assert_eq!(text(&new).matches("OPTIONAL").count(), 1);
}

#[test]
fn other_functions_can_be_called_less_often() {
    for call in ["RAND()", "NOW()", "UUID()"] {
        let q = |s: &str| {
            format!("SELECT * {{ ?a :p ?b {s} {{ ?b :q ?c }} BIND({call} AS ?d) FILTER(?c > 1) }}")
        };
        becomes(&q("OPTIONAL"), &q(""));
    }
}
