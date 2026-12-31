//! Integers beyond 64 bits stay exact `xsd:integer` values, up to 128 bits.
//!
//! XPath gives `xsd:integer` no upper bound and lets an implementation choose one of at least 18
//! digits. Beyond 128 bits a sum is a double here.

use sparq_core::Graph;
use sparq_engine::{QueryBudget, QueryResult, query, query_with_budget};

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

/// `5^integer` for `"5"^^xsd:integer`, `-` for no value.
fn shown(result: &QueryResult) -> Vec<String> {
    let cell = |term: &Option<oxrdf::Term>| {
        term.as_ref().map_or("-".to_owned(), |term| {
            term.to_string().replace("^^<http://www.w3.org/2001/XMLSchema#", "^").replace(['"', '>'], "")
        })
    };
    result.rows.iter().map(|row| row.iter().map(cell).collect::<Vec<_>>().join(" ")).collect()
}

fn check(cases: &[(&str, &str)]) {
    check_with(cases, &QueryBudget::unlimited());
}

fn check_with(cases: &[(&str, &str)], budget: &QueryBudget) {
    let query = |graph: &Graph, body: &str| {
        shown(&query_with_budget(graph, body, budget).unwrap_or_else(|e| panic!("{body}: {e}")))
    };
    for (expression, expected) in cases {
        let body = format!("{PREFIXES}SELECT ({expression} AS ?r) {{}}");
        assert_eq!(query(&Graph::new(), &body), [*expected], "{expression}");
        // The same operation with a number from the data. In quotes it is a text.
        let numbers: Vec<&str> = expression
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .filter(|n| n.len() > 18 && !n.contains('.') && !expression.contains('"'))
            .collect();
        if let [first, ..] = numbers[..] {
            let graph = Graph::load_str(&format!("<http://ex/s> <http://ex/p> {first} ."), "turtle").unwrap();
            let body = format!("{PREFIXES}SELECT ({} AS ?r) {{ ?s :p ?v }}", expression.replacen(first, "?v", 1));
            assert_eq!(query(&graph, &body), [*expected], "{body}");
        }
    }
}

#[test]
fn arithmetic_is_exact() {
    check(&[
        ("9223372036854775807 + 1", "9223372036854775808^integer"),
        ("9223372036854775808 + 1", "9223372036854775809^integer"),
        ("1 + 9223372036854775808", "9223372036854775809^integer"),
        ("-9223372036854775808 - 1", "-9223372036854775809^integer"),
        ("9223372036854775808 - 1", "9223372036854775807^integer"),
        ("9223372036854775807 * 9223372036854775807", "85070591730234615847396907784232501249^integer"),
        ("99999999999999999999 * -3", "-299999999999999999997^integer"),
        ("-(9223372036854775808)", "-9223372036854775808^integer"),
        ("-(-9223372036854775807 - 1)", "9223372036854775808^integer"),
        ("+(99999999999999999999)", "99999999999999999999^integer"),
        // Division gives a decimal, and a decimal operand too.
        ("9223372036854775808 / 2", "4611686018427387904.0^decimal"),
        ("9223372036854775808 + 0.5", "9223372036854775808.5^decimal"),
        ("9223372036854775808 + 1e0", "9.223372036854776E18^double"),
        ("9223372036854775808 / 0", "-"),
    ]);
}

#[test]
fn a_result_beyond_128_bits_is_a_double() {
    check(&[
        ("170141183460469231731687303715884105727 + 0", "170141183460469231731687303715884105727^integer"),
        ("170141183460469231731687303715884105727 + 1", "1.7014118346046923E38^double"),
        ("170141183460469231731687303715884105727 * 2", "3.402823669209385E38^double"),
    ]);
}

#[test]
fn numeric_functions_keep_the_type() {
    check(&[
        ("ABS(-9223372036854775807 - 1)", "9223372036854775808^integer"),
        ("ABS(-99999999999999999999)", "99999999999999999999^integer"),
        ("CEIL(99999999999999999999)", "99999999999999999999^integer"),
        ("FLOOR(99999999999999999999)", "99999999999999999999^integer"),
        ("ROUND(99999999999999999999)", "99999999999999999999^integer"),
        ("SUBSTR(\"abc\", -99999999999999999999, 100000000000000000001)", "a"),
        ("SUBSTR(\"abc\", 9223372036854775807 + 1)", ""),
    ]);
}

