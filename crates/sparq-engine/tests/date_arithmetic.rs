//! Arithmetic with dates, times and durations. The expected values come from XPath F&O 3.1 and
//! were checked with the W3C XPath test suite.

use sparq_core::Graph;
use sparq_engine::query;

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";
const ERROR: &str = "-";

/// The first cell, with `xsd:` for the namespace of the datatypes.
fn first(graph: &Graph, body: &str) -> String {
    let result = query(graph, &format!("{PREFIXES}{body}")).unwrap_or_else(|e| panic!("{body}: {e}"));
    match result.rows.first().and_then(|row| row[0].as_ref()) {
        Some(term) => term.to_string().replace("<http://www.w3.org/2001/XMLSchema#", "xsd:").replace('>', ""),
        None => ERROR.to_owned(),
    }
}

/// `2024-01-31^date + P1M^yearMonthDuration` with the datatypes written as in Turtle.
fn expression(short: &str) -> String {
    let operand = |word: &str| match word.split_once('^') {
        Some((value, datatype)) => format!("\"{value}\"^^xsd:{datatype}"),
        None => word.to_owned(),
    };
    short.split(' ').map(operand).collect::<Vec<_>>().join(" ")
}

#[cfg(not(feature = "sep-0002"))]
#[test]
fn without_the_feature_only_numbers_have_arithmetic() {
    let graph = Graph::load_str("", "turtle").unwrap();
    for short in [
        "2024-01-31^date + P1M^yearMonthDuration",
        "2024-01-31^date - 2024-01-30^date",
        "PT1H^dayTimeDuration * 2",
        "PT1H^dayTimeDuration / PT1M^dayTimeDuration",
    ] {
        assert_eq!(first(&graph, &format!("SELECT ({} AS ?v) {{}}", expression(short))), ERROR, "{short}");
    }
}

#[cfg(feature = "sep-0002")]
mod with_the_feature {
    use super::*;
    use sparq_engine::{QueryBudget, query_with_budget};

    /// Checks each expression in every place that evaluates it: constants, stored terms, terms
    /// that an `EXISTS` takes from outside, and terms made by the query.
    fn check(cases: &[(&str, &str)]) {
        for (short, expected) in cases {
            let expected = match expected.split_once('^') {
                Some((value, datatype)) => format!("\"{value}\"^^xsd:{datatype}"),
                None => (*expected).to_owned(),
            };
            let expression = expression(short);
            let parts: Vec<&str> = expression.splitn(3, ' ').collect();
            let [a, op, b] = parts[..] else { panic!("{short}") };
            let graph = Graph::load_str(
                &format!("@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . :s :a {a} ; :b {b} ."),
                "turtle",
            )
            .unwrap();
            for body in [
                format!("SELECT ({a} {op} {b} AS ?v) {{}}"),
                format!("SELECT ?v {{ :s :a ?a ; :b ?b BIND(?a {op} ?b AS ?v) }}"),
                format!("SELECT (?a {op} {b} AS ?v) {{ :s :a ?a }}"),
                format!("SELECT (IF(true, ?a, 1) {op} COALESCE(?b, 1) AS ?v) {{ :s :a ?a ; :b ?b }}"),
                format!("SELECT ?v {{ VALUES (?a ?b) {{ ({a} {b}) ({a} {b}) }} BIND(?a {op} ?b AS ?v) }}"),
                format!("SELECT (SAMPLE(?a {op} ?b) AS ?v) {{ :s :a ?a ; :b ?b }}"),
            ] {
                assert_eq!(first(&graph, &body), expected, "{body}");
            }
            let found = format!(
                "SELECT (EXISTS {{ :s :a ?x FILTER(STR(?a {op} ?b) = STR({a} {op} {b})) }} AS ?v) {{ :s :a ?a ; :b ?b }}"
            );
            assert_eq!(first(&graph, &found), format!("\"{}\"^^xsd:boolean", expected != ERROR), "{found}");
        }
    }

