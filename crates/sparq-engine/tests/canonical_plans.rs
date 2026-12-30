//! A value without a timezone must act as its UTC twin in every query plan.
//! The same queries run over mixed data with the canonical rules and over
//! data with explicit offsets with the default rules.
#![cfg(feature = "canonical-answers")]
use sparq_core::Graph;
use sparq_engine::{query_with_budget, QueryBudget};

/// `SPARQ_FULL_DIFFERENTIALS` runs every combination of the large data. The suites after a merge
/// set it. Without it the combinations take turns there; the small data always runs all of them.
fn full_differentials() -> bool {
    std::env::var_os("SPARQ_FULL_DIFFERENTIALS").is_some_and(|v| !v.is_empty())
}

fn data(subjects: usize, explicit: bool) -> Graph {
    let mut state: u64 = 88172645463325252;
    let mut next = |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    let zone = |z: &'static str| if z.is_empty() && explicit { "Z" } else { z };
    let mut text = String::from("@prefix x: <http://www.w3.org/2001/XMLSchema#> . @prefix e: <urn:e:> .\n");
    for i in 0..subjects {
        for p in ["p", "q"] {
            let (day, hour, minute) = (1 + next(3), next(24), next(2) * 30);
            let z = zone(["", "", "Z", "+05:00", "-03:30", "+14:00"][next(6) as usize]);
            text += &format!("e:s{i} e:{p} \"2020-01-0{day}T{hour:02}:{minute:02}:00{z}\"^^x:dateTime .\n");
            let z = zone(["", "Z", "+05:00", "-10:00"][next(4) as usize]);
            text += &format!("e:s{i} e:{p}d \"2020-01-0{day}{z}\"^^x:date .\n");
        }
        text += &format!("e:s{i} e:k {} ; e:t e:C .\n", next(subjects as u64 / 8 + 1));
    }
    Graph::load_str(&text, "turtle").unwrap()
}

