use super::*;
use crate::QueryBudget;

/// `None` if canonical answers are left out of the build.
fn budget_for(canonical: bool) -> Option<QueryBudget> {
    if !canonical {
        return Some(QueryBudget::unlimited());
    }
    #[cfg(feature = "canonical-answers")]
    return Some(QueryBudget { canonical_answers: true, ..QueryBudget::unlimited() });
    #[cfg(not(feature = "canonical-answers"))]
    None
}

fn decimal_term(lexical: &str) -> Term {
    Term::Literal(Literal::new_typed_literal(lexical, xsd::DECIMAL))
}

fn decimal_graph(lexical: &str) -> Graph {
    Graph::load_str(
        &format!("<urn:s> <urn:v> \"{lexical}\"^^<http://www.w3.org/2001/XMLSchema#decimal> ."),
        "ntriples",
    )
    .unwrap()
}

fn assert_decimal_filter_bind(graph: &Graph, expression: &str, expected: bool) {
    let bound = crate::query(
        graph,
        &format!("SELECT ?b WHERE {{ ?s <urn:v> ?v BIND({expression} AS ?b) }}"),
    )
    .unwrap();
    assert_eq!(
        bound.rows,
        vec![vec![Some(Term::Literal(Literal::from(expected)))]],
        "BIND {expression}"
    );
    let query = format!("SELECT ?s WHERE {{ ?s <urn:v> ?v FILTER({expression}) }}");
    let rows = usize::from(expected);
    assert_eq!(
        crate::query(graph, &query).unwrap().rows.len(),
        rows,
        "FILTER {expression}"
    );
    assert_eq!(
        crate::count(graph, &query).unwrap(),
        rows,
        "count FILTER {expression}"
    );
}

#[test]
fn decimal_underflow_filter_agrees_with_bind() {
    let tiny = format!("0.{}1", "0".repeat(324));
    let graph = decimal_graph(&tiny);
    assert_decimal_filter_bind(&graph, "?v > 0", true);
    assert_decimal_filter_bind(&graph, "?v > 0.0", true);
    assert_decimal_filter_bind(&graph, "?v > 0e0", false);
    assert_decimal_filter_bind(
        &graph,
        r#"?v > "0"^^<http://www.w3.org/2001/XMLSchema#float>"#,
        false,
    );
    assert_decimal_filter_bind(&graph, "?v = 0", false);
    // Computed terms have their own cache, independent of the graph dictionary.
    let mut local = LocalVocab::default();
    let id = local.intern(decimal_term(&tiny));
    assert_eq!(local.numeric(id), None);
    assert_decimal_filter_bind(&decimal_graph(&format!("-{tiny}")), "?v < 0", true);
}

