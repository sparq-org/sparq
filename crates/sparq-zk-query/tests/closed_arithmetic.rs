//! Arithmetic comparisons consume the same terms in FILTER and OPTIONAL.
#[path = "support/fixture.rs"]
mod fixtures;
mod support;

use fixtures::FixtureEncoder;
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::Bounds,
    codegen::generate_operator_fixture,
    interp::{evaluate, evaluate_with_vocabulary, CredentialCells, EncodeTerm, ResultValue, Trace},
    lower::lower,
    plan::{Parameter, Plan},
    witness::prover_toml,
};

const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 4,
    rows_per_table: 2,
};
const PREFIX: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";
const SUBTYPE: &str = r#"SELECT ?y WHERE { VALUES ?n { "1"^^xsd:int } OPTIONAL {
    VALUES ?y { <urn:ok> } FILTER (EXISTS {} && (?n + 1 = 2)) } }"#;
const INEQUALITY: &str = "SELECT ?n ?y WHERE { VALUES ?n { 1 } OPTIONAL {
    VALUES ?y { <urn:ok> } FILTER (EXISTS {} && (?n + 1 != ?y)) } }";
const BLANK: &str = "_:b <urn:p> <urn:o> .";

const BAD_SIGN: &str = r#"ASK { FILTER ((+"++1"^^xsd:integer) + "1"^^xsd:int != <urn:ok>) }"#;
const SUBTRACTION: &str = r#"ASK { FILTER ("5"^^xsd:int - 2 - 1 = 2) }"#;

