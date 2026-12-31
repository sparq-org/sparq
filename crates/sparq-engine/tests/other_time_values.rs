//! Durations, times of day and Gregorian values such as `xsd:gYear` compare by value, not by
//! their text: in filters, in joins on `=`, and in ORDER BY, MIN and MAX.

use sparq_core::Graph;
use sparq_engine::query;

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

fn graph(triples: &str) -> Graph {
    let prefixes = "@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . ";
    Graph::load_str(&format!("{prefixes}{triples}"), "turtle").unwrap()
}

/// The rows of a query as text, with unbound cells as `-`.
fn rows(graph: &Graph, text: &str) -> Vec<String> {
    let result = query(graph, &format!("{PREFIXES}{text}")).unwrap();
    let cell = |c: &Option<oxrdf::Term>| match c {
        Some(oxrdf::Term::Literal(l)) => l.value().to_owned(),
        Some(oxrdf::Term::NamedNode(n)) => n.as_str().replace("http://ex/", ""),
        Some(other) => other.to_string(),
        None => "-".to_owned(),
    };
    result.rows.iter().map(|row| row.iter().map(cell).collect::<Vec<_>>().join(" ")).collect()
}

/// `true`, `false`, or `-` for an error. The operands are constants, then stored values.
fn ask(a: &str, op: &str, b: &str) -> String {
    let constants = rows(&graph(""), &format!("SELECT (({a} {op} {b}) AS ?x) {{}}"));
    let stored = graph(&format!(":s :a {a} ; :b {b} ."));
    let bound = rows(&stored, &format!("SELECT ((?a {op} ?b) AS ?x) {{ :s :a ?a ; :b ?b }}"));
    assert_eq!(constants, bound, "{a} {op} {b}");
    let kept = rows(&stored, &format!("SELECT ?s {{ ?s :a ?a ; :b ?b FILTER(?a {op} ?b) }}"));
    assert_eq!(kept.len(), usize::from(bound[0] == "true"), "{a} {op} {b}");
    bound[0].clone()
}

