//! `YEAR` to `TZ` for dates and times, `ADJUST`, and casts to times and durations (SEP-0002).
//! The expected values come from XPath F&O 3.1.

use sparq_core::Graph;
use sparq_engine::query;

const PREFIXES: &str = "PREFIX : <http://ex/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";
const ERROR: &str = "-";

/// The first cell of `SELECT (expression AS ?v)`, with `^` between a value and its datatype.
fn shown(result: Result<sparq_engine::QueryResult, String>, expression: &str) -> String {
    let result = result.unwrap_or_else(|e| panic!("{expression}: {e}"));
    let Some(term) = &result.rows[0][0] else { return ERROR.to_owned() };
    let text = term.to_string().replace("^^<http://www.w3.org/2001/XMLSchema#", "^").replace(['"', '>'], "");
    text.replace("^string", "")
}

#[cfg(not(feature = "sep-0002"))]
#[test]
fn without_the_feature_only_a_datetime_has_components() {
    let graph = Graph::load_str("", "turtle").unwrap();
    let run = |expression: &str| query(&graph, &format!("{PREFIXES}SELECT ({expression} AS ?v) {{}}"));
    for expression in [
        "YEAR(\"2024-05-06\"^^xsd:date)",
        "HOURS(\"12:34:56\"^^xsd:time)",
        "TZ(\"2024-05-06Z\"^^xsd:date)",
    ] {
        assert_eq!(shown(run(expression), expression), ERROR, "{expression}");
    }
    assert!(run("xsd:time(\"12:34:56\")").unwrap_err().contains("unsupported SPARQL function"));
    assert!(!sparq_engine::is_builtin_cast("http://www.w3.org/2001/XMLSchema#duration"));
}

#[cfg(feature = "sep-0002")]
mod with_the_feature {
    use super::*;
    use sparq_engine::{QueryBudget, query_with_budget};

    /// `"2024-05-06"^^xsd:date` for `2024-05-06^date`.
    fn literal(short: &str) -> String {
        match short.split_once('^') {
            Some((value, datatype)) => format!("\"{value}\"^^xsd:{datatype}"),
            None => format!("\"{short}\""),
        }
    }

    /// Checks a function with its first argument as a constant, a stored term, a term that an
    /// `EXISTS` takes from outside, and a term made by the query.
    fn check(cases: &[(&str, &str, &str)]) {
        for (function, argument, expected) in cases {
            let (name, rest) = function.split_once('(').unwrap_or((function, ")"));
            let call = |argument: &str| format!("{name}({argument}{rest}");
            let constant = literal(argument);
            let data = format!(
                "@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . :s :p {constant} ."
            );
            let graph = Graph::load_str(&data, "turtle").unwrap();
            for body in [
                format!("SELECT ({} AS ?v) {{}}", call(&constant)),
                format!("SELECT ?v {{ :s :p ?x BIND({} AS ?v) }}", call("?x")),
                format!("SELECT ({} AS ?v) {{ :s :p ?x }}", call("IF(true, ?x, 1)")),
                format!("SELECT (SAMPLE({}) AS ?v) {{ :s :p ?x }}", call("?x")),
                format!("SELECT ?v {{ VALUES ?x {{ {constant} {constant} }} BIND({} AS ?v) }}", call("?x")),
            ] {
                assert_eq!(shown(query(&graph, &format!("{PREFIXES}{body}")), &body), *expected, "{body}");
            }
            let found = format!(
                "SELECT (EXISTS {{ :s :p ?y FILTER(STR({}) = STR({})) }} AS ?v) {{ :s :p ?x }}",
                call("?x"),
                call(&constant)
            );
            let expected = format!("{}^boolean", *expected != ERROR);
            assert_eq!(shown(query(&graph, &format!("{PREFIXES}{found}")), &found), expected, "{found}");
        }
    }