#[test]
fn casts_reach_large_integers() {
    check(&[
        ("xsd:integer(\"99999999999999999999\")", "99999999999999999999^integer"),
        ("xsd:integer(99999999999999999999)", "99999999999999999999^integer"),
        ("xsd:integer(\"-9223372036854775809\")", "-9223372036854775809^integer"),
        ("xsd:integer(\"170141183460469231731687303715884105728\")", "-"),
        ("xsd:integer(99999999999999999999.9)", "99999999999999999999^integer"),
        ("xsd:integer(-99999999999999999999.9)", "-99999999999999999999^integer"),
        ("xsd:integer(1e20)", "100000000000000000000^integer"),
        ("xsd:integer(xsd:float(1e20))", "100000002004087734272^integer"),
        ("xsd:integer(-1.7014118346046923e38)", "-170141183460469231731687303715884105728^integer"),
        ("xsd:integer(1.7014118346046923e38)", "-"),
        ("xsd:integer(1e39)", "-"),
        ("xsd:integer(\"INF\"^^xsd:double)", "-"),
        ("xsd:integer(\"NaN\"^^xsd:double)", "-"),
        ("xsd:string(99999999999999999999 + 1)", "100000000000000000000"),
        ("STR(99999999999999999999 + 1)", "100000000000000000000"),
        ("xsd:decimal(99999999999999999999)", "99999999999999999999.0^decimal"),
        ("xsd:double(99999999999999999999 + 1)", "100000000000000000000.0^double"),
        ("xsd:boolean(99999999999999999999)", "true^boolean"),
    ]);
}

#[test]
fn comparisons_see_every_digit() {
    check(&[
        ("99999999999999999999 + 1 = 100000000000000000000", "true^boolean"),
        ("99999999999999999999 + 1 = 100000000000000000001", "false^boolean"),
        ("99999999999999999999 < 100000000000000000000", "true^boolean"),
        ("99999999999999999999 = 99999999999999999999.0", "true^boolean"),
        ("9223372036854775807 + 1 > 9223372036854775807", "true^boolean"),
        ("isNumeric(99999999999999999999 + 1)", "true^boolean"),
        ("DATATYPE(9223372036854775807 + 1) = xsd:integer", "true^boolean"),
        ("IF(99999999999999999999, 1, 2)", "1^integer"),
        ("sameTerm(9223372036854775807 + 1, 9223372036854775808)", "true^boolean"),
    ]);
}

const DATA: &str = "@prefix : <http://ex/> .
:a :p 9223372036854775807 ; :q 1 .
:b :p 9223372036854775807 ; :q 2 .
:c :p 9223372036854775809 ; :q 3 .";

fn answers(body: &str) -> Vec<String> {
    let graph = Graph::load_str(DATA, "turtle").unwrap();
    shown(&query(&graph, &format!("{PREFIXES}{body}")).unwrap_or_else(|e| panic!("{body}: {e}")))
}

#[test]
fn sums_and_means_are_exact() {
    assert_eq!(
        answers("SELECT (SUM(?v) AS ?sum) (AVG(?v) AS ?avg) { ?s :p ?v }"),
        ["27670116110564327423^integer 9223372036854775807.666666666666666667^decimal"]
    );
    assert_eq!(answers("SELECT (SUM(DISTINCT ?v) AS ?sum) { ?s :p ?v }"), ["18446744073709551616^integer"]);
    // Leaves 64 bits on the way, and comes back.
    assert_eq!(
        answers("SELECT (SUM(?v) AS ?sum) { VALUES ?v { 9223372036854775807 1 -9223372036854775807 } }"),
        ["1^integer"]
    );
    assert_eq!(
        answers("SELECT ?o (SUM(?v) AS ?sum) { ?s :p ?v ; :q ?q BIND (?q > 2 AS ?o) } GROUP BY ?o ORDER BY ?o"),
        ["false^boolean 18446744073709551614^integer", "true^boolean 9223372036854775809^integer"]
    );
    assert_eq!(
        answers("SELECT (MIN(?v + ?q) AS ?min) (MAX(?v + ?q) AS ?max) { ?s :p ?v ; :q ?q }"),
        ["9223372036854775808^integer 9223372036854775812^integer"]
    );
}