// The engine and circuit share a parser, so check the ASK results independently.
const ASK_CASES: &[(&str, bool)] = &[
    (BAD_SIGN, false),
    ("ASK { FILTER(ABS(1) = 1) }", true),
    (r#"ASK { FILTER ((-"--1"^^xsd:integer) + 1 = 0) }"#, false),
    (r#"ASK { FILTER ((+"+-1"^^xsd:integer) + 1 = 0) }"#, false),
    (r#"ASK { FILTER (!(+"++1"^^xsd:integer = 2)) }"#, false),
    (r#"ASK { FILTER (!(+"++0"^^xsd:integer)) }"#, false),
    (r#"ASK { FILTER (-(+"++1"^^xsd:integer) + 1 = 0) }"#, false),
    (r#"ASK { FILTER (-(-1) + 1 = 2) }"#, true),
    (
        r#"ASK { FILTER (true || (+"++1"^^xsd:integer = 2)) }"#,
        true,
    ),
    (
        r#"ASK { FILTER (!(false && ((-"--1"^^xsd:decimal) + 1 = 0))) }"#,
        true,
    ),
    (r#"ASK { FILTER (!(2 IN (+"++1"^^xsd:integer))) }"#, false),
    (r#"ASK { FILTER (1 IN (+"++1"^^xsd:integer, 1)) }"#, true),
    (r#"ASK { FILTER ((-"+1"^^xsd:integer) + 1 = 0) }"#, true),
    (SUBTRACTION, true),
    (
        "ASK { VALUES ?x { 9223372036854775807 } FILTER (?x + 1 = ?x + 2) }",
        false,
    ),
    (r#"ASK { FILTER ("5"^^xsd:int - (2 - 1) = 2) }"#, false),
    ("ASK { VALUES ?x { 5 } FILTER (?x - 2 - 1 = 2) }", true),
];

#[test]
fn signed_and_chained_arithmetic_have_the_expected_ask_results() {
    for &(body, expected) in ASK_CASES {
        let query = format!("{PREFIX} {body}");
        let trace = evaluate(&lower(&query, B).unwrap(), &[], &FixtureEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(expected), "{body}");
        fixtures::assert_engine(&query, "", &trace.result);
    }
}

#[test]
fn signed_bind_preserves_term_identity_and_unbound_errors() {
    for expression in [
        "+1",
        "-01",
        "+ 01",
        "- 01",
        "- 0",
        "- 1.00",
        "- 1e0",
        r#"+ "+01"^^xsd:integer"#,
        r#"- "--1"^^xsd:integer"#,
    ] {
        let query = format!("{PREFIX} SELECT ?n {{ BIND({expression} AS ?n) }}");
        let trace = evaluate(&lower(&query, B).unwrap(), &[], &FixtureEncoder).unwrap();
        fixtures::assert_engine(&query, "", &trace.result);
    }
    let query = "ASK { VALUES ?x { 1 } BIND(?x + 1 AS ?n) FILTER (?n = 2) }";
    let trace = evaluate(&lower(query, B).unwrap(), &[], &FixtureEncoder).unwrap();
    assert_eq!(trace.result, ResultValue::Ask(true));
    fixtures::assert_engine(query, "", &trace.result);
}

#[test]
fn public_predicates_accept_full_width_numbers_and_keep_expression_errors() {
    for query in [
        "SELECT ?x { VALUES ?x { 9223372036854775806 1e0 }
            FILTER (?x + 1 = 9223372036854775807 || ?x * ?x = 1) }",
        "SELECT ?x { VALUES ?x { 0.000000000000000001 1 }
            FILTER (?x * ?x < ?x) }",
        "SELECT ?x { VALUES ?x { -9223372036854775808 1 }
            FILTER (?x IN (1/0, -9223372036854775808)) }",
        r#"SELECT ?x (IF(?x, 1, 0) AS ?y) { VALUES ?x { 9223372036854775807 "bad" } }"#,
        "SELECT ?x { VALUES ?x { 1e0 UNDEF }
            BIND(?x + 1 = 2 AS ?ok) FILTER (BOUND(?ok)) }",
    ] {
        let plan = lower(query, B).unwrap();
        let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
        fixtures::assert_engine(query, "", &trace.result);
    }
}

#[test]
fn unary_minus_preserves_unrepresentable_numbers() {
    for term in [
        r#""NaN"^^xsd:double"#,
        r#""0.0000000000000000001"^^xsd:decimal"#,
    ] {
        let query = format!("{PREFIX} ASK {{ FILTER (-{term} = 0) }}");
        let plan = lower(&query, B).unwrap();
        let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(false), "{query}");
        fixtures::assert_engine(&query, "", &trace.result);
    }
}

const CAPTURE_DATA: &str = r#"
    <urn:a> <urn:p> "0.25"^^<http://www.w3.org/2001/XMLSchema#decimal> .
    <urn:b> <urn:p> "2"^^<http://www.w3.org/2001/XMLSchema#integer> .
    <urn:a> <urn:q> "10.5E0"^^<http://www.w3.org/2001/XMLSchema#double> .
    <urn:a> <urn:q> "10"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;

fn cases() -> impl Iterator<Item = (&'static str, &'static str)> {
    [
        (SUBTYPE, ""),
        // The same outer value is used by two inner occurrences.
        // The other outer row has no match. An unbound outer value
        // must instead let each local solution contribute its own n.
        (
            "SELECT ?s { ?s <urn:p> ?n FILTER EXISTS {
                ?s <urn:q> ?m FILTER(?m > ?n + 10) } }",
            CAPTURE_DATA,
        ),
        (
            "SELECT ?s { ?s <urn:p> ?n FILTER NOT EXISTS {
                ?s <urn:q> ?m FILTER(?m > ?n + 10) } }",
            CAPTURE_DATA,
        ),
        (
            "ASK { VALUES ?n { UNDEF } FILTER EXISTS {
                ?s <urn:p> ?n FILTER(?n + 1 > 2) } }",
            CAPTURE_DATA,
        ),
        // OPTIONAL evaluates its predicate on a compatible merge.
        // Only an exclusively captured operand repeats. A shared
        // unbound slot takes the right value independently in each row.
        (
            "SELECT ?s ?m { ?s <urn:p> ?n OPTIONAL {
                ?s <urn:q> ?m FILTER(?m > ?n + 10) } }",
            CAPTURE_DATA,
        ),
        (
            "SELECT ?s ?n { VALUES (?s ?n) { (<urn:a> UNDEF) (<urn:b> 3) }
                OPTIONAL { ?s <urn:q> ?n FILTER(?n + 1 > 11) } }",
            CAPTURE_DATA,
        ),
        (INEQUALITY, ""),
        (
            r#"SELECT ?y { OPTIONAL { VALUES ?y { <urn:ok> }
            FILTER (EXISTS {} && ((+"++1"^^xsd:integer) + 1 != ?y)) } }"#,
            "",
        ),
        (
            r#"SELECT ?n { VALUES ?n { "1"^^xsd:int } FILTER (?n + 1 = 2) }"#,
            "",
        ),
        (
            "SELECT ?y { VALUES ?y { <urn:ok> } FILTER (1 + 1 != ?y) }",
            "",
        ),
        ("SELECT ?y { ?y <urn:p> ?o FILTER (?y != 1 + 1) }", BLANK),
        (
            "SELECT ?y { OPTIONAL { ?y <urn:p> ?o FILTER (EXISTS {} && (1 + 1 != ?y)) } }",
            BLANK,
        ),
        (
            r#"SELECT ?n { VALUES ?n { "-1"^^xsd:negativeInteger }
            FILTER (?n * 2 - 0.5 = -2.5) }"#,
            "",
        ),
        // Negating an ordered type error must not produce a successful match.
        (
            "SELECT ?y { VALUES ?y { <urn:ok> } FILTER (!(1 + 1 < ?y)) }",
            "",
        ),
        ("SELECT ?y { ?y <urn:p> ?o FILTER (!(?y >= 1 + 1)) }", BLANK),
        (
            "SELECT ?y { OPTIONAL { VALUES ?y { <urn:ok> }
            FILTER (EXISTS {} && !(?y > 1 + 1)) } }",
            "",
        ),
        (DISJOINT, ""),
        (DISJOINT_OPTIONAL, ""),
        (
            DISJOINT_COLUMN,
            "<urn:a> <urn:p> \"abc\" .\n<urn:b> <urn:p> <urn:other> .",
        ),
        (
            DISJOINT_TIMES,
            "",
        ),
        (
            r#"SELECT ?n { VALUES ?n { "text"@en } FILTER (1 + 1 != ?n) }"#,
            "",
        ),
        (
            r#"SELECT ?y { VALUES ?n { "text"@en } OPTIONAL { VALUES ?y { <urn:ok> }
            FILTER (EXISTS {} && (1 + 1 != ?n)) } }"#,
            "",
        ),
        (
            "SELECT ?y { VALUES ?y { <urn:ok> } FILTER (?y != ?missing + 1) }",
            "",
        ),
        (
            "SELECT ?y { VALUES ?y { <urn:ok> } FILTER (?y != ?y + 1) }",
            "",
        ),
        (
            r#"SELECT ?n { VALUES ?n { "127"^^xsd:byte "128"^^xsd:byte }
            FILTER (?n + "1"^^xsd:unsignedInt >= 128) }"#,
            "",
        ),
    ]
    .into_iter()
}