    #[test]
    fn a_duration_moves_a_date_or_time() {
        check(&[
            ("2000-10-30T11:12:00^dateTime + P1Y2M^yearMonthDuration", "2001-12-30T11:12:00^dateTime"),
            ("2000-10-30T11:12:00^dateTime + P3DT1H15M^dayTimeDuration", "2000-11-02T12:27:00^dateTime"),
            ("P3DT1H15M^dayTimeDuration + 2000-10-30T11:12:00^dateTime", "2000-11-02T12:27:00^dateTime"),
            ("2000-10-30T11:12:00^dateTime - P1Y2M^yearMonthDuration", "1999-08-30T11:12:00^dateTime"),
            ("2000-10-30T11:12:00^dateTime - P3DT1H15M^dayTimeDuration", "2000-10-27T09:57:00^dateTime"),
            // The last day of a shorter month.
            ("2024-01-31^date + P1M^yearMonthDuration", "2024-02-29^date"),
            ("2023-01-31^date + P1M^yearMonthDuration", "2023-02-28^date"),
            ("2024-12-31^date - P1M^yearMonthDuration", "2024-11-30^date"),
            ("2024-02-29^date + P100Y^yearMonthDuration", "2124-02-29^date"),
            ("2024-02-29^date + P76Y^yearMonthDuration", "2100-02-28^date"),
            ("2024-12-31^date + P2M^yearMonthDuration", "2025-02-28^date"),
            ("2024-11-15^date + P1M^yearMonthDuration", "2024-12-15^date"),
            // The time zone stays, and so do the digits of the seconds.
            ("2024-12-31T23:59:59.75Z^dateTime + PT0.25S^dayTimeDuration", "2025-01-01T00:00:00Z^dateTime"),
            ("2024-12-31T23:59:59+05:30^dateTimeStamp + PT1.050S^dayTimeDuration", "2025-01-01T00:00:00.05+05:30^dateTime"),
            ("2024-03-01-14:00^date - P1D^dayTimeDuration", "2024-02-29-14:00^date"),
            // A date has no time of day: it is the day on which the sum falls.
            ("2004-10-30Z^date + P2DT2H30M0S^dayTimeDuration", "2004-11-01Z^date"),
            ("2004-10-30^date - PT1S^dayTimeDuration", "2004-10-29^date"),
            // The year before 0001 is 0000.
            ("0001-01-01^date - P1D^dayTimeDuration", "0000-12-31^date"),
            ("-0001-01-01^date - P1M^yearMonthDuration", "-0002-12-01^date"),
            // A time of day goes on after midnight.
            ("23:12:00+03:00^time + P1DT3H15M^dayTimeDuration", "02:27:00+03:00^time"),
            ("01:00:00^time - PT1H0.5S^dayTimeDuration", "23:59:59.5^time"),
            // XPath has no operator for xsd:duration. The months come first, as in XSD.
            ("2024-01-31T12:00:00^dateTime + P1M1DT12H^duration", "2024-03-02T00:00:00^dateTime"),
            ("2024-03-31^date - P1M1D^duration", "2024-02-28^date"),
            ("10:00:00^time + PT30M^duration", "10:30:00^time"),
            ("10:00:00^time + P1M^duration", ERROR),
            ("10:00:00^time + P1M^yearMonthDuration", ERROR),
        ]);
    }

    #[test]
    fn a_date_or_time_minus_another_is_a_duration() {
        check(&[
            ("2000-10-30T06:12:00-05:00^dateTime - 1999-11-28T09:00:00Z^dateTime", "P337DT2H12M^dayTimeDuration"),
            ("2000-10-30T06:12:00.5^dateTime - 2000-10-30T06:12:00.75^dateTime", "-PT0.25S^dayTimeDuration"),
            ("2000-10-30^date - 1999-11-28^date", "P337D^dayTimeDuration"),
            ("2000-10-30+05:00^date - 1999-11-28Z^date", "P336DT19H^dayTimeDuration"),
            ("11:12:00Z^time - 04:00:00Z^time", "PT7H12M^dayTimeDuration"),
            ("11:00:00-05:00^time - 21:30:00+05:30^time", "PT0S^dayTimeDuration"),
            ("08:00:00+09:00^time - 17:00:00-06:00^time", "-P1D^dayTimeDuration"),
            ("24:00:00^time - 23:59:59^time", "-PT23H59M59S^dayTimeDuration"),
            // The engine doesn't guess a time zone.
            ("2024-01-01^date - 2024-01-01Z^date", ERROR),
            ("2024-01-01T00:00:00^dateTime - 2024-01-01^date", ERROR),
            ("2024-01-01^date + 2024-01-01^date", ERROR),
            ("2024^gYear - 2023^gYear", ERROR),
        ]);
    }