/// `P` and `Q` are replaced by the two properties, `#1` and `#2` by constants.
const SHAPES: &[&str] = &[
    "SELECT ?a ?b { ?a e:P ?x . ?b e:Q ?y FILTER(?x = ?y) }",
    "SELECT ?a ?b { ?a e:t e:C ; e:P ?x . ?b e:Q ?y . FILTER(?y = ?x && ?a != ?b) }",
    "SELECT ?a ?b { ?a e:k ?k ; e:P ?x . ?b e:k ?k ; e:Q ?y FILTER(?x < ?y) }",
    "SELECT ?a ?b { ?a e:k ?k ; e:P ?x . ?b e:k ?k ; e:Q ?y FILTER(?x >= ?y) }",
    "SELECT (COUNT(*) AS ?n) { SELECT ?a ?b { ?a e:P ?x . ?b e:Q ?y FILTER(?x = ?y) } LIMIT 3 }",
    "SELECT (COUNT(*) AS ?n) { SELECT ?a ?b { ?a e:P ?x . ?b e:Q ?y FILTER(?x = ?y) } LIMIT 100000 }",
    "SELECT (COUNT(*) AS ?n) { SELECT ?a ?b { ?a e:P ?x . ?b e:Q ?y FILTER(?x = ?y && ?x = #1) } LIMIT 1 }",
    "SELECT ?a { ?a e:P ?x FILTER(?x > #1) }",
    "SELECT ?a { ?a e:P ?x FILTER(?x = #1) }",
    "SELECT ?a { ?a e:P ?x FILTER(?x != #1) }",
    "SELECT ?a { ?a e:P ?x FILTER(?x >= #1 && ?x < #2) }",
    "SELECT ?a { ?a e:P ?x FILTER(?x IN (#1, #2)) }",
    "SELECT ?a { ?a e:P ?x FILTER(?x NOT IN (#1, #2)) }",
    "SELECT ?a { ?a e:P ?x . ?a e:t e:C FILTER(#1 < ?x) } ORDER BY ?a LIMIT 17",
    "SELECT ?a { ?a e:t e:C FILTER EXISTS { ?a e:P ?x . ?a e:Q ?y FILTER(?x < ?y) } }",
    "SELECT ?a { ?a e:P ?x FILTER NOT EXISTS { ?b e:Q ?y FILTER(?x < ?y) } }",
    "SELECT ?a { ?a e:P ?x FILTER NOT EXISTS { ?b e:Q ?y FILTER(?x = ?y) } }",
    "SELECT ?a { ?a e:P ?x FILTER EXISTS { ?b e:Q ?y FILTER(?x = ?y) } }",
    "SELECT ?a { ?a e:k ?k ; e:P ?x MINUS { ?b e:k ?k ; e:Q ?y FILTER(?y < #1) } }",
    "SELECT ?a ?b { ?a e:k ?k ; e:P ?x OPTIONAL { ?b e:k ?k ; e:Q ?y FILTER(?x < ?y) } }",
    "SELECT ?a ?b { ?a e:P ?x OPTIONAL { ?b e:Q ?y FILTER(?x = ?y) } }",
    "SELECT ?a { ?a e:P ?x . OPTIONAL { ?b e:Q ?y FILTER(?y > ?x) } FILTER(!BOUND(?b)) }",
    "SELECT ?k (COUNT(*) AS ?n) { ?a e:k ?k ; e:P ?x ; e:Q ?y FILTER(?x <= ?y) } GROUP BY ?k",
    "SELECT (COUNT(*) AS ?n) { ?a e:P ?x FILTER(?x < #2) }",
    "SELECT ?k ?eq { { SELECT ?k (MAX(?x) AS ?m) (MIN(?y) AS ?w) { ?a e:k ?k ; e:P ?x ; e:Q ?y } GROUP BY ?k } BIND(?m < ?w AS ?eq) }",
    "SELECT ?a { ?a e:P ?x . { SELECT (MAX(?y) AS ?m) { ?z e:P ?y } } FILTER(?x = ?m) }",
    "SELECT ?a (IF(?x < ?y, 1, 2) AS ?r) { ?a e:P ?x ; e:Q ?y }",
    "SELECT ?a { ?a e:P ?x ; e:Q ?y FILTER(COALESCE(?x = ?y, false) || ?x > #1) }",
    "SELECT DISTINCT ?k { ?a e:k ?k . ?a e:P ?x FILTER(?x > #2) }",
    "SELECT ?a { VALUES ?v { #1 #2 } ?a e:P ?x FILTER(?x = ?v) }",
    "SELECT ?a { { ?a e:P ?x FILTER(?x < #1) } UNION { ?a e:Q ?x FILTER(?x < #1) } }",
    "SELECT ?k { ?a e:k ?k ; e:P ?x } GROUP BY ?k HAVING(MIN(?x) < #1)",
    "SELECT ?a { ?a e:P ?x FILTER(!(?x < #1)) }",
    "SELECT ?a { ?a e:P ?x . FILTER EXISTS { ?a e:t ?c FILTER(?x < #1) } }",
    "SELECT ?a ?b { ?a e:k ?k ; e:P ?x . ?b e:k ?k ; e:Q ?y FILTER(?x = ?y) }",
];

fn rows(graph: &Graph, query: &str, budget: &QueryBudget) -> Vec<String> {
    let result = query_with_budget(graph, query, budget).unwrap_or_else(|e| panic!("{query}: {e}"));
    let mut rows: Vec<_> = result.rows.iter().map(|r| format!("{r:?}")).collect();
    rows.sort();
    rows
}