const DISJOINT: &str = r#"SELECT ?y { VALUES ?y { "abc" true } FILTER (1 + 1 != ?y) }"#;
const DISJOINT_OPTIONAL: &str = r#"SELECT ?y { OPTIONAL { VALUES ?y { "abc" "v"^^<urn:type> }
            FILTER (EXISTS {} && (?y != 1 + 1)) } }"#;

const DISJOINT_COLUMN: &str = "SELECT ?s { ?s <urn:p> ?x FILTER (?x != 1 + 1) }";
const DISJOINT_TIMES: &str = r#"SELECT ?x { VALUES ?x { "2000-01-01"^^xsd:date
                "2000-01-01T00:00:00Z"^^xsd:dateTime } FILTER (?x != 1 + 1) }"#;
const DISJOINT_ASK: &str = r#"ASK { ?s <urn:p> ?x FILTER(!(?x + 1 = "bad")) }"#;

// A number differs from every other kind of value. The engine reports an error
// instead, so it only gives the rows that pass.
const DISJOINT_ROWS: [(&str, &str); 5] = [
    (DISJOINT, r#"SELECT ?y { VALUES ?y { "abc" true } }"#),
    (DISJOINT_OPTIONAL, r#"SELECT ?y { VALUES ?y { "abc" } }"#),
    (DISJOINT_COLUMN, "SELECT ?s { ?s <urn:p> ?x }"),
    (
        DISJOINT_TIMES,
        r#"SELECT ?x { VALUES ?x { "2000-01-01"^^xsd:date "2000-01-01T00:00:00Z"^^xsd:dateTime } }"#,
    ),
    (DISJOINT_ASK, "ASK { ?s <urn:p> ?x }"),
];

fn checked_trace(query: &str, rdf: &str) -> (Plan, Vec<CredentialCells>, Trace) {
    let plan = lower(query, B).unwrap();
    let (data, vocabulary) = fixtures::dataset(rdf);
    let trace = evaluate_with_vocabulary(&plan, &data, &FixtureEncoder, vocabulary).unwrap();
    let rows = DISJOINT_ROWS.iter().find(|(q, _)| query.ends_with(q));
    let oracle = rows.map_or(query.to_string(), |(_, rows)| format!("{PREFIX} {rows}"));
    fixtures::assert_engine(&oracle, rdf, &trace.result);
    (plan, data, trace)
}

#[test]
fn arithmetic_in_captured_and_merged_rows_uses_typed_operands() {
    for (lexical, datatype) in [
        ("9223372036854775807", "integer"),
        ("1.5", "double"),
        ("0.0000000000000000001", "decimal"),
        ("bad", "integer"),
    ] {
        let rdf = format!(
            r#"<urn:a> <urn:p> "{lexical}"^^<http://www.w3.org/2001/XMLSchema#{datatype}> ."#
        );
        for inner in [
            "OPTIONAL { VALUES ?y { <urn:ok> } FILTER(?x + 1 > ?x) }",
            "OPTIONAL { VALUES ?y { 1 } FILTER(?x + ?y > ?x) }",
            "OPTIONAL { VALUES ?y { 1 } FILTER((?x + ?y) / 2 < ?x) }",
            "FILTER EXISTS { VALUES ?y { 1 } FILTER(?x + ?y > ?x) }",
        ] {
            let query = format!("SELECT ?s ?y {{ ?s <urn:p> ?x {inner} }}");
            checked_trace(&query, &rdf);
        }
    }
}

#[test]
fn functions_in_exists_arithmetic_read_the_outer_row() {
    for (exists, condition) in [
        ("EXISTS", "ABS(?x) + 1 > 3"),
        ("NOT EXISTS", "ABS(?x) + 1 > 3"),
        ("NOT EXISTS", "ROUND(?x) + 0 > 1"),
        ("NOT EXISTS", "?o != ?x && ABS(?x) + 1 > 3"),
    ] {
        let query = format!(
            "SELECT ?s WHERE {{ ?s <urn:p> ?x FILTER {exists} {{
                ?s <urn:q> ?o FILTER({condition}) }} }}"
        );
        for value in ["8", "-4", "1", "bad"] {
            let rdf = format!(
                r#"<urn:a> <urn:p> "{value}"^^<http://www.w3.org/2001/XMLSchema#integer> .
                   <urn:a> <urn:q> <urn:b> ."#
            );
            checked_trace(&query, &rdf);
        }
    }
}