    #[test]
    fn durations_add_up() {
        check(&[
            ("P2Y11M^yearMonthDuration + P3Y3M^yearMonthDuration", "P6Y2M^yearMonthDuration"),
            ("P2Y11M^yearMonthDuration - P3Y3M^yearMonthDuration", "-P4M^yearMonthDuration"),
            ("P2DT12H5M^dayTimeDuration + P5DT12H^dayTimeDuration", "P8DT5M^dayTimeDuration"),
            ("P2DT12H^dayTimeDuration - P1DT10H30M^dayTimeDuration", "P1DT1H30M^dayTimeDuration"),
            ("P1M^yearMonthDuration - P1M^yearMonthDuration", "P0M^yearMonthDuration"),
            ("PT1.1S^dayTimeDuration - PT1.10S^dayTimeDuration", "PT0S^dayTimeDuration"),
            // Months and days together are an xsd:duration, if both have one sign.
            ("P1M^yearMonthDuration + P1D^dayTimeDuration", "P1M1D^duration"),
            ("PT30M^duration + PT45M^dayTimeDuration", "PT1H15M^duration"),
            ("P1M^yearMonthDuration - P1D^dayTimeDuration", ERROR),
            ("P1M^yearMonthDuration - P1M^duration", "PT0S^duration"),
            ("P1D^dayTimeDuration + 1", ERROR),
            ("1 + P1D^dayTimeDuration", ERROR),
            ("P1D^dayTimeDuration + x^string", ERROR),
            ("P1Y^dayTimeDuration + P1D^dayTimeDuration", ERROR),
        ]);
    }

    #[test]
    fn a_number_scales_a_duration() {
        check(&[
            ("P2Y11M^yearMonthDuration * 2.3", "P6Y9M^yearMonthDuration"),
            ("PT2H10M^dayTimeDuration * 2.1", "PT4H33M^dayTimeDuration"),
            ("2.1e0 * PT2H10M^dayTimeDuration", "PT4H33M^dayTimeDuration"),
            ("P2Y11M^yearMonthDuration / 1.5", "P1Y11M^yearMonthDuration"),
            ("P1DT2H30M10.5S^dayTimeDuration / 1.5", "PT17H40M7S^dayTimeDuration"),
            // Half a month is one for later, and none for earlier.
            ("P1M^yearMonthDuration * 0.5", "P1M^yearMonthDuration"),
            ("-P1M^yearMonthDuration * 0.5", "P0M^yearMonthDuration"),
            ("P5M^yearMonthDuration / -2", "-P2M^yearMonthDuration"),
            ("P14M^yearMonthDuration / -10", "-P1M^yearMonthDuration"),
            ("P16M^yearMonthDuration / -10", "-P2M^yearMonthDuration"),
            ("P3M^yearMonthDuration / 1e-1", "P2Y6M^yearMonthDuration"),
            // 0.1 is a tenth, although no double is.
            ("P1D^dayTimeDuration * 0.1e0", "PT2H24M^dayTimeDuration"),
            ("P1D^dayTimeDuration * 0.1^float", "PT2H24M^dayTimeDuration"),
            ("PT1S^dayTimeDuration / 3", "PT0.333333333333333333S^dayTimeDuration"),
            ("-PT2S^dayTimeDuration / 3", "-PT0.666666666666666667S^dayTimeDuration"),
            ("PT1S^dayTimeDuration / 0.3333333333333333e0", "PT3.0000000000000003S^dayTimeDuration"),
            ("PT1.0000000001S^dayTimeDuration * 1.000000001", "PT1.0000000011S^dayTimeDuration"),
            ("-PT1.0000000001S^dayTimeDuration * 0.9999999999", "-PT1S^dayTimeDuration"),
            ("PT1S^dayTimeDuration * 1e-300", "PT0S^dayTimeDuration"),
            ("PT1S^dayTimeDuration / 1e300", "PT0S^dayTimeDuration"),
            ("PT1S^dayTimeDuration / -INF^double", "PT0S^dayTimeDuration"),
            ("P1M^yearMonthDuration / INF^float", "P0M^yearMonthDuration"),
            ("PT0S^dayTimeDuration * 1e300", "PT0S^dayTimeDuration"),
            ("PT0.000000001S^dayTimeDuration * 10000000000000000000", "P115740DT17H46M40S^dayTimeDuration"),
            ("PT0S^dayTimeDuration * INF^double", ERROR),
            ("PT1S^dayTimeDuration * 1e300", ERROR),
            ("PT1S^dayTimeDuration / 1e-300", ERROR),
            ("PT1S^dayTimeDuration * NaN^double", ERROR),
            ("PT1S^dayTimeDuration / NaN^double", ERROR),
            ("PT1S^dayTimeDuration / 0", ERROR),
            ("P1M^yearMonthDuration / 0e0", ERROR),
            ("2 / PT1S^dayTimeDuration", ERROR),
            ("PT1S^dayTimeDuration * PT1S^dayTimeDuration", ERROR),
            ("PT1S^duration * 2", ERROR),
            ("PT1S^duration / 2", ERROR),
            ("2024-01-01^date * 2", ERROR),
        ]);
    }

