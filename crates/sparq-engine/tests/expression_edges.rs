//! Operands that the functions and operators of SPARQL meet rarely: unbound variables, errors,
//! blank nodes, and exact decimals that a double can't tell apart.
//!
//! Every expression is asked with constants and with values that are stored in the data, because
//! the engine reads the two in different ways.

use sparq_core::Graph;
use sparq_engine::{QueryBudget, query_with_budget};

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

fn budgets() -> Vec<QueryBudget> {
    let mut budgets = vec![QueryBudget::unlimited()];
    if cfg!(feature = "canonical-answers") {
        budgets.push(QueryBudget { canonical_answers: true, ..QueryBudget::unlimited() });
    }
    budgets
}

/// The values of `?r`, `-` for a row without one.
fn values(graph: &Graph, body: &str, budget: &QueryBudget) -> String {
    let query = format!("{PREFIXES}SELECT ?r {{ {body} }}");
    let result = query_with_budget(graph, &query, budget).unwrap_or_else(|e| panic!("{body}: {e}"));
    let cell = |term: &Option<oxrdf::Term>| {
        term.as_ref().map_or("-".to_owned(), |term| {
            term.to_string().replace("^^<http://www.w3.org/2001/XMLSchema#", "^").replace(['"', '>'], "")
        })
    };
    result.rows.iter().map(|row| cell(&row[0])).collect::<Vec<_>>().join(" ")
}

/// Asks each expression over `$a`, `$b` and `$c` with constants, with stored values and through
/// a filter that compares the result with the expected term.
fn check(cases: &[(&str, &[&str], &str)]) {
    for budget in budgets() {
        for (expression, operands, expected) in cases {
            let names = ["$a", "$b", "$c"];
            let written = |with: &dyn Fn(usize) -> String| {
                (0..operands.len()).fold((*expression).to_owned(), |e, i| e.replace(names[i], &with(i)))
            };
            let constants = written(&|i| operands[i].to_owned());
            let empty = Graph::load_str("", "ttl").unwrap();
            assert_eq!(values(&empty, &format!("BIND({constants} AS ?r)"), &budget), *expected, "{constants}");

            let stored = written(&|i| format!("?v{i}"));
            let properties = (0..operands.len()).map(|i| format!(" :p{i} {} ;", operands[i])).collect::<String>();
            let turtle = format!(
                "@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . :s{properties} :q :o ."
            );
            let graph = Graph::load_str(&turtle, "ttl").unwrap();
            let read = (0..operands.len()).map(|i| format!(":s :p{i} ?v{i} . ")).collect::<String>();
            let bind = format!("{read}BIND({stored} AS ?r)");
            assert_eq!(values(&graph, &bind, &budget), *expected, "{stored} for {operands:?}");
        }
    }
}

/// The decimals of a pair have the same double, so only an exact comparison tells them apart.
#[test]
fn sums_of_decimals_are_compared_exactly() {
    let large = "9007199254740993";
    let next = "9007199254740992";
    check(&[
        ("+($a) > $b", &[large, next], "true^boolean"),
        ("+($a) = $b", &[large, next], "false^boolean"),
        ("+($a) > $b", &["9007199254740993.0", "9007199254740992.0"], "true^boolean"),
        ("$b < +($a)", &["9007199254740993.0", "9007199254740992.0"], "true^boolean"),
        ("$a - $b > $c", &["9007199254740993.5", "0.5", "9007199254740992.0"], "true^boolean"),
        ("$a - $b = $c", &["9007199254740993.5", "0.5", "9007199254740992.0"], "false^boolean"),
        ("$a - $b = $c", &["9007199254740993.5", "0.5", "9007199254740993.0"], "true^boolean"),
        ("$a - $b < $c", &["9007199254740993.5", "0.5", "9007199254740994.0"], "true^boolean"),
        ("$c != $a - $b", &["9007199254740993.5", "0.5", "9007199254740992.0"], "true^boolean"),
        ("$a + $b > $c", &["9007199254740992.5", "0.5", "9007199254740992.0"], "true^boolean"),
        ("$a * $b > $c", &["4503599627370496.5", "2.0", "9007199254740992.0"], "true^boolean"),
        ("-($a) < $b", &["9007199254740993.0", "-9007199254740992.0"], "true^boolean"),
    ]);
}

/// The same sums in a filter over several rows, which must keep the right ones.
#[test]
fn filters_compare_sums_of_decimals_exactly() {
    let graph = Graph::load_str(
        "@prefix : <http://ex/> .
         :a :p 9007199254740992.0 . :b :p 9007199254740993.0 . :c :p 9007199254740994.0 .
         :a :half 0.5 . :b :half 0.5 . :c :half 0.5 .",
        "ttl",
    )
    .unwrap();
    for budget in budgets() {
        for (filter, expected) in [
            ("+?v > 9007199254740992.0", "b c"),
            ("+?v = 9007199254740993.0", "b"),
            ("?v - ?h > 9007199254740992.0", "b c"),
            ("?v - ?h > 9007199254740992.5", "c"),
            ("?v - 1.0 = 9007199254740992.0", "b"),
            ("?v + ?h < 9007199254740993.0", "a"),
            ("-?v < -9007199254740992.0", "b c"),
            ("9007199254740993.0 <= +?v", "b c"),
            ("?v IN (9007199254740993.0 - 1.0, +9007199254740994.0)", "a c"),
        ] {
            for body in [
                format!("?r :p ?v ; :half ?h FILTER({filter})"),
                format!("?r :p ?v ; :half ?h FILTER(isIRI(?r) && ({filter}))"),
                format!("?r :p ?v ; :half ?h FILTER(IF({filter}, true, false))"),
            ] {
                let answer = values(&graph, &format!("{{ SELECT ?r {{ {body} }} ORDER BY ?r }}"), &budget);
                assert_eq!(answer.replace("<http://ex/", ""), expected, "{filter}");
            }
        }
    }
}