#[test]
fn arithmetic_reopens_the_full_decimal_result_from_either_operand() {
    use sparq_zk_query::answer::Answer;

    // The public operand can be wider than the entire private column.
    // Addition must supply a leading zero and multiplication adds scales.
    let zeros = "0".repeat(120);
    for (left, op, right, expected) in [
        ("0", "+", format!("-.{zeros}1"), format!("-0.{zeros}1")),
        ("-0.01", "*", format!(".{zeros}1"), format!("-0.00{zeros}1")),
    ] {
        let rdf =
            format!(r#"<urn:a> <urn:p> "{left}"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#);
        let query = format!(
            r#"{PREFIX} SELECT ?text {{ ?s <urn:p> ?x
                BIND(?x {op} "{right}"^^xsd:decimal AS ?n) BIND(STR(?n) AS ?text) }}"#
        );
        let (plan, data, mut trace) = checked_trace(&query, &rdf);
        prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
        let expected = oxrdf::Literal::new_simple_literal(expected);
        let Answer::Select { rows, .. } = trace.release(&plan, &[], &FixtureEncoder).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(rows, vec![vec![Some(expected.into())]]);
    }
}

#[test]
fn different_scales_compare_exactly_when_mantissa_alignment_overflows() {
    let data = r#"<urn:a> <urn:p> "17014118346046923173168730371588410572.7"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#;
    let n = "(17014118346046923173168730371588410573 + 0)";
    for test in [
        format!("?x < {n}"),
        format!("{n} > ?x"),
        format!("?x = {n}"),
        format!("?x IN ({n})"),
        format!("{n} IN (?x)"),
    ] {
        let query = format!("SELECT ({test} AS ?hit) WHERE {{ ?s <urn:p> ?x }}");
        checked_trace(&query, data);
    }
}

