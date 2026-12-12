//! sq-lr2ii — regression tests for the sargable FILTER fast path collapsing a
//! high-precision `xsd:decimal` value onto its (lossy) f64 image.
//!
//! The engine pushes a `?v OP constant` numeric FILTER over a single pattern down into the
//! scan, first probing the f64 `numerics` cache (`exec::extract_sargable` ->
//! `ScanCmp::Num`). For a decimal whose value CANNOT be represented exactly in f64 — e.g.
//! `"1.000000000000000001"^^xsd:decimal`, whose nearest f64 is exactly `1.0` — the f64
//! verdict is wrong: `?v = 1` wrongly matches, `?v > 1` wrongly misses. The EXPRESSION path
//! (`BIND((?v = 1) AS ?b)`) is correct (it does the exact `cmp_decimal_str` recheck), so the
//! two paths DIVERGED on the same data — the load-bearing invariant these tests pin.
//!
//! sq-aghft keeps the comparison in the scan and resolves collisions from the
//! original lexicals. BIND remains an independent path through the evaluator.

use sparq_core::Graph;
use sparq_engine::query;

const HP: &str = "1.000000000000000001"; // 19 sig digits; nearest f64 is exactly 1.0

fn graph_with(object: &str) -> Graph {
    let ttl = format!(
        "@prefix ex: <http://example.org/> .\n\
         @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
         ex:n ex:val {object} .\n"
    );
    Graph::load_str(&ttl, "turtle").expect("load turtle")
}

/// Rows returned by `SELECT ?v WHERE { ex:n ex:val ?v . FILTER(<cond>) }` — the SARGABLE
/// single-pattern + numeric-FILTER shape that `split_sargable`/`extract_sargable` push down.
fn sargable_count(g: &Graph, cond: &str) -> usize {
    let q = format!(
        "PREFIX ex: <http://example.org/> \
         SELECT ?v WHERE {{ ex:n ex:val ?v . FILTER({cond}) }}"
    );
    query(g, &q).expect("query error").rows.len()
}

/// The oracle: the EXPRESSION path via BIND, which does the exact recheck. `true` iff the
/// stored value satisfies the condition. Never rides the sargable scan pushdown.
fn oracle_true(g: &Graph, cond: &str) -> bool {
    let q = format!(
        "PREFIX ex: <http://example.org/> \
         SELECT ?b WHERE {{ ex:n ex:val ?v . BIND(({cond}) AS ?b) }}"
    );
    let r = query(g, &q).expect("query error");
    assert_eq!(r.rows.len(), 1);
    r.rows[0][0]
        .as_ref()
        .map(|t| t.to_string().contains("true"))
        .unwrap_or(false)
}

