//! RDF term identity and error propagation across aggregate operands.
use oxrdf::{vocab::xsd, Literal, Term};
use sparq_core::Graph;
use sparq_engine::query;

fn number(n: i64) -> Option<Term> {
    Some(Literal::from(n).into())
}

#[test]
fn group_aliases_must_introduce_fresh_variables() {
    for key in [
        "(?x AS ?y)",
        "(STR(?x) AS ?y)",
        "(?x AS ?x)",
        "(?x AS ?k) (?y AS ?k)",
        "(?x AS ?k) (?k AS ?k)",
        "?k (?x AS ?k)",
    ] {
        for input in [
            "VALUES (?x ?y) {(1 1)(2 1)}",
            "VALUES (?x ?y) {(1 UNDEF)}",
            "VALUES ?x {1 2} BIND(1 AS ?y)",
        ] {
            let q = format!("SELECT (COUNT(*) AS ?n) {{ {input} }} GROUP BY {key}");
            let error = query(&Graph::new(), &q).unwrap_err().to_string();
            assert!(error.contains("GROUP BY is overriding"), "{q}: {error}");
        }
    }
    assert_eq!(
        rows(
            "?y ?k (COUNT(*) AS ?n)",
            "{ SELECT ?x { VALUES (?x ?y) { (1 1) (1 2) } } }",
            "GROUP BY (?x AS ?y) (?y + 1 AS ?k)"
        ),
        [vec![number(1), number(2), number(2)]]
    );
}

#[test]
fn later_group_key_reads_the_fresh_alias() {
    for (input, keys) in [
        ("VALUES ?x {1 1 2}", "(?x AS ?k) ?k"),
        ("VALUES ?x {1 1 2} BIND(?x AS ?k)", "?k ?k"),
    ] {
        assert_eq!(
            rows(
                "?k (COUNT(*) AS ?n)",
                input,
                &format!("GROUP BY {keys} ORDER BY ?k")
            ),
            [vec![number(1), number(2)], vec![number(2), number(1)]]
        );
    }
}

fn rows(expr: &str, body: &str, having: &str) -> Vec<Vec<Option<Term>>> {
    let q = format!(
        "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT {expr} {{ {body} }} {having}"
    );
    query(&Graph::new(), &q).unwrap().rows
}

#[test]
fn distinct_materializes_the_computed_term() {
    for (term, computed, distinct) in [
        ("-9223372036854775808", "xsd:integer(?k)", 1),
        ("1", "?k + 0", 1),
        ("01", "xsd:integer(?k)", 2),
        ("1.0", "?k + 0", 1),
        ("1.00", "?k + 0", 2),
        ("true", "BOUND(?k)", 1),
        ("\"1\"^^xsd:boolean", "BOUND(?k)", 2),
    ] {
        let body = format!("VALUES (?v ?k) {{ (0 {term}) (1 {term}) }}");
        let arg = format!("IF(?v = 0, ?k, {computed})");
        let count = format!("COUNT(DISTINCT {arg})");
        let select = format!("({count} AS ?n)");
        assert_eq!(rows(&select, &body, ""), [vec![number(distinct)]], "{term}");
        let kept = rows(&select, &body, &format!("HAVING ({count} > 1)"));
        assert_eq!(kept.len(), usize::from(distinct == 2));
    }
    let expr = "(SUM(DISTINCT IF(?v = 0, ?k, xsd:integer(?k))) AS ?n)";
    assert_eq!(
        rows(expr, "VALUES (?v ?k) { (0 2) (1 2) }", ""),
        [vec![number(2)]]
    );
}

#[test]
fn aggregate_count_precedes_average_and_failed_coalesce_is_an_error() {
    let arg = "COALESCE(IF(?v = 0, 1 / 0, 1), 1 / 0)";
    let expr = format!("(SUM({arg}) AS ?s) (AVG(DISTINCT {arg}) AS ?a) (COUNT({arg}) AS ?n)");
    let one = Some(Literal::new_typed_literal("1.0", xsd::DECIMAL).into());
    for (values, expected) in [
        ("", vec![number(0), number(0), number(0)]),
        ("0", vec![None, number(0), number(0)]),
        ("0 1", vec![None, None, number(1)]),
        ("1", vec![number(1), one, number(1)]),
    ] {
        let body = format!("VALUES ?v {{ {values} }}");
        assert_eq!(rows(&expr, &body, ""), [expected], "{body}");
        assert_eq!(
            rows(&expr, &body, &format!("HAVING (SUM({arg}) > 0)")).len(),
            usize::from(values == "1")
        );
    }
    assert_eq!(
        rows(
            "(SUM(COALESCE(?missing, 1 / 0, 2)) AS ?n)",
            "VALUES ?v { 0 1 }",
            ""
        ),
        [vec![number(4)]]
    );
}

#[test]
fn variable_group_alias_binds_projection_and_having() {
    for (input, key) in [
        ("VALUES ?x {1 1 2}", "(?x AS ?k)"),
        ("VALUES ?x {1 1 2} BIND(?x AS ?k)", "?k"),
    ] {
        let group = format!("GROUP BY {key} HAVING (?k = 1)");
        assert_eq!(rows("(COUNT(*) AS ?n)", input, &group), [vec![number(2)]]);
        assert_eq!(
            rows("?k (COUNT(*) AS ?n)", input, &group),
            [vec![number(1), number(2)]]
        );
        assert_eq!(
            rows("?k", input, &format!("GROUP BY {key} ORDER BY ?k")),
            [vec![number(1)], vec![number(2)]]
        );
    }
}