#[test]
fn optional_captures_respect_a_filtered_exists_bucket() {
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};
    let query = "SELECT * WHERE {
        { VALUES ?x { 1 2 } FILTER EXISTS { VALUES ?z { 1 } FILTER(?z = ?x) } }
        OPTIONAL { VALUES ?y { 3 } FILTER(?x < ?y) } }";
    for rows_per_table in [4, 8] {
        let plan = lower(
            query,
            Bounds {
                rows_per_table,
                ..B
            },
        )
        .unwrap();
        let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
        fixtures::assert_engine(query, "", &trace.result);
        generate_operator_fixture(&plan).unwrap();
        // The two VALUES occurrences bound both the EXISTS captures and
        // the subsequent OPTIONAL. Each branch opens its two operands
        // once even though the filter keeps just one occurrence.
        let text = prover_toml(&plan, &[], &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
        let reads: Vec<_> = text.lines().filter(|s| s.starts_with("lexical_")).collect();
        assert_eq!(reads.len(), 4);
        for read in reads {
            assert_eq!(read.matches("lexical_len = ").count(), 1);
        }
        for node in plan.nodes() {
            if let Operator::Closed(ClosedOperator::Capture { input, row, .. }) = node.operator {
                assert!(row < plan.nodes()[input as usize].output.capacity);
            }
        }
    }
}

#[test]
fn optional_filter_uses_the_public_left_cardinality_before_unrolling() {
    let bounds = Bounds {
        rows_per_table: 64,
        ..B
    };
    for query in [
        "SELECT ?x ?y { VALUES ?x { 1 2 } OPTIONAL { VALUES ?y { 3 } FILTER(?x < ?y) } }",
        "SELECT ?x ?y { VALUES ?x { 1 2 } BIND(?x AS ?z)
            OPTIONAL { VALUES ?y { 3 } FILTER(?z < ?y) } }",
        "SELECT ?x ?y { VALUES ?x { 1 1 3 UNDEF } OPTIONAL { VALUES ?y { 2 2 } FILTER(?x < ?y) } }",
    ] {
        let plan = lower(query, bounds).unwrap();
        let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
        fixtures::assert_engine(query, "", &trace.result);
        generate_operator_fixture(&plan).unwrap();
    }
}

#[test]
fn optional_union_reserves_every_match_and_fallback_before_the_next_join() {
    use sparq_zk_query::{plan::Operator, plan_closed::ClosedOperator};

    let bounds = Bounds {
        rows_per_table: 64,
        ..B
    };
    for (left, right, capacity) in [("1 2", "3", 2), ("1 4", "3", 2), ("1 1 4", "3 3", 8)] {
        let query = format!(
            "SELECT ?x ?y {{ VALUES ?x {{ {left} }} OPTIONAL {{ VALUES ?y {{ {right} }}
             FILTER(?x < ?y) }} ?s <urn:p> ?x }}"
        );
        let plan = lower(&query, bounds).unwrap();
        let union = plan
            .nodes()
            .iter()
            .rev()
            .find(|n| matches!(n.operator, Operator::Closed(ClosedOperator::Union { .. })))
            .unwrap();
        assert_eq!(union.output.capacity, capacity);
        let joined = plan
            .nodes()
            .iter()
            .rev()
            .find(|n| matches!(n.operator, Operator::Join(..)))
            .unwrap();
        assert_eq!(
            joined.output.capacity,
            capacity * bounds.quads_per_credential
        );
        for node in plan.nodes() {
            if let Operator::Closed(ClosedOperator::Compute { input, .. }) = node.operator {
                assert_eq!(
                    node.output.capacity,
                    plan.nodes()[input as usize].output.capacity
                );
                assert_eq!(node.output.capacity, if right == "3" { 1 } else { 2 });
            }
        }
        let rdf = r#"<urn:a> <urn:p> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:b> <urn:p> "2"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:c> <urn:p> "4"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;
        let (input, terms) = fixtures::dataset(rdf);
        let trace = evaluate_with_vocabulary(&plan, &input, &FixtureEncoder, terms).unwrap();
        fixtures::assert_engine(&query, rdf, &trace.result);
        generate_operator_fixture(&plan).unwrap();
    }
}

