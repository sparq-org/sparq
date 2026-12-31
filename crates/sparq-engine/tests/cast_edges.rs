//! Casts and accessors at the edges of their value spaces: years before 1, time zones of less
//! than an hour, and the numbers from which the spelling changes.

use sparq_core::Graph;

fn typed(term: &oxrdf::Term) -> String {
    term.to_string().replace("^^<http://www.w3.org/2001/XMLSchema#", "^").replace(['"', '>'], "")
}

/// Each expression over `$a`, its operand, and the value: with a constant, with a stored value,
/// and with one that the query computes.
fn check(cases: &[(&str, &str, &str)]) {
    for (expression, operand, expected) in cases {
        let ask = |graph: &Graph, operand: &str, pattern: &str| {
            let query = format!(
                "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ({} AS ?r) {{ {pattern} }}",
                expression.replace("$a", operand)
            );
            let result = sparq_engine::query(graph, &query).unwrap_or_else(|e| panic!("{query}: {e}"));
            result.rows[0][0].as_ref().map_or("-".into(), typed)
        };
        let empty = Graph::load_str("", "ttl").unwrap();
        assert_eq!(ask(&empty, operand, ""), *expected, "{expression} {operand}");
        let data = format!("@prefix xsd: <http://www.w3.org/2001/XMLSchema#> . <urn:s> <urn:p> {operand} .");
        let graph = Graph::load_str(&data, "ttl").unwrap();
        assert_eq!(ask(&graph, "?v", "?s <urn:p> ?v"), *expected, "{expression} ?v = {operand}");
        let computed = "BIND(STRDT(CONCAT(STR(?w), \"\"), DATATYPE(?w)) AS ?v)";
        let pattern = format!("?s <urn:p> ?w {computed}");
        assert_eq!(ask(&graph, "?v", &pattern), *expected, "{expression} computed {operand}");
    }
}

#[test]
fn a_date_time_keeps_its_day_in_any_year() {
    check(&[
        ("xsd:date($a)", "\"-0044-03-15T10:00:00\"^^xsd:dateTime", "-0044-03-15^date"),
        ("xsd:date($a)", "\"-0044-03-15T10:00:00-05:00\"^^xsd:dateTime", "-0044-03-15-05:00^date"),
        ("xsd:date($a)", "\"0000-01-01T00:00:00Z\"^^xsd:dateTime", "0000-01-01Z^date"),
        ("xsd:date($a)", "\"-0001-12-31T24:00:00\"^^xsd:dateTime", "0000-01-01^date"),
        ("xsd:date($a)", "\"0000-12-31T24:00:00\"^^xsd:dateTime", "0001-01-01^date"),
        ("xsd:date($a)", "\"0001-01-01T00:00:00\"^^xsd:dateTime", "0001-01-01^date"),
        ("xsd:date($a)", "\"12345-02-28T24:00:00Z\"^^xsd:dateTime", "12345-03-01Z^date"),
        ("xsd:date($a)", "\"2000-02-28T24:00:00Z\"^^xsd:dateTime", "2000-02-29Z^date"),
        ("xsd:date($a)", "\"2000-13-01T00:00:00Z\"^^xsd:dateTime", "-"),
        ("xsd:dateTime($a)", "\"-0044-03-15\"^^xsd:date", "-0044-03-15T00:00:00^dateTime"),
        ("xsd:dateTime($a)", "\"2000-01-01-05:00\"^^xsd:date", "2000-01-01T00:00:00-05:00^dateTime"),
        ("xsd:dateTime($a)", "\"2000-01-01Z\"^^xsd:date", "2000-01-01T00:00:00Z^dateTime"),
        ("xsd:dateTime($a)", "\"2000-01-32\"^^xsd:date", "-"),
        ("YEAR($a)", "\"-0044-03-15T10:00:00\"^^xsd:dateTime", "-44^integer"),
        ("YEAR($a)", "\"0000-03-15T10:00:00\"^^xsd:dateTime", "0^integer"),
    ]);
}

#[test]
fn a_time_zone_has_hours_and_minutes_only_where_they_count() {
    for (zone, duration) in [
        ("Z", "PT0S"),
        ("+00:00", "PT0S"),
        ("-00:00", "PT0S"),
        ("+00:30", "PT30M"),
        ("-00:01", "-PT1M"),
        ("+01:00", "PT1H"),
        ("-05:00", "-PT5H"),
        ("+05:45", "PT5H45M"),
        ("-14:00", "-PT14H"),
    ] {
        let time = format!("\"2000-01-01T00:00:00{zone}\"^^xsd:dateTime");
        check(&[
            ("TIMEZONE($a)", &time, &format!("{duration}^dayTimeDuration")),
            ("TZ($a)", &time, zone),
        ]);
    }
    check(&[
        ("TIMEZONE($a)", "\"2000-01-01T00:00:00\"^^xsd:dateTime", "-"),
        ("TZ($a)", "\"2000-01-01T00:00:00\"^^xsd:dateTime", ""),
        ("TIMEZONE($a)", "\"2000-01-01T00:00:00+14:01\"^^xsd:dateTime", "-"),
    ]);
}

/// The spelling of a cast number: as the approved tests of SPARQL 1.1 want it.
#[test]
fn numbers_change_their_spelling_at_a_limit() {
    check(&[
        ("xsd:double($a)", "999999999999999e0", "999999999999999.0^double"),
        ("xsd:double($a)", "1e15", "1000000000000000^double"),
        ("xsd:double($a)", "-1e15", "-1000000000000000^double"),
        ("xsd:double($a)", "0e0", "0.0^double"),
        ("xsd:float($a)", "\"8e14\"^^xsd:float", "800000000000000.0^float"),
        ("xsd:float($a)", "\"1.125899906842624e15\"^^xsd:float", "1125899900000000^float"),
        ("xsd:string($a)", "20.0", "20"),
        ("xsd:string($a)", "20.50", "20.5"),
        ("xsd:string($a)", "0.0", "0"),
        ("xsd:string($a)", "-100.00", "-100"),
        ("xsd:decimal($a)", "\"20\"", "20.0^decimal"),
        ("xsd:decimal($a)", "\"20.500\"", "20.5^decimal"),
    ]);
}

#[test]
fn substr_takes_computed_integers() {
    check(&[
        ("SUBSTR($a, 1 + 1)", "\"abcde\"", "bcde"),
        ("SUBSTR($a, 1 + 1, 4 - 2)", "\"abcde\"", "bc"),
        ("SUBSTR($a, STRLEN($a) - 1, STRLEN($a))", "\"abcde\"", "de"),
        ("SUBSTR($a, -(1), 3)", "\"abcde\"", "a"),
        ("SUBSTR($a, 9223372036854775807 + 1)", "\"abcde\"", ""),
        ("SUBSTR($a, -9223372036854775807 - 2, 9223372036854775807 + 4)", "\"abcde\"", "a"),
        ("SUBSTR($a, 1.0 + 1)", "\"abcde\"", "-"),
        ("SUBSTR($a, 5, 1)", "\"abcde\"", "e"),
        ("SUBSTR($a, 6, 1)", "\"abcde\"", ""),
        ("SUBSTR($a, 1, 0)", "\"abcde\"", ""),
    ]);
}