    #[test]
    fn a_date_and_a_time_have_components() {
        check(&[
            ("YEAR", "1999-05-31^date", "1999^integer"),
            ("YEAR", "-0002-01-01+05:00^date", "-2^integer"),
            ("MONTH", "1999-05-31-05:00^date", "5^integer"),
            ("DAY", "2000-01-02+05:00^date", "2^integer"),
            ("HOURS", "11:23:00^time", "11^integer"),
            ("HOURS", "01:23:00+05:00^time", "1^integer"),
            ("HOURS", "24:00:00^time", "0^integer"),
            ("MINUTES", "13:45:10Z^time", "45^integer"),
            ("SECONDS", "13:20:10.50-05:00^time", "10.5^decimal"),
            ("TIMEZONE", "1999-05-31-05:00^date", "-PT5H^dayTimeDuration"),
            ("TIMEZONE", "2000-06-12Z^date", "PT0S^dayTimeDuration"),
            ("TIMEZONE", "13:20:00+05:30^time", "PT5H30M^dayTimeDuration"),
            ("TIMEZONE", "13:20:00^time", ERROR),
            ("TIMEZONE", "2000-06-12^date", ERROR),
            ("TZ", "2000-06-12-02:00^date", "-02:00"),
            ("TZ", "2000-06-12^date", ""),
            ("TZ", "13:20:00Z^time", "Z"),
            ("TZ", "13:20:00^time", ""),
        ]);
    }

    #[test]
    fn a_missing_component_is_an_error() {
        check(&[
            ("HOURS", "2024-05-06^date", ERROR),
            ("SECONDS", "2024-05-06Z^date", ERROR),
            ("YEAR", "12:34:56^time", ERROR),
            ("DAY", "12:34:56Z^time", ERROR),
            ("YEAR", "P1Y^duration", ERROR),
            ("YEAR", "2024-05^gYearMonth", ERROR),
            ("YEAR", "2024-05-06", ERROR),
            ("TZ", "PT1H^dayTimeDuration", ERROR),
            // Not dates or times.
            ("YEAR", "2023-02-29^date", ERROR),
            ("YEAR", "2024-05-06T00:00:00^date", ERROR),
            ("YEAR", ":^date", ERROR),
            ("YEAR", "2024-05-06\u{e9}+01:00^date", ERROR),
            ("DAY", "2024-05-06+15:00^date", ERROR),
            ("HOURS", "25:00:00^time", ERROR),
            ("TZ", "12:34^time", ERROR),
        ]);
    }

    #[test]
    fn adjust_moves_a_clock_to_another_time_zone() {
        const EAST: &str = "ADJUST(, \"PT10H\"^^xsd:dayTimeDuration)";
        const WEST: &str = "ADJUST(, \"-PT5H0M\"^^xsd:dayTimeDuration)";
        const UTC: &str = "ADJUST(, \"PT0S\"^^xsd:dayTimeDuration)";
        const INDIA: &str = "ADJUST(, \"PT5H30M\"^^xsd:dayTimeDuration)";
        check(&[
            (WEST, "2002-03-07T10:00:00^dateTime", "2002-03-07T10:00:00-05:00^dateTime"),
            (WEST, "2002-03-07T10:00:00-07:00^dateTime", "2002-03-07T12:00:00-05:00^dateTime"),
            (EAST, "2002-03-07T10:00:00.250-07:00^dateTimeStamp", "2002-03-08T03:00:00.25+10:00^dateTime"),
            (UTC, "2002-03-07T00:00:00+01:00^dateTime", "2002-03-06T23:00:00Z^dateTime"),
            (INDIA, "2023-12-31T18:30:00Z^dateTime", "2024-01-01T00:00:00+05:30^dateTime"),
            (WEST, "2002-03-07^date", "2002-03-07-05:00^date"),
            (WEST, "2002-03-07-07:00^date", "2002-03-07-05:00^date"),
            (EAST, "2002-03-07+14:00^date", "2002-03-06+10:00^date"),
            (WEST, "2024-03-01Z^date", "2024-02-29-05:00^date"),
            (WEST, "10:00:00^time", "10:00:00-05:00^time"),
            (WEST, "10:00:00-07:00^time", "12:00:00-05:00^time"),
            (EAST, "10:00:00-07:00^time", "03:00:00+10:00^time"),
            (WEST, "00:30:00Z^time", "19:30:00-05:00^time"),
            (WEST, "P1D^dayTimeDuration", ERROR),
            (WEST, "2002-03-07", ERROR),
            (WEST, "2002-02-30^date", ERROR),
        ]);
    }