#[test]
fn public_decimal_totals_keep_the_arithmetic_result_spelling() {
    for (expr, source) in [("?x * ?x", "0.0000000001"), ("FLOOR(?x)", "2.5")] {
        let query = format!("SELECT (SUM({expr}) AS ?s) {{ VALUES ?x {{ {source} }} }}");
        checked_trace(&query, "");
    }
}

#[test]
fn exact_comparisons_on_signed_integers_can_disagree_with_promoted_values() {
    let data =
        r#"<urn:s> <urn:p> "9223372036854775807"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;
    for (expr, expected) in [
        ("?x + 1 = ?x + 2", false),
        ("?x + 1 < 9223372036854775807 + 2", true),
        ("?x + 1 != <urn:iri>", true),
    ] {
        let query = format!("ASK {{ ?s <urn:p> ?x FILTER({expr}) }}");
        let (_, _, trace) = checked_trace(&query, data);
        assert_eq!(trace.result, ResultValue::Ask(expected), "{expr}");
    }
    let (_, _, trace) = checked_trace(DISJOINT_ASK, data);
    assert_eq!(trace.result, ResultValue::Ask(true));
    // The engine promotes these integers to one double. They stay exact here.
    for expr in ["(?x + 1) / 1 = (?x + 2) / 1", "(?x + 1) IN (?x + 2)"] {
        let query = format!("ASK {{ ?s <urn:p> ?x FILTER({expr}) }}");
        let plan = lower(&query, B).unwrap();
        let (cells, terms) = fixtures::dataset(data);
        let trace = evaluate_with_vocabulary(&plan, &cells, &FixtureEncoder, terms).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(false), "{expr}");
        fixtures::assert_engine(&query, data, &ResultValue::Ask(true));
    }
}

#[test]
fn public_total_promotion_survives_count_grouping_and_distinct() {
    let data = "VALUES (?g ?x) { (1 9223372036854775807) (1 1e0) }";
    for query in [
        format!("SELECT (SUM(?x) AS ?s) (COUNT(*) AS ?n) {{ {data} }}"),
        format!("SELECT ?g (AVG(?x) AS ?a) (SUM(?x) AS ?s) {{ {data} }} GROUP BY ?g"),
        format!("SELECT (SUM(DISTINCT ?x) AS ?s) (COUNT(*) AS ?n) {{ {data} }}"),
    ] {
        checked_trace(&query, "");
    }
}

#[test]
fn arithmetic_matches_engine_in_both_filter_positions() {
    for (body, rdf) in cases() {
        checked_trace(&format!("{PREFIX} {body}"), rdf);
    }
}

#[test]
fn exact_integer_family_uses_promoted_values() {
    for (ty, value) in [
        ("integer", 1),
        ("long", 1),
        ("int", 1),
        ("short", 1),
        ("byte", 1),
        ("unsignedLong", 1),
        ("unsignedInt", 1),
        ("unsignedShort", 1),
        ("unsignedByte", 1),
        ("nonNegativeInteger", 1),
        ("positiveInteger", 1),
        ("nonPositiveInteger", -1),
        ("negativeInteger", -1),
    ] {
        let expected = if value == 1 { "1.5" } else { "-2.5" };
        let query = format!(
            r#"{PREFIX} ASK {{ VALUES ?n {{ "{value}"^^xsd:{ty} }}
            FILTER (?n * 2 - 0.5 = {expected}) }}"#
        );
        let trace = evaluate(&lower(&query, B).unwrap(), &[], &FixtureEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(true), "{ty}");
        fixtures::assert_engine(&query, "", &trace.result);
    }
}

