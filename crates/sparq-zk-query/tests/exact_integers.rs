//! Integer arithmetic beyond 64 bits, a deliberate deviation from the engine.
//! A private value, a VALUES member and a constant must give the same exact
//! term. A number outside the signed 128-bit range is refused.
#[path = "support/fixture.rs"]
mod fixture_support;

use fixture_support::{dataset, FixtureEncoder};
use oxrdf::Term;
use sparq_zk_query::{
    answer::Answer, capacity::Bounds, interp::evaluate_with_vocabulary, lower::lower, Error,
};

const MAX: &str = "170141183460469231731687303715884105727";
const MIN: &str = "-170141183460469231731687303715884105728";
const OVER: &str = "170141183460469231731687303715884105728";

const BOUNDS: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 8,
};

fn typed(value: &str) -> String {
    let (lexical, datatype) = value.split_once('^').unwrap_or((value, "integer"));
    if datatype == "string" {
        return format!("\"{lexical}\"");
    }
    format!("\"{lexical}\"^^<http://www.w3.org/2001/XMLSchema#{datatype}>")
}

fn run(query: &str, rdf: &str) -> Result<Vec<Vec<Option<Term>>>, Error> {
    let plan = lower(query, BOUNDS)?;
    let (cells, vocabulary) = dataset(rdf);
    let trace = evaluate_with_vocabulary(&plan, &cells, &FixtureEncoder, vocabulary.clone())?;
    match Answer::release(&trace.result, &plan, &vocabulary, &FixtureEncoder)? {
        Answer::Select { rows, .. } => Ok(rows),
        _ => unreachable!("SELECT query"),
    }
}

fn engine(query: &str, rdf: &str) -> Vec<Vec<Option<Term>>> {
    let graph = sparq_core::Graph::load_str(rdf, "ntriples").unwrap();
    sparq_engine::query(&graph, query).unwrap().rows
}