    #[test]
    fn adjust_takes_whole_minutes_up_to_fourteen_hours() {
        let graph = Graph::load_str("", "turtle").unwrap();
        for (zone, expected) in [
            ("PT14H^dayTimeDuration", "2024-05-06+14:00^date"),
            ("-PT840M^dayTimeDuration", "2024-05-06-14:00^date"),
            ("-PT30M^dayTimeDuration", "2024-05-06-00:30^date"),
            ("PT14H1M^dayTimeDuration", ERROR),
            ("-PT14H1M^dayTimeDuration", ERROR),
            ("PT1H0.5S^dayTimeDuration", ERROR),
            ("PT1S^dayTimeDuration", ERROR),
            ("PT1H^duration", ERROR),
            ("P0M^yearMonthDuration", ERROR),
            ("1^integer", ERROR),
            ("", ERROR),
        ] {
            let call = format!("ADJUST(\"2024-05-06\"^^xsd:date, {})", literal(zone));
            let body = format!("{PREFIXES}SELECT ({call} AS ?v) {{}}");
            assert_eq!(shown(query(&graph, &body), &call), expected, "{call}");
        }
        let unbound = "ADJUST(\"2024-05-06\"^^xsd:date, ?none)";
        assert_eq!(shown(query(&graph, &format!("{PREFIXES}SELECT ({unbound} AS ?v) {{}}")), unbound), ERROR);
    }

    #[test]
    fn casts_make_times_and_durations() {
        check(&[
            ("xsd:time", "13:20:00-05:00", "13:20:00-05:00^time"),
            ("xsd:time", " 13:20:00.50\\n", "13:20:00.5^time"),
            ("xsd:time", "13:20:00.50^time", "13:20:00.5^time"),
            ("xsd:time", "1999-05-31T13:20:00.50-05:00^dateTime", "13:20:00.5-05:00^time"),
            ("xsd:time", "1999-05-31T24:00:00^dateTime", "00:00:00^time"),
            ("xsd:time", "-0044-03-15T09:00:00Z^dateTimeStamp", "09:00:00Z^time"),
            ("xsd:time", "1999-05-31^date", ERROR),
            ("xsd:time", "13:20", ERROR),
            ("xsd:time", "PT1H^dayTimeDuration", ERROR),
            ("xsd:time", "1^integer", ERROR),
            ("xsd:duration", "P1Y2M3DT10H30M", "P1Y2M3DT10H30M^duration"),
            ("xsd:duration", "PT60M^dayTimeDuration", "PT1H^duration"),
            ("xsd:duration", "P14M^yearMonthDuration", "P1Y2M^duration"),
            ("xsd:duration", "PT60M^duration", "PT1H^duration"),
            ("xsd:duration", "P", ERROR),
            ("xsd:duration", "13:20:00^time", ERROR),
            ("xsd:dayTimeDuration", "P1DT1S", "P1DT1S^dayTimeDuration"),
            ("xsd:dayTimeDuration", "-P1Y2M3DT1.50S^duration", "-P3DT1.5S^dayTimeDuration"),
            ("xsd:dayTimeDuration", "P3Y^yearMonthDuration", "PT0S^dayTimeDuration"),
            ("xsd:dayTimeDuration", "P1M", ERROR),
            ("xsd:dayTimeDuration", "2024-05-06^date", ERROR),
            ("xsd:yearMonthDuration", "P14M", "P1Y2M^yearMonthDuration"),
            ("xsd:yearMonthDuration", "-P1Y2M3DT1S^duration", "-P1Y2M^yearMonthDuration"),
            ("xsd:yearMonthDuration", "P3D^dayTimeDuration", "P0M^yearMonthDuration"),
            ("xsd:yearMonthDuration", "P1D", ERROR),
        ]);
        for name in ["time", "duration", "dayTimeDuration", "yearMonthDuration"] {
            assert!(sparq_engine::is_builtin_cast(&format!("http://www.w3.org/2001/XMLSchema#{name}")));
        }
        let tagged = "xsd:time(\"13:20:00\"@en)";
        let graph = Graph::load_str("", "turtle").unwrap();
        assert_eq!(shown(query(&graph, &format!("{PREFIXES}SELECT ({tagged} AS ?v) {{}}")), tagged), ERROR);
    }