const PUBLIC_FLOATS: [&str; 2] = ["1e0", r#""1"^^xsd:float"#];

fn query_with(operand: &str, comparison: &str, optional: bool) -> String {
    let pattern = "VALUES ?y { <urn:ok> }";
    let filter = if optional {
        format!("OPTIONAL {{ {pattern} FILTER (EXISTS {{}} && ({comparison})) }}")
    } else {
        format!("{pattern} FILTER ({comparison})")
    };
    format!("{PREFIX} SELECT ?y {{ VALUES ?n {{ {operand} }} {filter} }}")
}

#[test]
fn public_float_arithmetic_cannot_turn_into_filter_errors() {
    let graph = sparq_core::Graph::load_str("", "ntriples").unwrap();
    for operand in PUBLIC_FLOATS {
        for optional in [false, true] {
            let query = query_with(operand, "?n + 1 = 2", optional);
            let expected = sparq_engine::query(&graph, &query).unwrap();
            assert_eq!(expected.rows, vec![vec![Some(fixtures::iri("urn:ok"))]]);
            let plan = lower(&query, B).unwrap();
            let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
            fixtures::assert_engine(&query, "", &trace.result);
        }
    }
    let plan = lower("ASK { FILTER (1e0 + 1 = 2) }", B).unwrap();
    let trace = evaluate(&plan, &[], &FixtureEncoder).unwrap();
    assert_eq!(trace.result, ResultValue::Ask(true));
}

#[test]
#[ignore = "requires the pinned native query toolchain"]
fn closed_arithmetic_witness_controls() {
    let Some(gate) = support::gate("closed_arithmetic_witness_controls", &["nargo", "bb"]) else {
        return;
    };
    for (body, rdf) in cases().chain(ASK_CASES.iter().map(|&(q, _)| (q, ""))) {
        let query = format!("{PREFIX} {body}");
        let (plan, data, trace) = checked_trace(&query, rdf);
        let package = generate_operator_fixture(&plan).unwrap();
        let workspace = fixtures::Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let render = |t: &Trace, digest| {
            prover_toml(&plan, &data, &FixtureEncoder, t, [digest; 32], [3; 32]).unwrap()
        };
        let honest = render(&trace, 7);
        driver
            .execute(&honest, "honest")
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        if matches!(body, SUBTYPE | INEQUALITY | BAD_SIGN | SUBTRACTION) {
            fixtures::assert_filter_controls(&driver, &plan, &trace, &honest, render);
        }
    }
    for operand in PUBLIC_FLOATS {
        for optional in [false, true] {
            assert_no_error_witness(operand, "?n + 1 = 2", optional);
        }
    }
    support::complete(gate);
}

// Carry the floating operand through a trace which claims that a type error
// rejected the row or triggered OPTIONAL fallback.
fn assert_no_error_witness(operand: &str, comparison: &str, optional: bool) {
    let plan = lower(&query_with(operand, comparison, optional), B).unwrap();
    let fallback = lower(&query_with("\"bad\"", comparison, optional), B).unwrap();
    let data = fixtures::dataset("").0;
    let mut trace = evaluate(&fallback, &data, &FixtureEncoder).unwrap();
    let Parameter::Term(term) = &plan.parameters()[0] else {
        panic!("VALUES term")
    };
    let actual = FixtureEncoder.encode(term).unwrap();
    let bad = FixtureEncoder
        .encode(&oxrdf::Literal::from("bad").into())
        .unwrap();
    for c in trace
        .tables
        .iter_mut()
        .flat_map(|t| t.rows.iter_mut().flatten())
    {
        if *c == bad {
            *c = actual;
        }
    }
    let package = generate_operator_fixture(&plan).unwrap();
    let workspace = fixtures::Workspace::new(&package);
    let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
    let honest = evaluate(&plan, &data, &FixtureEncoder).unwrap();
    let input = prover_toml(&plan, &data, &FixtureEncoder, &honest, [7; 32], [3; 32]).unwrap();
    driver.execute(&input, "public_float").unwrap();
    let input = prover_toml(&plan, &data, &FixtureEncoder, &trace, [7; 32], [3; 32]).unwrap();
    fixtures::assert_execution_refused(&driver, &input, "fallback", "operator length");
}