#[test]
fn signed_minimum_negation_matches_bound_comparisons() {
    for (min, max, canonical, rounded) in [
        (i128::from(i64::MIN), i128::from(i64::MAX), false, false),
        (i128::from(i64::MIN), i128::from(i64::MAX), true, true),
        (i128::MIN, i128::MAX, false, true),
        (i128::MIN, i128::MAX, true, true),
    ] {
        let Some(budget) = budget_for(canonical) else { continue };
        let graph = Graph::load_str(&format!("<urn:s> <urn:v> {min} ."), "turtle").unwrap();
        for threshold in [
            max.to_string(),
            format!(r#""{max}"^^<http://www.w3.org/2001/XMLSchema#decimal>"#),
        ] {
            // Negating the minimum of i128 promotes to double, where the maximum
            // rounds to the same value. In canonical answers this holds for i64
            // too. Adding zero also exercises eval_dec.
            for (op, expected) in [("=", usize::from(rounded)), (">", usize::from(!rounded))] {
                let run = |lhs: &str| {
                    let q = format!(
                        "SELECT ?n WHERE {{ ?s <urn:v> ?v BIND(-?v AS ?n) FILTER({lhs} {op} {threshold}) }}"
                    );
                    crate::query_with_budget(&graph, &q, &budget).unwrap().rows
                };
                let bound = run("?n");
                assert_eq!(bound.len(), expected, "{min}, ?n {op} {threshold}");
                for lhs in ["-?v", "(-?v + 0)"] {
                    assert_eq!(run(lhs), bound, "{min}, {lhs} {op} {threshold}");
                }
            }
        }
    }
}

#[test]
fn interpreted_negation_respects_the_operand_tier() {
    let graph = Graph::load_str("", "turtle").unwrap();
    let local = LocalVocab::default();
    let bindings = Bindings::unsorted(Vec::new(), Vec::new());
    for (min, datatype, canonical, equal) in [
        (i128::MIN, xsd::INTEGER, false, true),
        (i128::MIN, xsd::INTEGER, true, true),
        // Beyond i64 the negation is exact, except in canonical answers.
        (i128::from(i64::MIN), xsd::INTEGER, false, false),
        (i128::from(i64::MIN), xsd::INTEGER, true, true),
        // The same digits as an xsd:decimal fit after negation.
        (i128::from(i64::MIN), xsd::DECIMAL, true, false),
        // A nearby integer shares the minimum's image but negates exactly.
        (i128::MIN + 2, xsd::INTEGER, false, false),
        (i128::MIN + 2, xsd::INTEGER, true, false),
    ] {
        let Some(budget) = budget_for(canonical) else { continue };
        let literal =
            |n: i128, dt| Expression::Literal(Literal::new_typed_literal(n.to_string(), dt));
        let neg = Box::new(Expression::UnaryMinus(Box::new(literal(min, datatype))));
        let rhs = Box::new(literal(-(min + 1), xsd::INTEGER));
        let sum = Expression::Add(neg.clone(), Box::new(literal(0, xsd::INTEGER)));
        for (expr, expected) in [
            (Expression::Equal(neg.clone(), rhs.clone()), equal),
            (Expression::Greater(neg, rhs.clone()), !equal),
            (Expression::Equal(Box::new(sum), rhs), equal),
        ] {
            let value = budget::with_budget(&budget, || eval_expr(&graph, &local, &bindings, &[], &expr).unwrap());
            assert!(
                matches!(value, Value::Bool(b) if b == expected),
                "{expr:?}: {value:?}"
            );
        }
    }
}

#[test]
fn decimal_underflow_constant_agrees_with_bind() {
    let graph = decimal_graph("0.0");
    for sign in ["", "-"] {
        let tiny = format!("{sign}0.{}1", "0".repeat(324));
        let constant = format!("\"{tiny}\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
        assert_decimal_filter_bind(&graph, &format!("?v = {constant}"), false);
        assert_decimal_filter_bind(&graph, &format!("?v < {constant}"), sign.is_empty());
        assert_decimal_filter_bind(&graph, &format!("{constant} < ?v"), !sign.is_empty());
    }
}

#[test]
fn decimal_gate_remains_correct_after_fork_and_update() {
    let parent = decimal_graph("0.0");
    assert!(!parent.has_decimal_needing_exact_comparison());
    let fork = parent.fork();
    assert!(!fork.has_decimal_needing_exact_comparison());
    let tiny = format!("0.{}1", "0".repeat(324));
    let updated = crate::update(
        &fork,
        &format!("INSERT DATA {{ <urn:tiny> <urn:v> \"{tiny}\"^^<http://www.w3.org/2001/XMLSchema#decimal> }}"),
    )
    .unwrap();
    assert!(updated.has_decimal_needing_exact_comparison());
    assert!(!parent.has_decimal_needing_exact_comparison());
    assert!(!fork.has_decimal_needing_exact_comparison());
    let query = "SELECT ?v WHERE { ?s <urn:v> ?v FILTER(?v > 0) }";
    assert_eq!(
        crate::query(&updated, query).unwrap().rows,
        vec![vec![Some(decimal_term(&tiny))]]
    );
    assert_eq!(crate::count(&updated, query).unwrap(), 1);
}

#[test]
fn decimal_subnormal_collision_agrees_with_bind() {
    let low = format!("0.{}10", "0".repeat(322));
    let high = format!("0.{}11", "0".repeat(322));
    assert_eq!(low.parse::<f64>().unwrap(), high.parse::<f64>().unwrap());
    let graph = decimal_graph(&low);
    let constant = format!("\"{high}\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
    assert_decimal_filter_bind(&graph, &format!("?v = {constant}"), false);
    assert_decimal_filter_bind(&graph, &format!("?v < {constant}"), true);
}

#[test]
fn distinct_underflow_decimals_compare_and_sort_exactly() {
    let low = format!("0.{}1", "0".repeat(324));
    let high = format!("0.{}2", "0".repeat(324));
    let graph = decimal_graph(&low);
    let constant = format!("\"{high}\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
    assert_decimal_filter_bind(&graph, &format!("?v = {constant}"), false);
    assert_decimal_filter_bind(&graph, &format!("?v < {constant}"), true);
    assert_decimal_filter_bind(&graph, &format!("?v > {constant}"), false);
    // Both variable operands must survive a cache miss.
    let graph = Graph::load_str(
        &format!("<urn:b> <urn:v> {constant} .\n<urn:a> <urn:v> \"{low}\"^^<http://www.w3.org/2001/XMLSchema#decimal> ."),
        "ntriples",
    )
    .unwrap();
    let pair = crate::query(
        &graph,
        "SELECT ?x ?y WHERE { ?s <urn:v> ?x . ?t <urn:v> ?y FILTER(?x < ?y) }",
    )
    .unwrap();
    assert_eq!(
        pair.rows,
        vec![vec![Some(decimal_term(&low)), Some(decimal_term(&high))]]
    );
    let equal = crate::query(
        &graph,
        "SELECT ?x ?y WHERE { ?s <urn:v> ?x . ?t <urn:v> ?y FILTER(?x = ?y) }",
    )
    .unwrap();
    assert_eq!(equal.rows.len(), 2);
    let sorted = crate::query(&graph, "SELECT ?v WHERE { ?s <urn:v> ?v } ORDER BY ?v").unwrap();
    assert_eq!(
        sorted.rows,
        vec![
            vec![Some(decimal_term(&low))],
            vec![Some(decimal_term(&high))]
        ]
    );
    let extrema = crate::query(
        &graph,
        "SELECT (MIN(?v) AS ?lo) (MAX(?v) AS ?hi) WHERE { ?s <urn:v> ?v }",
    )
    .unwrap();
    assert_eq!(
        extrema.rows,
        vec![vec![Some(decimal_term(&low)), Some(decimal_term(&high))]]
    );
}

// A plain decimal coefficient times 10^exponent, without exponent notation.
fn scaled_decimal(coefficient: u64, exponent: i32, negative: bool) -> String {
    let digits = coefficient.to_string();
    let magnitude = if exponent >= 0 {
        format!("{digits}{}", "0".repeat(exponent as usize))
    } else {
        let scale = (-exponent) as usize;
        if scale < digits.len() {
            format!(
                "{}.{}",
                &digits[..digits.len() - scale],
                &digits[digits.len() - scale..]
            )
        } else {
            format!("0.{}{digits}", "0".repeat(scale - digits.len()))
        }
    };
    format!("{}{magnitude}", if negative { "-" } else { "" })
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config { cases: 256, failure_persistence: None, ..Default::default() })]
    #[test]
    fn decimal_filter_matches_exact_across_exponents(
        coefficient in 1_u64..1_000_000_000_000_000,
        exponent in -1100_i32..=310,
        negative in proptest::bool::ANY,
    ) {
        let lexical = scaled_decimal(coefficient, exponent, negative);
        let neighbor = scaled_decimal(coefficient + 1, exponent, negative);
        let graph = decimal_graph(&lexical);
        // Scaling by a positive power of ten preserves the coefficient order.
        // Negating both operands reverses it, even outside arithmetic capacity.
        for (rhs, order) in [
            ("0", Ordering::Greater),
            (lexical.as_str(), Ordering::Equal),
            (neighbor.as_str(), Ordering::Less),
        ] {
            let order = if negative { order.reverse() } else { order };
            let constant = format!("\"{rhs}\"^^<http://www.w3.org/2001/XMLSchema#decimal>");
            for (op, expected) in [
                ("=", order == Ordering::Equal),
                ("<", order == Ordering::Less),
                (">", order == Ordering::Greater),
                ("<=", order != Ordering::Greater),
                (">=", order != Ordering::Less),
            ] {
                assert_decimal_filter_bind(&graph, &format!("?v {op} {constant}"), expected);
            }
        }
    }
}

#[test]
fn dec_arithmetic_is_exact() {
    use std::cmp::Ordering::*;
    let d = |s: &str| Dec::parse(s).unwrap();
    // The classic: 0.1 + 0.2 == 0.3 exactly (false in f64).
    assert_eq!(d("0.1").checked_add(d("0.2")).unwrap().cmp(d("0.3")), Some(Equal));
    // 0.3 - 0.1 == 0.2 exactly.
    assert_eq!(d("0.3").checked_sub(d("0.1")).unwrap().cmp(d("0.2")), Some(Equal));
    // Mixed scales + integer/decimal.
    assert_eq!(d("1").checked_add(d("0.5")).unwrap().cmp(d("1.5")), Some(Equal));
    assert_eq!(d("83").checked_mul(d("0.5")).unwrap().cmp(d("41.5")), Some(Equal));
    assert_eq!(d("0.1").checked_mul(d("0.1")).unwrap().cmp(d("0.01")), Some(Equal));
    // Ordering across scales and signs.
    assert_eq!(d("0.30000000000000001").cmp(d("0.3")), Some(Greater));
    assert_eq!(d("-2.5").checked_add(d("1")).unwrap().cmp(d("-1.5")), Some(Equal));
    // Large integers beyond 2^53 stay exact.
    assert_eq!(d("9007199254740992").checked_add(d("1")).unwrap().cmp(d("9007199254740993")), Some(Equal));
    // Non-decimal lexical (exponent) -> not parseable here -> None.
    assert!(Dec::parse("1e5").is_none());
}

#[test]
fn cmp_decimal_str_is_exact() {
    use std::cmp::Ordering::*;
    // Integers beyond f64 precision, and high-precision decimals that share an f64.
    assert_eq!(cmp_decimal_str("9007199254740992", "9007199254740993"), Some(Less));
    assert_eq!(cmp_decimal_str("0.123456789012345678", "0.123456789012345679"), Some(Less));
    // Equality incl. non-canonical zeros / trailing zeros / signed zero.
    assert_eq!(cmp_decimal_str("1.50", "1.5"), Some(Equal));
    assert_eq!(cmp_decimal_str("007", "7"), Some(Equal));
    assert_eq!(cmp_decimal_str("-0", "0"), Some(Equal));
    assert_eq!(cmp_decimal_str("0.0", "-0.0"), Some(Equal));
    // Sign + magnitude.
    assert_eq!(cmp_decimal_str("-3", "2"), Some(Less));
    assert_eq!(cmp_decimal_str("-2", "-3"), Some(Greater));
    assert_eq!(cmp_decimal_str("10", "9"), Some(Greater));
    assert_eq!(cmp_decimal_str("1.1", "1.09"), Some(Greater));
    assert_eq!(cmp_decimal_str("0.1", "0.2"), Some(Less));
    // Integer vs decimal of equal value.
    assert_eq!(cmp_decimal_str("5", "5.0"), Some(Equal));
    assert_eq!(cmp_decimal_str("5", "5.0000000000000001"), Some(Less));
    // Malformed -> None (falls back to f64).
    assert_eq!(cmp_decimal_str("1.2.3", "1"), None);
    assert_eq!(cmp_decimal_str("1e5", "1"), None);
}

#[test]
fn interpreted_comparisons_keep_exact_values_beyond_the_tower() {
    let graph = Graph::load_str("", "n-triples").unwrap();
    let local = LocalVocab::default();
    let bindings = Bindings::unsorted(Vec::new(), Vec::new());
    let literal =
        |value: &str, datatype| Expression::Literal(Literal::new_typed_literal(value, datatype));
    let low = literal("340282366920938463463374607431768211456000", xsd::DECIMAL);
    let high = literal("340282366920938463463374607431768211456001", xsd::INTEGER);
    let two = Expression::Add(
        Box::new(literal("1", xsd::INTEGER)),
        Box::new(literal("1", xsd::INTEGER)),
    );
    let expressions = [
        Expression::Greater(Box::new(high.clone()), Box::new(low.clone())),
        Expression::Less(Box::new(low), Box::new(high.clone())),
        Expression::Greater(Box::new(high), Box::new(two.clone())),
        Expression::Equal(Box::new(two), Box::new(literal("2", xsd::INTEGER))),
        Expression::Less(
            Box::new(literal("1E0", xsd::DOUBLE)),
            Box::new(literal("2", xsd::INTEGER)),
        ),
    ];
    for strict in [false, true] {
        let limits = crate::QueryBudget {
            strict_numeric_capacity: strict,
            ..crate::QueryBudget::unlimited()
        };
        budget::with_budget(&limits, || {
            for expr in &expressions {
                let result = eval_expr(&graph, &local, &bindings, &[], expr).unwrap();
                assert!(matches!(result, Value::Bool(true)), "{expr:?}: {result:?}");
                assert!(budget::check(0).is_ok());
            }
        });
    }
}

#[test]
fn cached_ties_are_exact_on_both_sides_of_the_integer_boundary() {
    use Ordering::{Equal, Greater, Less};
    let bindings = Bindings::unsorted(Vec::new(), Vec::new());
    for (a, a_type, b, b_type, order) in [
        ("500", xsd::INTEGER, "+0500.000", xsd::DECIMAL, Equal),
        ("500", xsd::INTEGER, "5E2", xsd::FLOAT, Equal),
        ("0.1", xsd::DECIMAL, "0.1", xsd::DOUBLE, Equal),
        ("0", xsd::INTEGER, "-0.0", xsd::DECIMAL, Equal),
        ("0.123456789012345", xsd::DECIMAL, "0.123456789012346", xsd::DECIMAL, Less),
        // Too many digits for the cache, although both round to 500.
        ("500.00000000000000000001", xsd::DECIMAL, "500", xsd::INTEGER, Greater),
        ("9007199254740991", xsd::INTEGER, "9007199254740991.0", xsd::DECIMAL, Equal),
        ("9007199254740992", xsd::INTEGER, "9007199254740993", xsd::INTEGER, Less),
        ("9007199254740992", xsd::INTEGER, "+09007199254740992", xsd::INTEGER, Equal),
        // The integer promotes to double and rounds down to it.
        ("9007199254740993", xsd::INTEGER, "9007199254740992", xsd::DOUBLE, Equal),
    ] {
        let (a, b) = (Literal::new_typed_literal(a, a_type), Literal::new_typed_literal(b, b_type));
        for (a, b, order) in [(&a, &b, order), (&b, &a, order.reverse())] {
            let graph = Graph::load_str(&format!("<urn:s> <urn:a> {a} ; <urn:b> {b} ."), "turtle").unwrap();
            let both = "?s <urn:a> ?a ; <urn:b> ?b";
            for (op, holds) in [
                ("=", order.is_eq()),
                ("!=", order.is_ne()),
                ("<", order.is_lt()),
                ("<=", order.is_le()),
                (">", order.is_gt()),
                (">=", order.is_ge()),
            ] {
                // Stored, computed, constant and negated operands take different cache probes.
                for (pattern, test) in [
                    (both.to_owned(), format!("?a {op} ?b")),
                    (both.to_owned(), format!("-?b {op} -?a")),
                    ("?s <urn:a> ?a".to_owned(), format!("?a {op} {b}")),
                    ("?s <urn:b> ?b".to_owned(), format!("{a} {op} ?b")),
                    (format!("?s <urn:a> ?a BIND(COALESCE(?none, {b}) AS ?b)"), format!("?a {op} ?b")),
                ] {
                    let filter = format!("SELECT ?s {{ {pattern} FILTER({test}) }}");
                    let rows = crate::query(&graph, &filter).unwrap().rows.len();
                    assert_eq!(rows, usize::from(holds), "{filter}");
                }
            }
            // The interpreter has its own comparison entry points.
            let [x, y] = [a, b].map(|l| Box::new(Expression::Literal(l.clone())));
            for (expr, holds) in [
                (Expression::Equal(x.clone(), y.clone()), order.is_eq()),
                (Expression::Less(x, y), order.is_lt()),
            ] {
                let value = eval_expr(&graph, &LocalVocab::default(), &bindings, &[], &expr).unwrap();
                assert!(matches!(value, Value::Bool(v) if v == holds), "{expr:?}: {value:?}");
            }
        }
    }
}