#[derive(Clone, Copy, Debug)]
enum Expected {
    /// A value which the engine rounds, spells otherwise or does not define.
    Exact(&'static str),
    /// Both implementations must return this exact term.
    Agree(&'static str),
    /// The query leaves the binding unbound, but the engine returns this term.
    EngineOnly(&'static str),
    /// A SPARQL error where the engine has a value.
    Error,
    /// The engine's own answer.
    Engine,
    /// An error by the SPARQL operator table. The engine may compare spellings.
    NoValue,
    Refused,
}
use Expected::{Agree, Engine, EngineOnly, Error as Unbound, Exact, NoValue, Refused};

fn check(expected: Expected, query: &str, rdf: &str) -> Result<(), String> {
    let actual = run(query, rdf);
    let fail = |what: &str| {
        Err(format!(
            "{what} {expected:?}, got {actual:?}\n{query}\n{rdf}"
        ))
    };
    match (expected, &actual) {
        (Refused, Err(Error::Capacity(_))) => Ok(()),
        (Agree(value) | EngineOnly(value), Ok(rows)) => {
            let term = typed(value).parse::<Term>().unwrap();
            let binding = matches!(expected, Agree(_)).then_some(term.clone());
            if *rows != [[binding]] {
                return fail("expected");
            }
            // These casts have the same engine result with or without SEP-0002.
            let graph = sparq_core::Graph::load_str(rdf, "ntriples").unwrap();
            let budget = sparq_engine::QueryBudget {
                canonical_answers: true,
                ..Default::default()
            };
            let canonical = sparq_engine::query_with_budget(&graph, query, &budget).unwrap();
            let default = sparq_engine::query(&graph, query).unwrap();
            if canonical.rows != [[Some(term)]] || default.rows != canonical.rows {
                return fail(&format!(
                    "engine returned {:?} (canonical {:?}) for",
                    default.rows, canonical.rows
                ));
            }
            Ok(())
        }
        (Exact(value), Ok(rows)) => {
            let term = rows[0][0].as_ref().map(ToString::to_string);
            if rows.len() != 1 || term != Some(typed(value)) {
                return fail("expected");
            }
            if engine(query, rdf) == *rows {
                return fail("the engine agrees with");
            }
            Ok(())
        }
        (Unbound, Ok(rows)) if rows[0][0].is_none() && engine(query, rdf) != *rows => Ok(()),
        (Engine, Ok(rows)) if engine(query, rdf) == *rows => Ok(()),
        (NoValue, Ok(rows)) if *rows == [[None]] => Ok(()),
        _ => fail("expected"),
    }
}

/// `{x}` and `{y}` are read from the data, from VALUES or as constants.
fn everywhere(cases: &[(&str, &str, &str, Expected)]) {
    let mut failures = vec![];
    for &(e, x, y, expected) in cases {
        let (x, y) = (typed(x), typed(y));
        let vars = e.replace("{x}", "?x").replace("{y}", "?y");
        let constants = e.replace("{x}", &x).replace("{y}", &y);
        let half = e.replace("{x}", "?x").replace("{y}", &y);
        let data = format!("<urn:s> <urn:p> {x} .\n<urn:s> <urn:q> {y} .\n");
        let head = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?r";
        for query in [
            format!("{head} {{ ?s <urn:p> ?x . ?s <urn:q> ?y BIND({vars} AS ?r) }}"),
            format!("{head} {{ ?s <urn:p> ?x BIND({half} AS ?r) }}"),
            format!("{head} {{ VALUES (?x ?y) {{ ({x} {y}) }} BIND({vars} AS ?r) }}"),
            format!("{head} {{ ?s <urn:p> ?z BIND({constants} AS ?r) }}"),
            format!("{head} {{ BIND({constants} AS ?r) }}"),
        ] {
            failures.extend(check(expected, &query, &data).err());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn arithmetic_is_exact_or_refused() {
    everywhere(&[
        (
            "{x} + {y}",
            "9223372036854775807",
            "1",
            Exact("9223372036854775808"),
        ),
        (
            "{x} + {y}",
            "9223372036854775808",
            "1",
            Exact("9223372036854775809"),
        ),
        ("{x} + {y}", "9223372036854775806", "1", Engine),
        (
            "{x} - {y}",
            "-9223372036854775808",
            "1",
            Exact("-9223372036854775809"),
        ),
        (
            "{x} - {y}",
            "9223372036854775808",
            "1",
            Exact("9223372036854775807"),
        ),
        (
            "{x} * {y}",
            "4294967296",
            "-4294967296",
            Exact("-18446744073709551616"),
        ),
        (
            "{x} + {y}",
            "99999999999999999999999999999999999999",
            "1",
            Exact("100000000000000000000000000000000000000"),
        ),
        ("{x} - {y}", MAX, "-1", Refused),
        ("{x} + {y}", MAX, "0", Exact(MAX)),
        (
            "{x} - {y}",
            "-170141183460469231731687303715884105727",
            "1",
            Exact(MIN),
        ),
        ("{x} - {y}", MIN, "1", Refused),
        ("{x} * {y}", MIN, "-1", Refused),
        (
            "{x} + {y}",
            "12345678901234567890123456789012345678901",
            "1",
            Refused,
        ),
        (
            "{x} + {y}",
            "1",
            "123456789012345678901234567890123456789012",
            Refused,
        ),
        ("{x} + {y}", OVER, "1e0^double", Refused),
        ("{x} + {y}", OVER, "a^string", Engine),
        ("{x} + {y}", "9223372036854775808", "a^string", Engine),
        ("{x} + {y}", "9223372036854775808", "1e0^double", Engine),
        ("{x} + {y}", "9223372036854775808", "0.5^decimal", Engine),
        ("{x} * {y}", "9223372036854775808", "1.0^decimal", Engine),
    ]);
}

#[test]
fn division_is_a_decimal_or_refused() {
    everywhere(&[
        ("{x} / {y}", "1000000000000000000000000", "3", Refused),
        ("{x} / {y}", "1000000000000000000000000000000", "3", Refused),
        ("{x} / {y}", "10000000000000000000", "4", Engine),
        ("{x} / {y}", "9223372036854775808", "0", Engine),
        ("{x} / {y}", OVER, "0", Engine),
        ("{x} / {y}", OVER, "2", Refused),
        ("{x} / {y}", MAX, "1", Refused),
    ]);
}

#[test]
fn unary_operations_keep_the_integer_type() {
    everywhere(&[
        (
            "-{x}",
            "9223372036854775808",
            "0",
            Exact("-9223372036854775808"),
        ),
        (
            "-{x}",
            "-9223372036854775808",
            "0",
            Exact("9223372036854775808"),
        ),
        ("-{x}", MIN, "0", Refused),
        ("-{x}", OVER, "0", Refused),
        ("+{x}", OVER, "0", Engine),
        (
            "ABS({x})",
            "-9223372036854775808",
            "0",
            Exact("9223372036854775808"),
        ),
        ("ABS({x})", MIN, "0", Refused),
        (
            "ROUND({x})",
            "18446744073709551616",
            "0",
            Exact("18446744073709551616"),
        ),
        ("CEIL({x})", MIN, "0", Exact(MIN)),
        ("FLOOR({x})", MAX, "0", Exact(MAX)),
        ("FLOOR({x})", OVER, "0", Refused),
        (
            "CEIL({x})",
            "9223372036854775807.5^decimal",
            "0",
            Exact("9223372036854775808.0^decimal"),
        ),
    ]);
}

#[test]
fn casts_are_exact_or_refused() {
    everywhere(&[
        (
            "xsd:integer({x})",
            "9223372036854775809",
            "0",
            Exact("9223372036854775809"),
        ),
        (
            "xsd:integer({x})",
            "9223372036854775809^string",
            "0",
            Exact("9223372036854775809"),
        ),
        (
            "xsd:integer({x})",
            "-9223372036854775809.75^decimal",
            "0",
            Exact("-9223372036854775809"),
        ),
        (
            "xsd:integer({x})",
            "1E19^double",
            "0",
            Exact("10000000000000000000"),
        ),
        (
            "xsd:integer({x})",
            "-1E19^float",
            "0",
            Exact("-9999999980506447872"),
        ),
        ("xsd:integer({x})", "1E39^double", "0", Refused),
        ("xsd:integer({x})", "INF^double", "0", Engine),
        ("xsd:integer({x})", "NaN^float", "0", Engine),
        ("xsd:integer({x})", OVER, "0", Refused),
        (
            "xsd:integer({x})",
            "170141183460469231731687303715884105728^string",
            "0",
            Refused,
        ),
        ("xsd:integer({x})", "1.5^string", "0", Engine),
        (
            "xsd:decimal({x})",
            "9223372036854775809",
            "0",
            Exact("9223372036854775809.0^decimal"),
        ),
        ("xsd:decimal({x})", OVER, "0", Refused),
        (
            "xsd:decimal({x})",
            "170141183460469231731687303715884105728^string",
            "0",
            Refused,
        ),
        (
            "xsd:double({x})",
            "9223372036854775809",
            "0",
            Exact("9.223372036854776E18^double"),
        ),
        ("xsd:double({x})", OVER, "0", Refused),
        ("xsd:boolean({x})", "9223372036854775809", "0", Engine),
        ("xsd:boolean({x})", OVER, "0", Refused),
        ("xsd:string({x})", OVER, "0", Engine),
    ]);
}

/// PLAN-25: every computed number is canonical, and unary plus computes none.
#[test]
fn computed_numbers_have_the_canonical_form() {
    everywhere(&[
        ("{x} + {y}", "1.50^decimal", "1.50^decimal", Engine),
        ("{x} + {y}", "1^double", "1", Exact("2.0E0^double")),
        (
            "{x} * {y}",
            "1e5^double",
            "1e5^double",
            Exact("1.0E10^double"),
        ),
        ("{x} / {y}", "4", "2", Engine),
        ("{x} - {y}", "0^double", "0^double", Exact("0.0E0^double")),
        ("{x} * {y}", "3e38^float", "10^float", Engine),
        ("{x} * {y}", "-1e308^double", "10", Engine),
        (
            "{x} * {y}",
            "2.384185791015625E-7^double",
            "2.384185791015625E-7^double",
            Exact("5.6843418860808015E-14^double"),
        ),
        ("+{x}", "007.50^decimal", "0", Engine),
        ("+{x}", "1e0^double", "0", Engine),
        ("-{x}", "007.50^decimal", "0", Engine),
        ("-{x}", "0^double", "0", Exact("-0.0E0^double")),
        ("ABS({x})", "-10^float", "0", Exact("1.0E1^float")),
        ("ROUND({x})", "2.5^decimal", "0", Exact("3.0^decimal")),
        ("CEIL({x})", "-0.5^double", "0", Exact("-0.0E0^double")),
        (
            "xsd:decimal({x})",
            "007.50^decimal",
            "0",
            Exact("7.5^decimal"),
        ),
        ("xsd:double({x})", "1^double", "0", Exact("1.0E0^double")),
        ("xsd:float({x})", "+INF^float", "0", Engine),
        ("xsd:integer({x})", "+007", "0", Engine),
    ]);
}

/// PLAN-25: a cast reads the exact value, not a shortest spelling.
#[test]
fn casts_read_the_exact_value() {
    everywhere(&[
        ("xsd:decimal({x})", "1.1^float", "0", Exact("1.10000002384185791^decimal")),
        ("xsd:decimal({x})", "1e23^double", "0", Exact("99999999999999991611392.0^decimal")),
        ("xsd:decimal({x})", "0.0000019073486328125^double", "0", Exact("0.000001907348632812^decimal")),
        ("xsd:decimal({x})", "1e300^double", "0", Exact("1000000000000000052504760255204420248704468581108159154915854115511802457988908195786371375080447864043704443832883878176942523235360430575644792184786706982848387200926575803737830233794788090059368953234970799945081119038967640880074652742780142494579258788820056842838115669472196386865459400540160.0^decimal")),
        ("xsd:float({x})", "1.000000059604644775390625^double", "0", Exact("1.0E0^float")),
        ("xsd:float({x})", "0.1e0^double", "0", Exact("1.0E-1^float")),
        ("xsd:float({x})", "-1e-50^double", "0", Exact("-0.0E0^float")),
        ("xsd:float({x})", "1e39^double", "0", Engine),
        ("xsd:float({x})", "1e39^string", "0", Engine),
        ("xsd:string({x})", "1000000^double", "0", Agree("1.0E6^string")),
        ("xsd:string({x})", "999999.5^double", "0", Engine),
        ("xsd:string({x})", "0.000001^double", "0", Engine),
        ("xsd:string({x})", "-0^double", "0", Engine),
        ("xsd:string({x})", "1.50^decimal", "0", Engine),
        ("xsd:string({x})", "2024-12-31T24:00:00+00:00^dateTime", "0", Exact("2025-01-01T00:00:00Z^string")),
        ("xsd:string({x})", "99999999999999999999-12-31T24:00:00^dateTime", "0", Exact("100000000000000000000-01-01T00:00:00^string")),
        ("xsd:decimal({x})", " 1.0000000000000000000000000000000000000000 ^string", "0", Exact("1.0^decimal")),
        ("xsd:boolean({x})", " 1 ^string", "0", Engine),
    ]);
}

/// PLAN-25: any other source, and an invalid literal, is an error.
#[test]
fn casts_have_the_sources_of_sparql() {
    everywhere(&[
        ("xsd:string({x})", "2024-01-01^date", "0", Engine),
        ("xsd:string({x})", "x^date", "0", Engine),
        (
            "xsd:string({x})",
            "2024-01-01T24:00:00Z^dateTimeStamp",
            "0",
            Engine,
        ),
        ("xsd:string({x})", "P1D^dayTimeDuration", "0", Engine),
        ("xsd:string({x})", "x^integer", "0", Unbound),
        ("xsd:string({x})", "300^byte", "0", Unbound),
        ("xsd:string({x})", "x^boolean", "0", Unbound),
        ("xsd:string({x})", "x^dateTime", "0", Unbound),
        (
            "xsd:dateTime({x})",
            "2024-01-01T00:00:00Z^dateTimeStamp",
            "0",
            Unbound,
        ),
        // The engine also accepts xsd:date and supplies midnight (XPath F&O §19.1.6).
        (
            "xsd:dateTime({x})",
            "2024-01-01^date",
            "0",
            EngineOnly("2024-01-01T00:00:00^dateTime"),
        ),
        ("xsd:integer({x})", "1.0^string", "0", Engine),
        ("xsd:boolean({x})", "yes^string", "0", Engine),
        ("xsd:boolean({x})", "x^boolean", "0", Engine),
        ("xsd:integer({x})", "INF^double", "0", Engine),
        ("xsd:decimal({x})", "NaN^float", "0", Engine),
        ("xsd:double({x})", "inf^string", "0", Engine),
    ]);
}

/// PLAN-25: 24:00:00 is midnight of the next day, and a dateTimeStamp is an error.
#[test]
fn calendar_functions_use_the_value() {
    everywhere(&[
        ("DAY({x})", "2024-02-28T24:00:00^dateTime", "0", Engine),
        ("YEAR({x})", "-0001-12-31T24:00:00^dateTime", "0", Engine),
        (
            "SECONDS({x})",
            "2024-01-01T00:00:03^dateTime",
            "0",
            Exact("3.0^decimal"),
        ),
        (
            "SECONDS({x})",
            "2024-01-01T00:00:03.500^dateTime",
            "0",
            Engine,
        ),
        ("TZ({x})", "2024-01-01T00:00:03+00:00^dateTime", "0", Engine),
        (
            "xsd:dateTime({x})",
            "2024-01-01T24:00:00.0^dateTime",
            "0",
            Engine,
        ),
        (
            "xsd:dateTime({x})",
            " 2024-01-01T24:00:00.0 ^string",
            "0",
            Engine,
        ),
        (
            "YEAR({x})",
            "2024-01-01T00:00:03Z^dateTimeStamp",
            "0",
            Unbound,
        ),
        (
            "SECONDS({x})",
            "2024-01-01T00:00:03Z^dateTimeStamp",
            "0",
            Unbound,
        ),
        (
            "TZ({x})",
            "2024-01-01T00:00:03Z^dateTimeStamp",
            "0",
            Unbound,
        ),
        (
            "TIMEZONE({x})",
            "2024-01-01T00:00:03Z^dateTimeStamp",
            "0",
            Unbound,
        ),
    ]);
}

/// PLAN-25: errors of STRDT and REPLACE, and any xsd:string is a string.
#[test]
fn string_functions_follow_the_text() {
    everywhere(&[
        (
            "STRDT({x}, <http://www.w3.org/1999/02/22-rdf-syntax-ns#langString>)",
            "a^string",
            "0",
            Unbound,
        ),
        (
            "STRDT({x}, <http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString>)",
            "a^string",
            "0",
            Unbound,
        ),
        (r#"REPLACE({x}, "b*", "-")"#, "abc^string", "0", Unbound),
        (r#"REPLACE({x}, "b+", "-")"#, "abc^string", "0", Engine),
        (r#"REPLACE({x}, "^", "-")"#, "abc^string", "0", Unbound),
        ("STRLEN({x})", "a\\uFFFFb^string", "0", Engine),
        (r#"CONTAINS({x}, "b")"#, "a\\u0000b^string", "0", Engine),
        ("xsd:string({x})", "a\\uFFFEb^string", "0", Unbound),
    ]);
}

#[test]
fn comparisons_and_conditions_use_exact_values() {
    everywhere(&[
        (
            "({x} + {y} = 9223372036854775809)",
            "9223372036854775807",
            "1",
            Engine,
        ),
        (
            "(({x} + {y}) / 1 = 9223372036854775808)",
            "9223372036854775807",
            "1",
            Engine,
        ),
        (
            "({x} + {y} IN (9223372036854775809, 9223372036854775807))",
            "9223372036854775807",
            "1",
            Exact("false^boolean"),
        ),
        ("({x} * {y} > 0)", MAX, "2", Refused),
        ("({x} - {y} < 1E0)", OVER, "1", Refused),
        (
            "IF({x} + {y} > 9223372036854775807, {x} - {y}, 0)",
            "9223372036854775809",
            "1",
            Exact("9223372036854775808"),
        ),
        (
            "(9223372036854775808 IN ({x} + {y}, 0))",
            "9223372036854775807",
            "1",
            Engine,
        ),
    ]);
    // Term functions of a computed operand need public operands.
    for (e, value) in [
        ("STR(?x + 1)", "9223372036854775808^string"),
        (
            "(DATATYPE(?x + 1) = <http://www.w3.org/2001/XMLSchema#integer>)",
            "true^boolean",
        ),
    ] {
        let query = format!("SELECT ?r {{ VALUES ?x {{ 9223372036854775807 }} BIND({e} AS ?r) }}");
        check(Exact(value), &query, "<urn:s> <urn:p> <urn:o> .").unwrap();
    }
}

#[test]
fn an_unused_public_branch_cannot_refuse() {
    for query in [
        format!("SELECT ?r {{ BIND(IF(true, 1, {MAX} + 1) AS ?r) }}"),
        format!("SELECT ?r {{ BIND(COALESCE(1/0, 2, {MAX} * {MAX}) AS ?r) }}"),
        format!("SELECT ?r {{ VALUES ?x {{ {MAX} }} BIND(IF(?x > 0, 1, ?x + 1) AS ?r) }}"),
    ] {
        check(Engine, &query, "<urn:s> <urn:p> <urn:o> .").unwrap();
    }
    let query = format!("SELECT ?s {{ ?s <urn:p> ?x FILTER(?x < {MAX} + 1) }}");
    assert!(matches!(lower(&query, BOUNDS), Err(Error::Capacity(_))));
}

#[test]
fn totals_are_exact_or_refused() {
    let cases: &[(&str, &[&str], Expected)] = &[
        (
            "SUM(?x)",
            &["9223372036854775807", "1"],
            Exact("9223372036854775808"),
        ),
        (
            "SUM(?x)",
            &["-9223372036854775808", "-1"],
            Exact("-9223372036854775809"),
        ),
        (
            "SUM(?x)",
            &["9223372036854775808"],
            Exact("9223372036854775808"),
        ),
        ("SUM(?x)", &[MAX, "1"], Refused),
        ("SUM(?x)", &[OVER], Refused),
        ("SUM(?x)", &[OVER, "a^string"], Engine),
        ("SUM(?x)", &["9223372036854775807", "1", "a^string"], Engine),
        (
            "SUM(?x)",
            &["9223372036854775807", "1", "0.5^decimal"],
            Exact("9223372036854775808.5^decimal"),
        ),
        (
            "SUM(?x)",
            &["9223372036854775807", "1", "1^float"],
            Exact("9.223372E18^float"),
        ),
        (
            "AVG(?x)",
            &["9223372036854775807", "1"],
            Exact("4611686018427387904.0^decimal"),
        ),
        ("AVG(?x)", &["1000000000000000000000000", "1", "0"], Refused),
        (
            "SUM(?x + 1)",
            &["9223372036854775807", "2"],
            Exact("9223372036854775811"),
        ),
        (
            "MAX(?x + 1)",
            &["9223372036854775807", "2"],
            Exact("9223372036854775808"),
        ),
        (
            "MIN(-?x)",
            &["-9223372036854775808", "-9223372036854775809"],
            Exact("9223372036854775808"),
        ),
    ];
    let mut failures = vec![];
    for &(aggregate, members, expected) in cases {
        let terms: Vec<_> = members.iter().map(|m| typed(m)).collect();
        let data: String = (terms.iter().enumerate())
            .map(|(i, t)| format!("<urn:s{i}> <urn:p> {t} .\n"))
            .collect();
        for body in [
            "?s <urn:p> ?x".into(),
            format!("VALUES ?x {{ {} }}", terms.join(" ")),
        ] {
            for query in [
                format!("SELECT ({aggregate} AS ?r) {{ {body} }}"),
                format!("SELECT ?r {{ SELECT ({aggregate} AS ?r) ?k {{ {body} BIND(1 AS ?k) }} GROUP BY ?k }}"),
            ] {
                failures.extend(check(expected, &query, &data).err());
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn absolute_order_is_exact_or_refused() {
    let rdf = |x: &str, y: &str| {
        let (x, y) = (typed(x), typed(y));
        format!("<urn:a> <urn:p> {x} .\n<urn:b> <urn:p> {y} .\n")
    };
    for direction in ["ASC", "DESC"] {
        let query = format!("SELECT ?s {{ ?s <urn:p> ?x }} ORDER BY {direction}(ABS(?x)) ?s");
        for (x, y) in [
            ("-9223372036854775808", "9223372036854775807"),
            ("9223372036854775807", "-9223372036854775808"),
            ("-9223372036854775809", "9223372036854775808"),
            ("-170141183460469231731687303715884105727", MAX),
            (MAX, "a^string"),
        ] {
            check(Engine, &query, &rdf(x, y)).unwrap();
        }
        // The absolute value of the least integer is out of range.
        check(Refused, &query, &rdf(MIN, MAX)).unwrap();
        check(Refused, &query, &rdf("a^string", MIN)).unwrap();
        check(Refused, &query, &rdf(OVER, "1")).unwrap();
        check(Refused, &query, &rdf("a^string", OVER)).unwrap();
    }
    let raw = "SELECT ?s { ?s <urn:p> ?x } ORDER BY ?x";
    check(Engine, raw, &rdf(OVER, MAX)).unwrap();
}

#[test]
fn unordered_families_have_no_order_and_double_spelling_follows_the_engine() {
    let iri = |v: &str| format!("\"{v}\"^^<http://www.w3.org/2001/XMLSchema#anyURI>");
    for (x, y) in [
        ("\"a\"@en".to_owned(), "\"b\"@en".to_owned()),
        ("\"a\"@en".to_owned(), "\"b\"@fr".to_owned()),
        ("\"a\"@en".to_owned(), "\"b\"".to_owned()),
        (iri("urn:a"), iri("urn:b")),
        (iri("urn:a"), iri("urn:a")),
    ] {
        let rdf = format!("<urn:s> <urn:p> {x} .\n<urn:s> <urn:q> {y} .\n");
        for op in ["<", "<=", ">", ">="] {
            for query in [
                format!("SELECT ?r {{ ?s <urn:p> ?x . ?s <urn:q> ?y BIND(?x {op} ?y AS ?r) }}"),
                format!("SELECT ?r {{ ?s <urn:p> ?x BIND(?x {op} {y} AS ?r) }}"),
                format!("SELECT ?r {{ BIND({x} {op} {y} AS ?r) }}"),
            ] {
                check(NoValue, &query, &rdf).unwrap();
            }
        }
    }
    everywhere(&[
        (
            "xsd:string({x})",
            "1E10^double",
            "0",
            Agree("1.0E10^string"),
        ),
        (
            "xsd:string({x})",
            "10000000000^double",
            "0",
            Agree("1.0E10^string"),
        ),
        ("STR({x})", "1E10^double", "0", Engine),
    ]);
}

/// The circuit reads at most 512 digits of a number. A computed string reaches
/// that limit through a cast or a new datatype, whatever the later use.
#[test]
fn a_longer_number_in_a_computed_string_is_refused() {
    let rdf = "<urn:s> <urn:p> \"1\" .\n";
    for operation in [
        "STRDT(?z, xsd:double)",
        "STRDT(?z, xsd:decimal)",
        "xsd:boolean(?z)",
        "xsd:string(?z)",
        "xsd:double(?z)",
    ] {
        for (zeros, refused) in [(511, false), (512, true)] {
            let query = format!(
                "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?r {{ ?s <urn:p> ?x \
                 BIND(CONCAT(?x, \".{}\") AS ?z) BIND({operation} AS ?r) }}",
                "0".repeat(zeros)
            );
            match run(&query, rdf) {
                Ok(_) => assert!(!refused, "{operation}"),
                Err(e) => {
                    assert_eq!(e, Error::Capacity("digits of a number".into()));
                    assert!(refused, "{operation}");
                }
            }
        }
    }
    // Text that stays text has no such limit.
    let text = format!(
        "SELECT ?z {{ ?s <urn:p> ?x BIND(CONCAT(?x, \".{}\") AS ?z) }}",
        "0".repeat(512)
    );
    run(&text, rdf).unwrap();
}