#[test]
fn unary_plus_keeps_numbers_and_refuses_the_rest() {
    check(&[
        ("+($a)", &["7"], "7^integer"),
        ("+($a)", &["1.50"], "1.50^decimal"),
        ("+($a + $b)", &["7", "2"], "9^integer"),
        ("+($a * $b)", &["1.5", "3"], "4.5^decimal"),
        ("+ABS($a)", &["-3"], "3^integer"),
        ("+(-($a))", &["3"], "-3^integer"),
        ("+($a)", &["\"7\""], "-"),
        ("+($a)", &["true"], "-"),
        ("+($a)", &["\"x\"^^xsd:integer"], "-"),
        ("+($a / $b)", &["1", "0"], "-"),
        ("+STRLEN($a)", &["\"abc\""], "3^integer"),
        ("+($a = $b)", &["1", "1"], "-"),
    ]);
}

/// `hasLANG`, `hasLANGDIR` and `isTRIPLE` are false for a term of another kind, but an unbound
/// variable or an error has no term.
#[test]
fn questions_about_a_term_need_a_term() {
    for (function, no) in [
        ("hasLANG", ["<http://ex/i>", "\"a\"", "1"]),
        ("hasLANGDIR", ["<http://ex/i>", "\"a\"@en", "1"]),
        ("isTRIPLE", ["<http://ex/i>", "\"a\"@en", "1"]),
    ] {
        for term in no {
            check(&[(&format!("{function}($a)"), &[term], "false^boolean")]);
        }
        let graph = Graph::load_str("@prefix : <http://ex/> . :s :p 0 .", "ttl").unwrap();
        for budget in budgets() {
            for argument in ["?none", "1/?v", "?v + ?none", "UCASE(?v)"] {
                let answer = |body: &str| values(&graph, &format!("?s :p ?v {body}"), &budget);
                let call = format!("{function}({argument})");
                assert_eq!(answer(&format!("BIND({call} AS ?r)")), "-", "{call}");
                assert_eq!(answer(&format!("BIND(COALESCE({call}, \"no value\") AS ?r)")), "no value", "{call}");
                assert_eq!(answer(&format!("FILTER(!{call})")), "", "{call}");
            }
        }
    }
    check(&[
        ("hasLANG($a)", &["\"a\"@en"], "true^boolean"),
        ("hasLANGDIR($a)", &["\"a\"@en--ltr"], "true^boolean"),
        ("isTRIPLE(TRIPLE($a, $b, $c))", &["<http://ex/i>", "<http://ex/p>", "1"], "true^boolean"),
    ]);
}

/// The subject of a triple term is an IRI or a blank node, the predicate an IRI.
#[test]
fn triple_terms_are_built_from_the_right_kinds() {
    let graph = Graph::load_str("@prefix : <http://ex/> . :i :p _:b . :i :q \"l\" .", "ttl").unwrap();
    for budget in budgets() {
        let answer = |body: &str| values(&graph, &format!(":i :p ?b ; :q ?l {body}"), &budget);
        assert_eq!(answer("BIND(SUBJECT(TRIPLE(?b, :p, ?l)) = ?b AS ?r)"), "true^boolean");
        assert_eq!(answer("BIND(isBLANK(SUBJECT(TRIPLE(?b, :p, ?l))) AS ?r)"), "true^boolean");
        assert_eq!(answer("BIND(PREDICATE(TRIPLE(?b, :p, ?l)) AS ?r)"), "<http://ex/p");
        assert_eq!(answer("BIND(OBJECT(TRIPLE(:i, :p, ?b)) = ?b AS ?r)"), "true^boolean");
        assert_eq!(answer("BIND(OBJECT(TRIPLE(:i, :p, ?l)) AS ?r)"), "l");
        for wrong in ["TRIPLE(?l, :p, ?b)", "TRIPLE(:i, ?b, ?l)", "TRIPLE(:i, ?l, ?l)", "TRIPLE(:i, :p, ?none)", "TRIPLE(?none, :p, ?l)"] {
            assert_eq!(answer(&format!("BIND({wrong} AS ?r)")), "-", "{wrong}");
        }
    }
}

/// `NaN` has one spelling, the infinities have three.
#[test]
fn casts_know_the_spellings_of_values_that_are_no_numbers() {
    for kind in ["float", "double"] {
        for (written, value) in [
            ("NaN", "NaN"),
            ("INF", "INF"),
            ("+INF", "INF"),
            ("-INF", "-INF"),
            ("nan", "-"),
            ("+NaN", "-"),
            ("-NaN", "-"),
            ("inf", "-"),
            ("Infinity", "-"),
        ] {
            let expected = if value == "-" { "-".to_owned() } else { format!("{value}^{kind}") };
            check(&[(&format!("xsd:{kind}($a)"), &[&format!("\"{written}\"")], &expected)]);
        }
    }
}