    #[test]
    fn a_duration_over_another_is_a_decimal() {
        check(&[
            ("P3Y4M^yearMonthDuration / -P1Y4M^yearMonthDuration", "-2.5^decimal"),
            ("P2DT53M11S^dayTimeDuration / PT2H^dayTimeDuration", "24.443194444444444444^decimal"),
            ("PT1.5S^dayTimeDuration / PT0.5S^dayTimeDuration", "3.0^decimal"),
            ("P1M^yearMonthDuration / P0M^yearMonthDuration", ERROR),
            ("PT1S^dayTimeDuration / PT0S^dayTimeDuration", ERROR),
            ("P1M^yearMonthDuration / P1D^dayTimeDuration", ERROR),
            ("PT1S^duration / PT1S^duration", ERROR),
        ]);
    }

    #[test]
    fn a_result_too_large_is_an_error() {
        check(&[
            ("2024-01-01^date + P100000000000000000Y^yearMonthDuration", ERROR),
            ("2024-01-01T00:00:00^dateTime - P999999999999999999999999D^dayTimeDuration", ERROR),
            ("P100000000000000000Y^yearMonthDuration + P100000000000000000Y^yearMonthDuration", ERROR),
            ("P100000000000000000Y^yearMonthDuration * 9223372036854775807", ERROR),
            ("PT0.00000000000000000000000000000000000000001S^dayTimeDuration + PT1S^dayTimeDuration", ERROR),
            ("PT99999999999999999999999999999999999999S^dayTimeDuration * 9.99", ERROR),
        ]);
    }

    fn shifts() -> Graph {
        Graph::load_str(
            r#"@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            :long  :from "2024-03-01T08:00:00Z"^^xsd:dateTime ; :to "2024-03-01T18:30:00+01:00"^^xsd:dateTime .
            :short :from "2024-03-01T09:00:00Z"^^xsd:dateTime ; :to "2024-03-01T09:59:00Z"^^xsd:dateTime .
            :night :from "2024-02-29T22:00:00Z"^^xsd:dateTime ; :to "2024-03-01T06:00:00Z"^^xsd:dateTime .
            :open  :from "2024-03-01T08:00:00Z"^^xsd:dateTime ; :to "later" ."#,
            "turtle",
        )
        .unwrap()
    }

    fn column(graph: &Graph, body: &str) -> Vec<String> {
        let result = query(graph, &format!("{PREFIXES}{body}")).unwrap_or_else(|e| panic!("{body}: {e}"));
        result.rows.iter().map(|row| row[0].as_ref().map_or(ERROR.into(), |t| t.to_string())).collect()
    }

    #[test]
    fn computed_durations_filter_sort_and_group() {
        let graph = shifts();
        let longer = r#"SELECT ?s { ?s :from ?a ; :to ?b FILTER(?b - ?a >= "PT8H"^^xsd:dayTimeDuration) } ORDER BY ?s"#;
        assert_eq!(column(&graph, longer), ["<http://ex/long>", "<http://ex/night>"]);
        let equal = r#"SELECT ?s { ?s :from ?a ; :to ?b FILTER(?b - ?a = "PT480M"^^xsd:dayTimeDuration) }"#;
        assert_eq!(column(&graph, equal), ["<http://ex/night>"]);
        let nested = r#"SELECT ?s { ?s :from ?a ; :to ?b FILTER(?a + (?b - ?a) * 2 > "2024-03-01T12:00:00Z"^^xsd:dateTime) } ORDER BY ?s"#;
        assert_eq!(column(&graph, nested), ["<http://ex/long>", "<http://ex/night>"]);
        // PT59M sorts before PT8H, and the row without a duration first.
        for order in ["ORDER BY (?b - ?a)", "ORDER BY (?b - ?a) LIMIT 4"] {
            let body = format!("SELECT ?s {{ ?s :from ?a ; :to ?b }} {order}");
            let expected = ["open", "short", "night", "long"].map(|s| format!("<http://ex/{s}>"));
            assert_eq!(column(&graph, &body), expected, "{body}");
        }
        let longest = "SELECT (MAX(?b - ?a) AS ?m) { ?s :from ?a ; :to ?b FILTER(?s != :open) }";
        assert_eq!(first(&graph, longest), "\"PT9H30M\"^^xsd:dayTimeDuration");
        let groups = "SELECT ?d (COUNT(*) AS ?n) { ?s :from ?a BIND(xsd:date(?a) - xsd:date(\"2024-02-29Z\"^^xsd:date) AS ?d) } GROUP BY ?d ORDER BY ?d";
        assert_eq!(column(&graph, groups).len(), 2);
    }