#[test]
fn every_plan_reads_a_missing_timezone_as_utc() {
    let canonical = QueryBudget { canonical_answers: true, ..Default::default() };
    let strict = QueryBudget { strict_numeric_capacity: true, ..canonical.clone() };
    // Each constant with its spelling for the data with explicit offsets.
    let cases = [
        ("p", "q", ["2020-01-02T03:00:00Z", "2020-01-02T12:30:00Z"], "", "dateTime"),
        ("p", "q", ["2020-01-02T03:00:00", "2020-01-02T12:30:00"], "Z", "dateTime"),
        ("pd", "qd", ["2020-01-02", "2020-01-03"], "Z", "date"),
        ("pd", "qd", ["2020-01-02Z", "2020-01-03+05:00"], "", "date"),
    ];
    let mut default_rules_differ = 0;
    for subjects in [40, 300] {
        let (mixed, explicit) = (data(subjects, false), data(subjects, true));
        for (case, (p, q, constants, offset, datatype)) in cases.into_iter().enumerate() {
            for (i, shape) in SHAPES.iter().enumerate() {
                if subjects > 40 && i % cases.len() != case && !full_differentials() {
                    continue;
                }
                let text = |offset: &str| {
                    let constant = |i: usize| format!("\"{}{offset}\"^^x:{datatype}", constants[i]);
                    let body = shape
                        .replace("e:P", &format!("e:{p}"))
                        .replace("e:Q", &format!("e:{q}"))
                        .replace("#1", &constant(0))
                        .replace("#2", &constant(1));
                    format!("PREFIX x: <http://www.w3.org/2001/XMLSchema#> PREFIX e: <urn:e:> {body}")
                };
                let query = text("");
                let expected = rows(&explicit, &text(offset), &QueryBudget::default());
                assert!(rows(&mixed, &query, &canonical) == expected, "{query}");
                assert!(rows(&mixed, &query, &strict) == expected, "strict: {query}");
                default_rules_differ += usize::from(rows(&mixed, &query, &QueryBudget::default()) != expected);
            }
        }
    }
    // The data must reach the comparisons that the default rules leave undecided.
    assert!(default_rules_differ > SHAPES.len(), "{default_rules_differ}");
}

#[test]
fn equality_decides_by_kind_of_value() {
    let graph = Graph::load_str("", "turtle").unwrap();
    let canonical = QueryBudget { canonical_answers: true, ..Default::default() };
    for (expression, expected) in [
        ("<urn:a> = 'a'^^<urn:t>", Some("false")),
        ("<urn:a> != 'a'^^<urn:t>", Some("true")),
        ("BNODE() = 'a'^^<urn:t>", Some("false")),
        ("'a'^^<urn:t> = 'a'^^<urn:t>", Some("true")),
        ("'a'^^<urn:t> = 'b'^^<urn:t>", None),
        ("'a'^^<urn:t> = 1", None),
        ("1 IN ('a'^^<urn:t>, 1)", Some("true")),
        ("1 = 'a'", Some("false")),
        ("true != '1'", Some("true")),
        ("'a' = 'a'@en", Some("false")),
        ("'x'^^x:double = 'a'", None),
        ("'NaN'^^x:double = 'a'", Some("false")),
        ("'123456789012-01-01'^^x:date = 'a'", Some("false")),
        ("'2020-01-01'^^x:date = '2020-01-01T00:00:00'^^x:dateTime", Some("false")),
        ("'2020-01-01T00:00:00Z'^^x:dateTimeStamp = 1", None),
        ("'a'^^x:token = 'a'", None),
        ("'a'@en--ltr = 'a'@en", None),
        ("1 < 'a'", None),
        ("TRIPLE(<urn:a>, <urn:b>, 1) = TRIPLE(<urn:c>, <urn:b>, 1.0)", Some("false")),
        ("TRIPLE(<urn:a>, <urn:b>, 1) = TRIPLE(<urn:a>, <urn:b>, 'a')", Some("false")),
        ("TRIPLE(<urn:a>, <urn:b>, 1) = TRIPLE(<urn:c>, <urn:b>, 'a'^^<urn:t>)", None),
        ("'a'@en = 'a'@EN", Some("true")),
        ("'a'@en < 'b'@en", None),
    ] {
        let query = format!("PREFIX x: <http://www.w3.org/2001/XMLSchema#> SELECT (({expression}) AS ?v) {{}}");
        let result = query_with_budget(&graph, &query, &canonical).unwrap();
        let value = result.rows[0][0].as_ref().map(|t| match t {
            oxrdf::Term::Literal(l) => l.value().to_string(),
            other => other.to_string(),
        });
        assert_eq!(value.as_deref(), expected, "{expression}");
    }
}