#[test]
fn high_precision_decimal_equality_does_not_match_integer() {
    // "1.000000000000000001" != 1, so FILTER(?v = 1) must return ZERO rows.
    let g = graph_with(&format!(r#""{HP}"^^xsd:decimal"#));
    assert_eq!(sargable_count(&g, "?v = 1"), 0, "?v = 1 must not match {HP}");
}

#[test]
fn high_precision_decimal_greater_than_integer_matches() {
    // "1.000000000000000001" > 1, so FILTER(?v > 1) must return ONE row.
    let g = graph_with(&format!(r#""{HP}"^^xsd:decimal"#));
    assert_eq!(sargable_count(&g, "?v > 1"), 1, "?v > 1 must match {HP}");
}

#[test]
fn high_precision_decimal_all_operators_match_oracle() {
    // Every comparison operator: the sargable count must equal the exact BIND oracle.
    // Expected (from the bead): = 0, > 1, < 0, >= 1, <= 0.
    let g = graph_with(&format!(r#""{HP}"^^xsd:decimal"#));
    for (cond, want) in [("?v = 1", 0), ("?v > 1", 1), ("?v < 1", 0), ("?v >= 1", 1), ("?v <= 1", 0)] {
        let got = sargable_count(&g, cond);
        let oracle = usize::from(oracle_true(&g, cond));
        assert_eq!(got, want, "sargable {cond}: got {got} rows, want {want}");
        assert_eq!(got, oracle, "sargable {cond} ({got}) diverged from BIND oracle ({oracle})");
    }
}

#[test]
fn ordinary_decimals_still_use_fast_path_correctly() {
    // A graph WITHOUT any f64-inexact decimal must keep the fast path AND stay correct:
    // guards against the fix over-declining / regressing exact-representable values.
    let g = graph_with(r#""1.5"^^xsd:decimal"#);
    assert_eq!(sargable_count(&g, "?v = 1.5"), 1);
    assert_eq!(sargable_count(&g, "?v > 1"), 1);
    assert_eq!(sargable_count(&g, "?v < 2"), 1);
    assert_eq!(sargable_count(&g, "?v = 1"), 0);
    assert_eq!(sargable_count(&g, "?v >= 1.5"), 1);
    assert_eq!(sargable_count(&g, "?v <= 1.4"), 0);
}

#[test]
fn integer_fast_path_unaffected() {
    // Plain integers (no decimal in the graph) keep working across operators.
    let g = graph_with(r#""3"^^xsd:integer"#);
    assert_eq!(sargable_count(&g, "?v = 3"), 1);
    assert_eq!(sargable_count(&g, "?v > 2"), 1);
    assert_eq!(sargable_count(&g, "?v < 3"), 0);
    assert_eq!(sargable_count(&g, "?v >= 3"), 1);
}

#[test]
fn property_high_precision_decimals_match_oracle() {
    // Deterministic property guard: for a spread of decimals that collapse onto a small
    // integer's f64 (fraction just above / just below), the sargable path must agree with
    // the exact BIND oracle for every operator. No proptest dep — a fixed crafted sample.
    let cases = [
        "1.000000000000000001",  // > 1, f64 -> 1.0
        "0.999999999999999999",  // < 1, f64 -> 1.0
        "2.000000000000000003",  // > 2, f64 -> 2.0
        "9.999999999999999999",  // < 10, f64 -> 10.0
        "1.0000000000000000",    // == 1 exactly (trailing zeros; f64 -> 1.0)
    ];
    for val in cases {
        let g = graph_with(&format!(r#""{val}"^^xsd:decimal"#));
        for cond in ["?v = 1", "?v > 1", "?v < 1", "?v >= 1", "?v <= 1", "?v = 2", "?v > 2", "?v < 10"] {
            let got = sargable_count(&g, cond);
            let oracle = usize::from(oracle_true(&g, cond));
            assert_eq!(got, oracle, "value {val}, {cond}: sargable {got} != oracle {oracle}");
        }
    }
}

/// #7294: the SHACL range table, asked as SPARQL comparisons on both the sargable FILTER
/// path and the BIND expression path. SHACL range constraints are SPARQL comparisons
/// (SHACL Core §4.3), so the two surfaces must agree on these values.
#[test]
fn shacl_range_table_values_compare_exactly() {
    let lit = |lex: &str, dt: &str| format!("\"{lex}\"^^<http://www.w3.org/2001/XMLSchema#{dt}>");
    let max_u64 = lit("18446744073709551615", "integer");
    let cases: Vec<(String, String, bool)> = vec![
        (lit("1.000000000000000015", "decimal"), format!("?v >= {}", lit("1.00000000000000002", "decimal")), false),
        (lit("9007199254740993.0", "decimal"), format!("?v <= {}", lit("9007199254740992.0", "decimal")), false),
        (lit("18446744073709551614", "integer"), format!("?v >= {max_u64}"), false),
        (lit("18446744073709551616", "integer"), format!("?v <= {max_u64}"), false),
        (lit("1.00000000000000002", "decimal"), format!("?v >= {}", lit("1.00000000000000002", "decimal")), true),
        (max_u64.clone(), format!("?v >= {max_u64} && ?v <= {max_u64}"), true),
        // Integer data against a decimal bound uses decimal semantics.
        (lit("9007199254740993", "integer"), format!("?v <= {}", lit("9007199254740992.5", "decimal")), false),
    ];
    for (value, cond, want) in cases {
        let g = graph_with(&value);
        assert_eq!(sargable_count(&g, &cond) == 1, want, "FILTER({cond}) on {value}");
        assert_eq!(oracle_true(&g, &cond), want, "BIND({cond}) on {value}");
    }
}

fn subjects(g: &Graph, q: &str) -> Vec<String> {
    let mut rows: Vec<_> = query(g, q)
        .unwrap()
        .rows
        .into_iter()
        .map(|r| match r[0].as_ref().unwrap() {
            oxrdf::Term::NamedNode(s) => s.as_str().to_owned(),
            term => panic!("unexpected subject {term}"),
        })
        .collect();
    rows.sort_unstable();
    rows
}

fn assert_subjects(g: &Graph, scan: &str, expected: &[String]) {
    assert_eq!(subjects(g, scan), expected, "{scan}");
    assert_eq!(sparq_engine::count(g, scan).unwrap(), expected.len(), "{scan}");

    let json: serde_json::Value =
        serde_json::from_str(&sparq_engine::query_json(g, scan).unwrap()).unwrap();
    let mut actual: Vec<_> = json["results"]["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["s"]["value"].as_str().unwrap())
        .collect();
    actual.sort_unstable();
    assert_eq!(actual, expected, "JSON {scan}");
}

fn assert_scan_matches_bind(g: &Graph, expr: &str) -> Vec<String> {
    let select = |filter: &str| format!("SELECT ?s {{ ?s <urn:p> ?v {filter} }}");
    let scan = select(&format!("FILTER({expr})"));
    let bind = select(&format!("BIND(({expr}) AS ?ok) FILTER(?ok)"));
    let plan = sparq_engine::explain(g, &scan).unwrap();
    assert!(plan.contains("pushed into scan"), "{scan}\n{plan}");
    let expected = subjects(g, &bind);
    assert_subjects(g, &scan, &expected);
    expected
}

#[test]
fn double_bound_promotes_minimum_signed_mantissa_on_cache_miss() {
    let graph = Graph::load_str(
        r#"@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
           <urn:below> <urn:p> "-170141183460469231731687303715884105729"^^xsd:integer .
           <urn:min> <urn:p> "-170141183460469231731687303715884105728"^^xsd:integer .
           <urn:above> <urn:p> "-170141183460469231731687303715884105727"^^xsd:integer .
           <urn:scaled> <urn:p> "-1.70141183460469231731687303715884105728"^^xsd:decimal ."#,
        "turtle",
    )
    .unwrap();
    // A plain double spelling exercises pushdown. Exponent notation stays residual.
    let expr = r#"?v < "0"^^<http://www.w3.org/2001/XMLSchema#double>"#;
    let scaled = r#""-2"^^<http://www.w3.org/2001/XMLSchema#double> < ?v"#;
    for g in [&graph, &graph.fork().into_compressed()] {
        assert_eq!(
            assert_scan_matches_bind(g, expr),
            ["urn:above", "urn:min", "urn:scaled"]
        );
        assert_eq!(assert_scan_matches_bind(g, scaled), ["urn:scaled"]);
        let aggregate = format!("SELECT (COUNT(*) AS ?n) {{ ?s <urn:p> ?v FILTER({expr}) }}");
        assert_eq!(
            query(g, &aggregate).unwrap().rows[0][0],
            Some(oxrdf::Literal::from(3).into())
        );
        let ask = format!("ASK {{ <urn:min> <urn:p> ?v FILTER({expr}) }}");
        assert!(sparq_engine::ask(g, &ask).unwrap());
    }
}

/// Stored precision hazards must neither disable pushdown nor change the bag of
/// matching subjects. BIND evaluates the same comparison outside the scan.
#[test]
fn mixed_numeric_scans_match_bind() {
    use std::fmt::Write;

    let mut ttl = String::from("@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n");
    // A tiny cached value can share zero's f64 even with one significant digit.
    writeln!(ttl, "<urn:tiny> <urn:p> 0.{}1 .", "0".repeat(330)).unwrap();
    let mut seed = 3113_u64;
    for i in 0..192 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let n = (seed >> 32) % 9 + 1;
        let term = match seed % 12 {
            0 => format!("{n}.00000000000000000{n}"),
            1 => format!("{}.99999999999999999{n}", n - 1),
            2 => format!("\"0.{n}\"^^xsd:float"),
            3 => format!("\"0.{n}\"^^xsd:double"),
            4 => format!("\"{n}{}\"^^xsd:integer", "0".repeat(40)),
            5 => format!("\"-{n}.{}1\"^^xsd:decimal", "3".repeat(40)),
            6 => "\"256\"^^xsd:unsignedByte".into(),
            7 => "\"NaN\"^^xsd:double".into(),
            8 => "<urn:iri>".into(),
            9 => format!("\"+0{n}\"^^xsd:int"),
            10 => format!("0.{n}"),
            _ => n.to_string(),
        };
        writeln!(ttl, "<urn:s{i}> <urn:p> {term} .").unwrap();
    }
    let graph = Graph::load_str(&ttl, "turtle").unwrap();
    for g in [&graph, &graph.fork().into_compressed()] {
        for bound in [
            "0",
            "1",
            "7",
            "0.1",
            "\"1\"^^<http://www.w3.org/2001/XMLSchema#double>",
        ] {
            for op in ["=", ">", "<", ">=", "<="] {
                for expr in [format!("?v {op} {bound}"), format!("{bound} {op} ?v")] {
                    assert_scan_matches_bind(g, &expr);
                }
            }
        }
    }
}

#[test]
fn unsafe_constants_stay_residual_even_on_inline_columns() {
    let g = graph_with("0");
    // The last threshold is nonzero even though its f64 image is zero.
    for (bound, want) in [
        ("1.000000000000000001".to_owned(), 1),
        (
            "\"1\"^^<http://www.w3.org/2001/XMLSchema#float>".to_owned(),
            1,
        ),
        (
            "\"1.5\"^^<http://www.w3.org/2001/XMLSchema#integer>".to_owned(),
            0,
        ),
        (format!("0.{}1", "0".repeat(330)), 1),
    ] {
        let cond = format!("?v < {bound}");
        let q = format!(
            "SELECT ?v {{ <http://example.org/n> <http://example.org/val> ?v FILTER({cond}) }}"
        );
        let plan = sparq_engine::explain(&g, &q).unwrap();
        assert!(!plan.contains("pushed into scan"), "{q}\n{plan}");
        assert_eq!(usize::from(oracle_true(&g, &cond)), want, "{q}");
        assert_eq!(query(&g, &q).unwrap().rows.len(), want, "{q}");
        assert_eq!(sparq_engine::count(&g, &q).unwrap(), want, "{q}");
    }
}

const PRICES: &str = "@prefix : <urn:> .
    :a :price 1.000000000000000001 ; :listed true ; :offer :q .
    :q :price 0.99 .
    :a :records <<( :q :price 0.99 )>> .";

fn assert_captured_price(inner: &str, expected: &str) {
    let graph = Graph::load_str(PRICES, "turtle").unwrap();
    for g in [&graph, &graph.fork().into_compressed()] {
        let select = format!("PREFIX : <urn:> SELECT ?s {{ ?s :price ?v FILTER {inner} }}");
        // Arithmetic forces scalar evaluation of the captured outer price.
        let scalar = select.replace("?v < 1", "(?v + 0) < 1");
        let oracle = subjects(g, &scalar);
        assert_eq!(oracle, [expected], "{scalar}");
        for q in [&select, &select.replace("?v < 1", "1 > ?v")] {
            assert_subjects(g, q, &oracle);
            // Restrict ASK to :a so swapping EXISTS and NOT EXISTS flips its answer.
            let ask = q.replace("SELECT ?s {", "ASK { ?s :listed true .");
            assert_eq!(
                sparq_engine::ask(g, &ask).unwrap(),
                expected == "urn:a",
                "{ask}"
            );
        }
    }
}

#[test]
fn exists_optional_filter_uses_captured_price() {
    // The outer price of :a rules out the OPTIONAL even though :q costs less.
    let inner = "EXISTS {
        ?s :listed true
        OPTIONAL { ?s :offer ?o { ?o :price ?v FILTER(?v < 1) } }
        FILTER(!BOUND(?o))
    }";
    assert_captured_price(inner, "urn:a");
    assert_captured_price(&format!("NOT {inner}"), "urn:q");
}

#[test]
fn exists_capped_filter_uses_captured_price() {
    // Projection hides ?v from the compatibility check, allowing a capped scan.
    for patterns in ["?o :price ?v", "?o :price ?v . ?a :offer ?o"] {
        let inner = format!("EXISTS {{ SELECT ?o {{ {patterns} FILTER(?v < 1) }} LIMIT 1 }}");
        assert_captured_price(&inner, "urn:q");
    }
}

#[test]
fn exists_count_filter_uses_captured_price() {
    assert_captured_price(
        "EXISTS {
            { SELECT (COUNT(*) AS ?n) WHERE { ?o :price ?v FILTER(?v < 1) } }
            FILTER(?n > 0)
        }",
        "urn:q",
    );
}

#[test]
fn capped_scan_decomposes_triple_term_before_filtering() {
    let graph = Graph::load_str(PRICES, "turtle").unwrap();
    let pattern = "?s :records <<( ?q :price ?v )>>";
    let first = format!("{{ {pattern} FILTER(?s > 0) }}");
    let union = format!("{first} UNION {{ ?s :listed true }}");
    for g in [&graph, &graph.fork().into_compressed()] {
        let select = format!("PREFIX : <urn:> SELECT ?s {{ {union} }}");
        let expected = subjects(g, &select);
        assert_eq!(expected, ["urn:a"]);
        assert_subjects(g, &format!("{select} LIMIT 1"), &expected);
        assert!(sparq_engine::ask(g, &format!("PREFIX : <urn:> ASK {{ {union} }}")).unwrap());
        // Only the second arm may supply :a. A dropped FILTER would also
        // satisfy the LIMIT, and dropping the first arm would hide a match.
        assert!(!sparq_engine::ask(g, &format!("PREFIX : <urn:> ASK {first}")).unwrap());
        for extra in ["", ". ?s :listed true"] {
            let q = format!("PREFIX : <urn:> SELECT ?q {{ {pattern} {extra} }} LIMIT 1");
            assert_eq!(subjects(g, &q), ["urn:q"]);
        }
    }
}

#[test]
fn captured_price_requires_same_term_before_optional_and_subqueries() {
    // The captured price passes. Only the last offer has the same RDF term.
    for (offer, matches) in [("1.25", false), ("0.990", false), ("0.99", true)] {
        let ttl = format!(
            "@prefix : <urn:> .
             :a :price 0.99 ; :listed true ; :offer :q .
             :q :price {offer} ."
        );
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        for g in [&graph, &graph.fork().into_compressed()] {
            for (inner, exists) in [
                (
                    "?s :listed true
                  OPTIONAL { ?s :offer ?o { ?o :price ?v FILTER(?v < 1) } }
                  FILTER(!BOUND(?o))",
                    !matches,
                ),
                (
                    "SELECT (:q AS ?o) { :q :price ?v FILTER(?v < 1) } LIMIT 1",
                    matches,
                ),
                (
                    "SELECT ?o { ?o :price ?v . ?a :offer ?o FILTER(?v < 1) } LIMIT 1",
                    matches,
                ),
                (
                    "{ SELECT (COUNT(*) AS ?n) { :q :price ?v FILTER(?v < 1) } }
                  FILTER(?n > 0)",
                    matches,
                ),
            ] {
                for (op, passes) in [("EXISTS", exists), ("NOT EXISTS", !exists)] {
                    let expected = if passes {
                        vec!["urn:a".to_owned()]
                    } else {
                        vec![]
                    };
                    for condition in ["?v < 1", "1 > ?v"] {
                        let inner = inner.replace("?v < 1", condition);
                        let body = format!("?s :listed true ; :price ?v FILTER {op} {{ {inner} }}");
                        assert_subjects(
                            g,
                            &format!("PREFIX : <urn:> SELECT ?s {{ {body} }}"),
                            &expected,
                        );
                        let ask = format!("PREFIX : <urn:> ASK {{ {body} }}");
                        assert_eq!(sparq_engine::ask(g, &ask).unwrap(), passes, "{offer} {ask}");
                    }
                }
            }
        }
    }
}

#[test]
fn later_numeric_filter_preserves_earlier_function_error() {
    let graph = Graph::load_str(
        "@prefix : <urn:> . :a :price 1.000000000000000001 . :q :price 0.99 .",
        "turtle",
    )
    .unwrap();
    let q = "PREFIX : <urn:> SELECT ?s {
        { ?s :price ?v FILTER(?v < 1 || :isValid(?v)) }
        FILTER(?v < 1)
    }";
    for g in [&graph, &graph.fork().into_compressed()] {
        for error in [
            query(g, q).unwrap_err(),
            sparq_engine::query_json(g, q).unwrap_err(),
            sparq_engine::count(g, q).unwrap_err(),
            sparq_engine::ask(g, &q.replace("SELECT ?s", "ASK")).unwrap_err(),
        ] {
            assert_eq!(error, "unsupported SPARQL function: Custom(urn:isValid)");
        }
    }
}

#[test]
fn filtered_counts_reopen_compact_indexes() {
    use sparq_core::store::Perm;
    let root = std::env::temp_dir().join(format!(
        "sparq-count-{}",
        oxrdf::BlankNode::default().as_str()
    ));
    let graph = Graph::load_str(
        "@prefix : <urn:> . :a :price 1.25 ; :tax 0.25 . :b :price 2.25 .",
        "turtle",
    )
    .unwrap();
    for compressed in [false, true] {
        let dir = root.join(if compressed { "compressed" } else { "raw" });
        if compressed {
            graph.save_compressed(&dir).unwrap();
        } else {
            graph.save(&dir).unwrap();
        }
        // Compact writers leave these three files empty. Reopen with the
        // reader's compiled index set, which can include all six orders.
        for perm in [Perm::Sop, Perm::Pso, Perm::Ops] {
            std::fs::write(dir.join(format!("perm{}.bin", perm as usize)), []).unwrap();
        }
        let g = Graph::open(&dir).unwrap();
        let body = "{ <urn:a> ?p ?v FILTER(?v > 1) }";
        assert_eq!(
            sparq_engine::count(&g, &format!("SELECT ?p {body}")).unwrap(),
            1
        );
        assert!(sparq_engine::ask(&g, &format!("ASK {body}")).unwrap());
        let agg = format!("SELECT (COUNT(*) AS ?n) {body}");
        assert_eq!(
            query(&g, &agg).unwrap().rows[0][0],
            Some(oxrdf::Literal::from(1).into())
        );
        let mut fork = g.fork();
        sparq_engine::update_in_place(&mut fork, "INSERT DATA { <urn:a> <urn:extra> 3.25 }")
            .unwrap();
        assert!(fork.store().has_overlay());
        assert_eq!(
            sparq_engine::count(&fork, &format!("SELECT ?p {body}")).unwrap(),
            2
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}
