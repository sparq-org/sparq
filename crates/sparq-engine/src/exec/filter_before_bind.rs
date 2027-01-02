//! Move independent FILTER conjuncts into the BGP below a chain of BINDs.
//! Execution and both planning-only EXPLAIN formats use the same rewrite.

use super::*;

/// The default limits on one computed string and all retained strings apply
/// even without a query budget. A BIND can intern one result per skipped row.
/// Only move simple strings small enough that none of them are counted.
struct ReorderCheck<'a> {
    available: &'a FxHashSet<Variable>,
    term_bytes: usize,
    bind: bool,
}

impl ReorderCheck<'_> {
    /// Bound the lexical bytes of plain string arguments. A previous BIND can
    /// grow its input, so the dictionary bound only covers variables of the BGP.
    fn plain_bytes(&self, arg: &Expression) -> Option<usize> {
        use spargebra::algebra::Function;
        match arg {
            Expression::Literal(l) if l.datatype() == xsd::STRING => Some(l.value().len()),
            Expression::FunctionCall(Function::Str, args) => match args.as_slice() {
                [Expression::Variable(v)] if self.available.contains(v) => Some(self.term_bytes),
                _ => None,
            },
            _ => None,
        }
    }

    fn short_string(&self, args: &[Expression]) -> bool {
        args.iter()
            .try_fold(xsd::STRING.as_str().len(), |bytes, arg| {
                bytes.checked_add(self.plain_bytes(arg)?)
            })
            .is_some_and(computed_strings::unconditionally_small)
    }
}

/// A decimal fraction written as `.1` can become `-0.1` when interned.
/// Allow for both extra bytes on stored operands and query constants. Addition
/// and subtraction take the larger scale, division caps it at 18, and the
/// integer part fits in an i128. Only multiplication can add the scales.
fn small_operand(bytes: usize) -> bool {
    computed_strings::unconditionally_small(bytes.saturating_add(2))
}

impl crate::algebra_walk::Visitor for ReorderCheck<'_> {
    fn expression(&mut self, e: &Expression) -> bool {
        use spargebra::algebra::Function as F;
        match e {
            Expression::Exists(_) | Expression::Multiply(_, _) => false,
            Expression::Literal(l) => small_operand(computed_strings::literal_bytes(l)),
            Expression::NamedNode(n) => computed_strings::unconditionally_small(n.as_str().len()),
            Expression::FunctionCall(f, args) => match f {
                F::Str => self.short_string(std::slice::from_ref(e)),
                F::Concat => self.bind && self.short_string(args),
                F::IsIri
                | F::IsBlank
                | F::IsLiteral
                | F::IsNumeric
                | F::IsTriple
                | F::Abs
                | F::Ceil
                | F::Floor
                | F::Round
                | F::StrLen
                | F::Contains
                | F::StrStarts
                | F::StrEnds
                | F::LangMatches => true,
                // Includes custom and volatile calls and computed regular
                // expressions, which have their own smaller pattern limit.
                _ => false,
            },
            _ => true,
        }
    }
}