    #[test]
    fn components_filter_and_group() {
        let data = r#"@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
            :a :day "2024-05-06"^^xsd:date ; :at "09:30:00"^^xsd:time .
            :b :day "2023-05-07"^^xsd:date ; :at "18:00:00"^^xsd:time ."#;
        let graph = Graph::load_str(data, "turtle").unwrap();
        let body = "SELECT (ADJUST(?t, xsd:dayTimeDuration(\"PT1H\")) - xsd:time(\"00:00:00Z\") AS ?v)
            { ?s :day ?d ; :at ?t FILTER(YEAR(?d) = 2024 && HOURS(?t) < 12) }";
        let result = query(&graph, &format!("{PREFIXES}{body}"));
        assert_eq!(result.as_ref().unwrap().rows.len(), 1);
        assert_eq!(shown(result, body), "PT8H30M^dayTimeDuration");
        let years = "SELECT ?y { ?s :day ?d } GROUP BY (YEAR(?d) AS ?y) ORDER BY ?y";
        let result = query(&graph, &format!("{PREFIXES}{years}"));
        assert_eq!(result.as_ref().unwrap().rows.len(), 2);
        assert_eq!(shown(result, years), "2023^integer");
    }

    #[test]
    fn canonical_answers_are_those_of_sparql_1_1() {
        let graph = Graph::load_str("", "turtle").unwrap();
        let budget = QueryBudget { canonical_answers: true, ..QueryBudget::default() };
        let run = |call: &str| query_with_budget(&graph, &format!("{PREFIXES}SELECT ({call} AS ?v) {{}}"), &budget);
        for call in [
            "YEAR(\"2024-05-06\"^^xsd:date)",
            "HOURS(\"12:34:56\"^^xsd:time)",
            "TZ(\"2024-05-06Z\"^^xsd:date)",
            "TIMEZONE(\"12:34:56Z\"^^xsd:time)",
        ] {
            assert_eq!(shown(run(call), call), ERROR, "{call}");
        }
        for call in ["xsd:time(\"12:34:56\")", "ADJUST(\"12:34:56\"^^xsd:time, \"PT1H\"^^xsd:dayTimeDuration)"] {
            assert!(run(call).unwrap_err().contains("unsupported SPARQL function"), "{call}");
        }
        let year = "YEAR(\"2024-05-06T00:00:00\"^^xsd:dateTime)";
        assert_eq!(shown(run(year), year), "2024^integer");
    }

    #[test]
    fn a_limit_of_years_holds_for_adjusted_dates() {
        let graph = Graph::load_str("", "turtle").unwrap();
        let budget = QueryBudget { temporal_year_range: Some((1, 9999)), ..QueryBudget::default() };
        let run = |date: &str| {
            let call = format!("ADJUST({}, \"PT14H\"^^xsd:dayTimeDuration)", literal(date));
            query_with_budget(&graph, &format!("{PREFIXES}SELECT ({call} AS ?v) {{}}"), &budget)
        };
        assert_eq!(shown(run("9999-12-31T09:59:59Z^dateTime"), "in range"), "9999-12-31T23:59:59+14:00^dateTime");
        assert!(run("9999-12-31T10:00:00Z^dateTime").unwrap_err().contains("temporal-year"));
    }
}
