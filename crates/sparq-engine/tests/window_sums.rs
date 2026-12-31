//! SUM and AVG over a window give the answers of the plain aggregates.
#![cfg(feature = "window-functions")]

use sparq_core::Graph;
use sparq_engine::{QueryResult, query, query_over};

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";
const ERROR: &str = "-";

fn shown(result: &QueryResult, row: usize, column: usize) -> String {
    result.rows[row][column].as_ref().map_or(ERROR.to_owned(), |term| {
        term.to_string().replace("^^<http://www.w3.org/2001/XMLSchema#", "^").replace(['"', '>'], "")
    })
}

/// `"5"^^xsd:integer` for `5^integer`, and `UNDEF`.
fn literal(short: &str) -> String {
    match short.split_once('^') {
        Some((value, datatype)) => format!("\"{value}\"^^xsd:{datatype}"),
        None => short.to_owned(),
    }
}

fn rows(members: &str) -> String {
    members.split_whitespace().enumerate().map(|(i, m)| format!("({i} {})", literal(m))).collect::<Vec<_>>().join(" ")
}

/// One value for each row, in the order of the members.
fn over(function: &str, members: &str, window: &str) -> Vec<String> {
    let graph = Graph::load_str("", "turtle").unwrap();
    let body = format!("SELECT ?i ?v ({function}(?v) OVER ({window}) AS ?r) {{ VALUES (?i ?v) {{ {} }} }}", rows(members));
    let result = query_over(&graph, &format!("{PREFIXES}{body}")).unwrap_or_else(|e| panic!("{body}: {e}"));
    (0..result.rows.len()).map(|row| shown(&result, row, 2)).collect()
}

/// Checks the whole partition, also against the plain aggregate.
fn check(members: &str, sum: &str, avg: &str) {
    let graph = Graph::load_str("", "turtle").unwrap();
    for (function, expected) in [("SUM", sum), ("AVG", avg)] {
        for window in ["", "ORDER BY ?i ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING"] {
            let found = over(function, members, window);
            assert!(found.iter().all(|v| v == expected), "{function} OVER ({window}) of {members}: {found:?}");
        }
        let body = format!("{PREFIXES}SELECT ({function}(?v) AS ?r) {{ VALUES (?i ?v) {{ {} }} }}", rows(members));
        assert_eq!(shown(&query(&graph, &body).unwrap(), 0, 0), expected, "{body}");
    }
}

#[test]
fn numbers_keep_their_datatype_and_their_digits() {
    check("1^integer 2^integer", "3^integer", "1.5^decimal");
    check("0.1^decimal 0.2^decimal", "0.3^decimal", "0.15^decimal");
    check("9007199254740993^integer 2^integer", "9007199254740995^integer", "4503599627370497.5^decimal");
    check("1^integer 0.5^decimal 2^double", "3.5E0^double", "1.1666666666666667E0^double");
    check("2^integer 4^integer", "6^integer", "3.0^decimal");
    check("1.5^float 1.5^float", "3.0E0^float", "1.5E0^float");
}

#[test]
fn what_is_no_number_leaves_no_answer() {
    for members in ["5^string 1^integer", "1^integer true^boolean", "1^integer one^integer", "2024-05-06^date 1^integer"] {
        check(members, ERROR, ERROR);
    }
    // Only the frames that hold it.
    let frame = "ORDER BY ?i ROWS BETWEEN 1 PRECEDING AND CURRENT ROW";
    let members = "1^integer 2^integer x^string 4^integer 5^integer";
    assert_eq!(over("SUM", members, frame), ["1^integer", "3^integer", ERROR, ERROR, "9^integer"]);
    assert_eq!(over("AVG", members, frame), ["1.0^decimal", "1.5^decimal", ERROR, ERROR, "4.5^decimal"]);
    let running = "ORDER BY ?i ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW";
    assert_eq!(over("SUM", members, running), ["1^integer", "3^integer", ERROR, ERROR, ERROR]);
}

#[test]
fn an_unbound_cell_is_no_member() {
    let running = "ORDER BY ?i ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW";
    let members = "UNDEF 3^integer UNDEF 4.5^decimal";
    assert_eq!(over("SUM", members, running), ["0^integer", "3^integer", "3^integer", "7.5^decimal"]);
    assert_eq!(over("AVG", members, running), [ERROR, "3.0^decimal", "3.0^decimal", "3.75^decimal"]);
}

/// Each frame against a sum of its members alone.
#[test]
fn every_frame_adds_its_own_rows() {
    let values = [3, 1, 4, 1, 5, 9, 2, 6];
    let members = values.map(|n| format!("{n}^integer")).join(" ");
    let last = values.len() as i64 - 1;
    for (from, start) in [(None, "UNBOUNDED PRECEDING"), (Some(-2), "2 PRECEDING"), (Some(0), "CURRENT ROW"), (Some(1), "1 FOLLOWING")] {
        for (to, end) in [(Some(0), "CURRENT ROW"), (Some(1), "1 FOLLOWING"), (Some(3), "3 FOLLOWING"), (None, "UNBOUNDED FOLLOWING")] {
            if from > to && to.is_some() {
                continue;
            }
            let window = format!("ORDER BY ?i ROWS BETWEEN {start} AND {end}");
            let expected: Vec<String> = (0..=last)
                .map(|row| {
                    let (from, to) = (from.map_or(0, |by| (row + by).max(0)), to.map_or(last, |by| (row + by).min(last)));
                    let sum: i64 = (from..=to).map(|i| values[i as usize]).sum();
                    format!("{sum}^integer")
                })
                .collect();
            assert_eq!(over("SUM", &members, &window), expected, "{window}");
        }
    }
}

#[cfg(feature = "sep-0002")]
#[test]
fn durations_add_up_except_in_canonical_answers() {
    use sparq_engine::{QueryBudget, query_over_with_budget};
    check("PT1H^dayTimeDuration PT30M^dayTimeDuration", "PT1H30M^dayTimeDuration", "PT45M^dayTimeDuration");
    check("PT1H^dayTimeDuration 1^integer", ERROR, ERROR);
    let graph = Graph::load_str("", "turtle").unwrap();
    let budget = QueryBudget { canonical_answers: true, ..QueryBudget::default() };
    let body = "SELECT ?v (SUM(?v) OVER () AS ?r) { VALUES ?v { \"PT1H\"^^xsd:dayTimeDuration } }";
    let result = query_over_with_budget(&graph, &format!("{PREFIXES}{body}"), &budget).unwrap();
    assert_eq!(shown(&result, 0, 1), ERROR);
}