/// A FILTER accepts a row exactly when every top-level conjunct has true EBV.
/// False and expression errors both drop the row. Whole-query failures are
/// different: skipping a BIND or changing short-circuit order could hide one.
/// Check every expression, including the ones that will stay above BIND.
pub(crate) fn filter_before_bind(graph: &Graph, pattern: &GraphPattern) -> Option<GraphPattern> {
    use GraphPattern::{Bgp, Extend, Filter};

    let Filter { expr, inner } = pattern else {
        return None;
    };
    if !matches!(inner.as_ref(), Extend { .. })
        || trace::enabled()
        || !filter_reordering_allowed()
        || budget::working_set_limited()
    {
        return None;
    }
    #[cfg(feature = "read-trace")]
    if view::trace().is_some() {
        return None;
    }

    let mut base = inner.as_ref();
    let mut binds = Vec::new();
    while let Extend {
        inner,
        variable,
        expression,
    } = base
    {
        binds.push((variable, expression));
        base = inner;
    }
    // Don't fuse a pre-existing filter that might have side effects, or
    // cross any scope boundary. Only variables of this BGP are available.
    let Bgp { .. } = base else {
        return None;
    };
    let mut available = FxHashSet::default();
    collect_pattern_vars(base, &mut available);
    for (variable, _) in &binds {
        available.remove(*variable);
    }

    let term_bytes = graph.dict().term_bytes_upper_bound();
    if !small_operand(term_bytes) {
        return None;
    }
    let mut safe = ReorderCheck {
        available: &available,
        term_bytes,
        bind: false,
    };
    if !crate::algebra_walk::all_expr(expr, &mut safe) {
        return None;
    }
    safe.bind = true;
    for (_, expression) in &binds {
        if !crate::algebra_walk::all_expr(expression, &mut safe) {
            return None;
        }
    }

    let conjuncts = split_and(expr);
    // A balanced boolean expression can be much wider than it is deep.
    // Bound the extra operator depth when turning its leaves into filters.
    if conjuncts.len() > 64 {
        return None;
    }
    let (early, late): (Vec<_>, Vec<_>) = conjuncts
        .into_iter()
        .partition(|e| filter_scope_ok(e, &available));
    if early.is_empty() {
        return None;
    }

    // Separate filters let the existing scan planner recognise each comparison.
    // Rebuilding from the inside out preserves the order of dependent BINDs.
    let filter = |inner, expr: &Expression| Filter {
        expr: expr.clone(),
        inner: Box::new(inner),
    };
    let mut plan = early.into_iter().fold(base.clone(), filter);
    for (variable, expression) in binds.into_iter().rev() {
        plan = Extend {
            inner: Box::new(plan),
            variable: variable.clone(),
            expression: expression.clone(),
        };
    }
    Some(late.into_iter().fold(plan, filter))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{explain, explain_analyze, query, QueryBudget};
    use spargebra::Query;

    const QUERY: &str = r#"SELECT * WHERE {
        ?s <urn:v> ?n
        BIND(CONCAT(STR(?s), "x") AS ?m)
        FILTER(?n = 5)
    }"#;

    fn data() -> Graph {
        Graph::load_str(
            "<urn:a> <urn:v> 4 . <urn:b> <urn:v> 5 . <urn:c> <urn:v> 6 .",
            "turtle",
        )
        .unwrap()
    }

    #[test]
    fn only_matching_rows_reach_bind() {
        let graph = data();
        let parsed = crate::PreparedQuery::parse(QUERY).unwrap();
        let Query::Select { pattern, .. } = parsed.query() else {
            unreachable!()
        };
        let mut local = LocalVocab::for_dataset(&graph);
        let rows = eval_graph_pattern(&graph, &mut local, pattern).unwrap();
        assert_eq!(rows.rows.len(), 1);
        // Interned terms record the actual BIND output, including values
        // the old plan discarded. No timing or test-only optimizer switch.
        assert_eq!(
            local.terms,
            [Term::Literal(Literal::new_simple_literal("urn:bx"))]
        );
        let plan = explain(&graph, QUERY).unwrap();
        assert!(plan.contains("filter ?n = 5 pushed into scan"), "{plan}");
        let analyzed = explain_analyze(&graph, QUERY).unwrap();
        assert!(analyzed.contains("Extend (BIND ?m)  rows=3"), "{analyzed}");
    }

    #[test]
    fn mixed_conjuncts_keep_bind_dependencies_and_unbound_values() {
        let graph = data();
        let text = r#"SELECT ?s ?m ?k WHERE {
            ?s <urn:v> ?n
            BIND(?n - 4 AS ?m)
            BIND(1 / ?m AS ?k)
            FILTER((!BOUND(?k) || ?k = 1) && ?n <= 5 && ?m >= 0)
        } ORDER BY ?s"#;
        let result = query(&graph, text).unwrap();
        assert_eq!(result.rows.len(), 2);
        assert!(result.rows[0][2].is_none());
        assert!(result.rows[1][2].is_some());
        let plan = explain(&graph, text).unwrap();
        assert!(plan.contains("filter ?n <= 5 pushed into scan"), "{plan}");
        assert!(
            plan.find("Filter ").unwrap() < plan.find("Extend / BIND").unwrap(),
            "{plan}"
        );
    }

    #[cfg(feature = "explain-json")]
    #[test]
    fn structured_explain_shows_the_same_order() {
        let plan = crate::explain_plan(&data(), QUERY).unwrap();
        let bind = &plan.children[0];
        assert_eq!(bind.operator, "Extend (BIND ?m)");
        assert!(bind.children[0].operator.contains("1 filters"));
        let analyzed = crate::explain_plan_analyze(&data(), QUERY).unwrap();
        assert_eq!(analyzed.operator, "Filter");
        assert_eq!(analyzed.children[0].actual, Some(3));
    }

    #[test]
    fn computed_arguments_do_not_use_the_stored_term_bound() {
        for body in [
            "BIND(CONCAT(STR(?s), 'x') AS ?m) BIND(CONCAT(STR(?m), 'y') AS ?k)",
            "BIND(CONCAT(CONCAT(STR(?s), 'x'), 'y') AS ?m)",
            "BIND(CONCAT(STR(?s), 'x'@en) AS ?m)",
            "BIND(?n * ?n AS ?m)",
        ] {
            let text = format!("SELECT * {{ ?s <urn:v> ?n {body} FILTER(?n = 5) }}");
            let plan = explain(&data(), &text).unwrap();
            assert!(!plan.contains("pushed into scan"), "{plan}");
        }
    }

    #[test]
    fn multiple_early_filters_preserve_duplicate_solutions() {
        let graph =
            Graph::load_str("<urn:a> <urn:v> 5, 6, 7 . <urn:b> <urn:v> 5 .", "turtle").unwrap();
        let text = r#"SELECT ?m WHERE {
            ?s <urn:v> ?n
            BIND(CONCAT(STR(?s), "x") AS ?m)
            FILTER(?n >= 5 && ?n < 7 && STRSTARTS(STR(?s), "urn:a"))
        }"#;
        let rows = query(&graph, text).unwrap().rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], rows[1]);
        assert_eq!(
            rows[0][0],
            Some(Term::Literal(Literal::new_simple_literal("urn:ax")))
        );
        let plan = explain(&graph, text).unwrap();
        assert!(plan.contains("filter ?n >= 5 pushed into scan"), "{plan}");
    }

    #[cfg(feature = "regex")]
    #[test]
    fn computed_pattern_failure_is_neither_created_nor_hidden() {
        let long = "x".repeat(computed_strings::MAX_PATTERN_BYTES + 1);
        let graph = Graph::load_str(&format!(r#"<urn:a> <urn:v> "{long}" ."#), "turtle").unwrap();
        let short_circuit = "SELECT ?s { ?s <urn:v> ?n BIND(false AS ?m)
            FILTER(?m && REGEX('x', ?n)) }";
        assert!(query(&graph, short_circuit).unwrap().rows.is_empty());
        let hidden = "SELECT ?s { ?s <urn:v> ?n BIND(REGEX('x', ?n) AS ?m) FILTER(false) }";
        let error = query(&graph, hidden).unwrap_err();
        assert!(error.contains("max-bytes"), "{error}");
    }

    #[cfg(feature = "regex")]
    #[test]
    fn short_regex_blocks_scan_pushdown() {
        // Keep the dictionary small so the size guard cannot mask the REGEX check.
        let graph = data();
        for (body, pushed) in [
            ("BIND(?n AS ?m) FILTER(?n = 5)", true),
            ("BIND(REGEX(STR(?s), 'b') AS ?m) FILTER(?n = 5)", false),
            ("BIND(?n AS ?m) FILTER(?n = 5 && REGEX(STR(?m), '5'))", false),
        ] {
            let text = format!("SELECT * {{ ?s <urn:v> ?n {body} }}");
            let plan = explain(&graph, &text).unwrap();
            assert_eq!(
                plan.contains("filter ?n = 5 pushed into scan"),
                pushed,
                "{text} {plan}"
            );
        }
    }

    #[test]
    fn aborts_are_not_hidden() {
        for body in [
            "BIND(<urn:missing>(?n) AS ?m) FILTER(?n = 0)",
            "BIND(?n AS ?m) FILTER(<urn:missing>(?m) && ?n = 0)",
            "BIND(?n AS ?m) FILTER(?n = 0 && <urn:missing>(?m))",
        ] {
            let text = format!("SELECT * {{ ?s <urn:v> ?n {body} }}");
            let plan = explain(&data(), &text).unwrap();
            assert!(!plan.contains("pushed into scan"), "{plan}");
            if !body.contains("0 &&") {
                let error = query(&data(), &text).unwrap_err();
                assert!(error.contains("urn:missing"), "{error}");
            }
        }
    }

    #[test]
    fn volatile_calls_exists_and_dependent_disjunction_stay_put() {
        for body in [
            "BIND(RAND() AS ?m) FILTER(?n = 5)",
            "BIND(?n AS ?m) FILTER(?n = 5 && RAND() > 0)",
            "BIND(?n AS ?m) FILTER(?n = 5 && EXISTS { ?s <urn:v> ?m })",
            "BIND(?n AS ?m) FILTER(?n = 5 || ?m = 4)",
            "BIND(?n AS ?m) FILTER(BOUND(?m))",
        ] {
            let text = format!("SELECT * {{ ?s <urn:v> ?n {body} }}");
            let plan = explain(&data(), &text).unwrap();
            assert!(
                plan.find("Filter ").unwrap() < plan.find("Extend / BIND").unwrap(),
                "{plan}"
            );
        }
    }

    #[test]
    fn capacity_and_canonical_settings_keep_the_original_plan() {
        let graph = data();
        for budget in [
            QueryBudget {
                strict_numeric_capacity: true,
                ..Default::default()
            },
            QueryBudget {
                temporal_year_range: Some((1900, 2100)),
                ..Default::default()
            },
            QueryBudget {
                max_rows: Some(1),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(1024),
                ..Default::default()
            },
            #[cfg(feature = "canonical-answers")]
            QueryBudget {
                canonical_answers: true,
                ..Default::default()
            },
        ] {
            let plan = budget::with_budget(&budget, || explain(&graph, QUERY)).unwrap();
            assert!(!plan.contains("pushed into scan"), "{plan}");
        }
    }
}