    #[test]
    fn numbers_are_as_before() {
        check(&[("1^integer + 2.5^decimal", "3.5^decimal"), ("5^integer * 2^integer", "10^integer")]);
        let graph = Graph::load_str("@prefix : <http://ex/> . :s :a 1 ; :b 2.50 ; :c \"x\" .", "turtle").unwrap();
        assert_eq!(first(&graph, "SELECT (?a + ?b AS ?v) { :s :a ?a ; :b ?b }"), "\"3.5\"^^xsd:decimal");
        assert_eq!(first(&graph, "SELECT (?a + ?c AS ?v) { :s :a ?a ; :c ?c }"), ERROR);
        assert_eq!(first(&graph, "SELECT (?c - ?c AS ?v) { :s :c ?c }"), ERROR);
        assert_eq!(first(&graph, "SELECT (?a / 0 AS ?v) { :s :a ?a }"), ERROR);
        assert_eq!(first(&graph, "SELECT (-\"P1D\"^^xsd:dayTimeDuration AS ?v) {}"), ERROR);
    }

    /// An `EXISTS` shares long terms from outside instead of copying them.
    #[test]
    fn a_long_time_moves_inside_exists() {
        let start = format!("\"2024-05-06T00:00:00.5{}\"^^xsd:dateTime", "0".repeat(2_000));
        let data = format!("@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . :s :a {start} .");
        let graph = Graph::load_str(&data, "turtle").unwrap();
        let body = "SELECT (EXISTS { :s :a ?x
            FILTER(STR(?a + \"P1D\"^^xsd:dayTimeDuration) = \"2024-05-07T00:00:00.5\") } AS ?v) { :s :a ?a }";
        assert_eq!(first(&graph, body), "\"true\"^^xsd:boolean");
    }

    #[test]
    fn an_operand_is_evaluated_once() {
        let graph = Graph::load_str("", "turtle").unwrap();
        // Half of the time the operand is a number, so a second look could see the other value.
        let body = r#"SELECT (SUM(IF(BOUND(?v), 1, 0)) AS ?n) (COUNT(*) AS ?all) {
            { SELECT ?i { VALUES ?a {0 1 2 3 4 5 6 7} VALUES ?b {0 1 2 3 4 5 6 7} BIND(?a * 8 + ?b AS ?i) } }
            BIND(IF(RAND() < 0.5, 1, "PT1S"^^xsd:dayTimeDuration) + "PT1S"^^xsd:dayTimeDuration AS ?v)
            FILTER(!BOUND(?v) || ?v = "PT2S"^^xsd:dayTimeDuration) }"#;
        let result = query(&graph, &format!("{PREFIXES}{body}")).unwrap();
        assert_eq!(result.rows[0][1].as_ref().unwrap().to_string(), "\"64\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    }

    #[test]
    fn canonical_answers_keep_the_error() {
        let graph = Graph::load_str("", "turtle").unwrap();
        let budget = QueryBudget { canonical_answers: true, ..QueryBudget::default() };
        for (short, found) in [("2024-01-31^date + P1D^dayTimeDuration", false), ("1 + 1", true)] {
            let body = format!("{PREFIXES}SELECT ({} AS ?v) {{}}", expression(short));
            let result = query_with_budget(&graph, &body, &budget).unwrap();
            assert_eq!(result.rows[0][0].is_some(), found, "{short}");
        }
    }

    #[test]
    fn a_limit_of_years_holds_for_results() {
        let graph = Graph::load_str("", "turtle").unwrap();
        let budget = QueryBudget { temporal_year_range: Some((1, 9999)), ..QueryBudget::default() };
        let run = |short: &str| {
            query_with_budget(&graph, &format!("{PREFIXES}SELECT (COALESCE({}, 1) AS ?v) {{}}", expression(short)), &budget)
                .map(|r| r.rows[0][0].as_ref().unwrap().to_string())
        };
        assert!(run("9999-12-31^date - P1D^dayTimeDuration").unwrap().starts_with("\"9999-12-30\""));
        for short in [
            "9999-12-31^date + P1D^dayTimeDuration",
            "0001-01-01T00:00:00Z^dateTime - PT1S^dayTimeDuration",
            "2024-01-01^date + P100000000000000000Y^yearMonthDuration",
        ] {
            let error = run(short).unwrap_err();
            assert!(error.contains("temporal-year"), "{short}: {error}");
        }
        // Not a date, so this is an ordinary error.
        assert!(run("10:00:00^time + P1M^yearMonthDuration").unwrap().starts_with("\"1\""));
    }
}