#[test]
fn operators_compare_values() {
    for (a, b) in [
        (r#""PT60M"^^xsd:duration"#, r#""PT1H"^^xsd:duration"#),
        (r#""P12M"^^xsd:yearMonthDuration"#, r#""P1Y"^^xsd:duration"#),
        (r#""PT24H"^^xsd:dayTimeDuration"#, r#""P1D"^^xsd:dayTimeDuration"#),
        (r#""13:00:00Z"^^xsd:time"#, r#""14:00:00+01:00"^^xsd:time"#),
        (r#""2024Z"^^xsd:gYear"#, r#""2024+00:00"^^xsd:gYear"#),
    ] {
        let found = ["=", "!=", "<", "<=", ">", ">="].map(|op| ask(a, op, b));
        assert_eq!(found, ["true", "false", "false", "true", "false", "true"], "{a} {b}");
        assert_eq!(rows(&graph(""), &format!("SELECT ({a} IN (1, {b}) AS ?x) {{}}")), ["true"], "{a} {b}");
    }
    for (a, b) in [
        (r#""PT40M"^^xsd:duration"#, r#""PT1H"^^xsd:duration"#),
        (r#""P2M"^^xsd:yearMonthDuration"#, r#""P1Y"^^xsd:yearMonthDuration"#),
        (r#""PT9H"^^xsd:dayTimeDuration"#, r#""PT10H"^^xsd:dayTimeDuration"#),
        (r#""14:00:00+01:00"^^xsd:time"#, r#""13:30:00Z"^^xsd:time"#),
        (r#""-0002"^^xsd:gYear"#, r#""-0001"^^xsd:gYear"#),
    ] {
        let found = ["=", "!=", "<", "<=", ">", ">="].map(|op| ask(a, op, b));
        assert_eq!(found, ["false", "true", "true", "true", "false", "false"], "{a} {b}");
    }
}

#[test]
fn pairs_without_an_order_are_errors() {
    let (month, days) = (r#""P1M"^^xsd:duration"#, r#""P30D"^^xsd:duration"#);
    let found = ["=", "!=", "<", "<=", ">", ">="].map(|op| ask(month, op, days));
    assert_eq!(found, ["false", "true", "-", "-", "-", "-"]);
    for (a, b) in [
        // A time zone against none, two kinds of values, and malformed literals.
        (r#""13:00:00Z"^^xsd:time"#, r#""13:00:00"^^xsd:time"#),
        (r#""2024"^^xsd:gYear"#, r#""2024-01"^^xsd:gYearMonth"#),
        (r#""PT0S"^^xsd:duration"#, r#""00:00:00"^^xsd:time"#),
        (r#""P1"^^xsd:duration"#, r#""P1D"^^xsd:duration"#),
        (r#""25:00:00"^^xsd:time"#, r#""26:00:00"^^xsd:time"#),
        (r#""P1D"^^xsd:yearMonthDuration"#, r#""P1D"^^xsd:duration"#),
    ] {
        for op in ["=", "!=", "<", ">="] {
            assert_eq!(ask(a, op, b), "-", "{a} {op} {b}");
        }
        assert_eq!(ask(a, "=", a), "true", "{a}");
    }
}

/// Values and other spellings of them, on both sides of an equality join. Every plan has to
/// look at the value: the pairs share no text.
#[test]
fn joins_on_equality_compare_values() {
    let mut triples = String::new();
    for n in 0..300 {
        let (hours, minutes) = (n / 60, n % 60);
        triples += &format!(
            ":a{n} :left \"PT{n}M\"^^xsd:duration ; :from \"{hours:02}:{minutes:02}:00Z\"^^xsd:time .
             :b{n} :right \"PT{seconds}S\"^^xsd:dayTimeDuration ; :to \"{later:02}:{minutes:02}:00+02:00\"^^xsd:time .\n",
            seconds = n * 60,
            later = hours + 2,
        );
    }
    let g = graph(&triples);
    for (left, right) in [(":left", ":right"), (":from", ":to")] {
        let count = |body: String| rows(&g, &format!("SELECT (COUNT(*) AS ?n) {{ {body} }}"));
        assert_eq!(count(format!("?a {left} ?x . ?b {right} ?y FILTER(?x = ?y)")), ["300"]);
        assert_eq!(count(format!("?a {left} ?x FILTER EXISTS {{ ?b {right} ?y FILTER(?x = ?y) }}")), ["300"]);
        assert_eq!(count(format!("?a {left} ?x FILTER NOT EXISTS {{ ?b {right} ?y FILTER(?x = ?y) }}")), ["0"]);
        assert_eq!(count(format!("?a {left} ?x OPTIONAL {{ ?b {right} ?y FILTER(?x = ?y) }} FILTER(!BOUND(?b))")), ["0"]);
    }
    assert_eq!(rows(&g, "SELECT ?a { ?a :left ?x FILTER(?x = \"PT2H5M\"^^xsd:duration) }"), ["a125"]);
    assert_eq!(rows(&g, "SELECT ?b { ?b :right ?x FILTER(\"PT2H5M\"^^xsd:duration = ?x) }"), ["b125"]);
    assert_eq!(rows(&g, "SELECT ?a { ?a :from ?x FILTER(?x IN (\"04:05:00+02:00\"^^xsd:time)) }"), ["a125"]);
}

/// Few rows and many take different paths to the same order.
#[test]
fn results_are_ordered_by_value() {
    for size in [20usize, 600] {
        let minutes = |n: usize| (n * 7919) % size;
        let triples: String = (0..size)
            .map(|n| {
                let m = minutes(n);
                // Hours where they fit, so that the text says nothing about the order.
                let text = if m % 60 == 0 { format!("PT{}H", m / 60) } else { format!("PT{m}M") };
                format!(":s{n} :takes \"{text}\"^^xsd:duration ; :kind :k{} .\n", n % 2)
            })
            .collect();
        let g = graph(&triples);
        let expected = |keep: &dyn Fn(usize) -> bool| {
            let mut all: Vec<_> = (0..size).filter(|n| keep(*n)).map(|n| (minutes(n), n)).collect();
            all.sort();
            all.into_iter().map(|(_, n)| format!("s{n}")).collect::<Vec<_>>()
        };
        let all = expected(&|_| true);
        assert_eq!(rows(&g, "SELECT ?s { ?s :takes ?d } ORDER BY ?d"), all);
        assert_eq!(rows(&g, "SELECT ?s { ?s :takes ?d } ORDER BY ?d LIMIT 7"), all[..7]);
        assert_eq!(rows(&g, "SELECT ?s { ?s :takes ?d } ORDER BY DESC(?d) LIMIT 3").len(), 3);
        assert_eq!(rows(&g, "SELECT ?s { ?s :takes ?d } ORDER BY DESC(?d) LIMIT 1"), all[size - 1..]);
        assert_eq!(rows(&g, "SELECT ?s { ?s :takes ?d BIND(COALESCE(?d) AS ?e) } ORDER BY ?e"), all);
        let first = |s: &str| rows(&g, &format!("SELECT ?d {{ :{s} :takes ?d }}")).remove(0);
        for (kind, rest) in [("k0", 0), ("k1", 1)] {
            let members = expected(&|n| n % 2 == rest);
            let (low, high) = (first(&members[0]), first(&members[members.len() - 1]));
            let found = rows(&g, &format!("SELECT (MIN(?d) AS ?a) (MAX(?d) AS ?b) {{ ?s :takes ?d ; :kind :{kind} }}"));
            assert_eq!(found, [format!("{low} {high}")]);
        }
    }
}

/// Values of one kind stay together, before the literals that only have a text.
#[test]
fn a_column_of_many_kinds_keeps_a_total_order() {
    let values = [
        r#""b""#,
        r#""23:00:00-01:00"^^xsd:time"#,
        r#""23:30:00Z"^^xsd:time"#,
        r#""-0002"^^xsd:gYear"#,
        r#""2024"^^xsd:gYear"#,
        r#""P1M"^^xsd:duration"#,
        r#""PT800H"^^xsd:duration"#,
        r#""P1"^^xsd:duration"#,
        r#""noon"^^xsd:time"#,
    ];
    let expected = ["b", "23:30:00Z", "23:00:00-01:00", "-0002", "2024", "P1M", "PT800H", "P1", "noon"];
    for copies in [1, 40] {
        let triples: String = (0..copies * values.len())
            .map(|n| format!(":s{n} :v {} .\n", values[(n * 4) % values.len()]))
            .collect();
        let mut found = rows(&graph(&triples), "SELECT ?v { ?s :v ?v } ORDER BY ?v");
        assert_eq!(found.len(), copies * values.len());
        found.dedup();
        assert_eq!(found, expected);
    }
}