#[test]
fn computed_large_integers_join_group_and_sort_by_value() {
    assert_eq!(
        answers("SELECT ?q (?v + ?q AS ?r) { ?s :p ?v ; :q ?q } ORDER BY DESC(?r)"),
        [
            "3^integer 9223372036854775812^integer",
            "2^integer 9223372036854775809^integer",
            "1^integer 9223372036854775808^integer"
        ]
    );
    // The sum for :b is the value of :c.
    assert_eq!(
        answers("SELECT ?t { :b :p ?v ; :q ?q BIND (?v + ?q AS ?r) ?t :p ?r }"),
        ["<http://ex/c"]
    );
    assert_eq!(answers("SELECT (COUNT(DISTINCT ?r) AS ?n) { ?s :p ?v ; :q ?q BIND (?v + 5 AS ?r) }"), ["2^integer"]);
    assert_eq!(answers("SELECT ?q { ?s :p ?v ; :q ?q FILTER (?v + ?q > 9223372036854775809) }"), ["3^integer"]);
}

/// Proofs of query answers calculate with integers of 64 bits, and their circuits depend on it.
#[cfg(feature = "canonical-answers")]
#[test]
fn canonical_answers_keep_64_bits() {
    let budget = QueryBudget { canonical_answers: true, ..QueryBudget::unlimited() };
    let cases = [
        ("9223372036854775807 + 1025", "9.223372036854778E18^double"),
        ("9223372036854775808 + 1", "9223372036854775809^decimal"),
        ("1 - 9223372036854775809", "-9223372036854775808^decimal"),
        ("9223372036854775806 + 1", "9223372036854775807^integer"),
        ("-(-9223372036854775807 - 1)", "9.223372036854776E18^double"),
        ("ABS(-9223372036854775807 - 1)", "9.223372036854776E18^double"),
        ("ABS(-9223372036854775809)", "9223372036854775809^decimal"),
        ("xsd:integer(\"9223372036854775807\")", "9223372036854775807^integer"),
        ("xsd:integer(\"9223372036854775808\")", "-"),
        ("xsd:integer(9223372036854775808)", "-"),
        ("xsd:integer(1e19)", "-"),
        ("xsd:decimal(9223372036854775808)", "9223372036854775808^decimal"),
        ("9223372036854775807 + 1 = 9223372036854775808", "true^boolean"),
        // A decimal keeps its type where the result is small enough for an integer.
        ("9223372036854775808 - 1", "9223372036854775807^decimal"),
        ("ABS(9223372036854775808)", "9223372036854775808^decimal"),
        ("ROUND(9223372036854775808)", "9223372036854775808^decimal"),
        ("DATATYPE(9223372036854775808 - 1) = xsd:decimal", "true^boolean"),
    ];
    check_with(&cases, &budget);
    let graph = Graph::load_str(DATA, "turtle").unwrap();
    for (pattern, sum) in [
        (":a :p ?v", "9223372036854775807^integer"),
        (":c :p ?v", "9223372036854775809^decimal"),
        (":c ?p ?v", "9223372036854775812^decimal"),
        ("?s :q ?q ; :p ?v FILTER (?q < 3)", "1.8446744073709552E19^double"),
    ] {
        // The second query computes the members, the first reads them from the data.
        for body in [
            format!("SELECT (SUM(?v) AS ?sum) {{ {pattern} }}"),
            format!("SELECT (SUM(?v + 0) AS ?sum) {{ {pattern} }}"),
        ] {
            let body = format!("{PREFIXES}{body}");
            assert_eq!(shown(&query_with_budget(&graph, &body, &budget).unwrap()), [sum], "{body}");
        }
    }
}
