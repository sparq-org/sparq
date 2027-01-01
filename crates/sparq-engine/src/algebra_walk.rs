//! Shared short-circuiting traversal of graph patterns, expressions and aggregates.
//! Includes EXISTS subpatterns wherever an expression can occur.

use spargebra::algebra::{
    AggregateExpression, AggregateFunction, Expression, Function, GraphPattern, OrderExpression,
};

pub(crate) trait Visitor {
    fn pattern(&mut self, _: &GraphPattern) -> bool {
        true
    }
    /// Whether to visit what is inside a pattern that [`pattern`](Self::pattern) accepted.
    fn descend(&mut self, _: &GraphPattern) -> bool {
        true
    }
    fn expression(&mut self, _: &Expression) -> bool {
        true
    }
    fn aggregate(&mut self, _: &AggregateExpression) -> bool {
        true
    }
}

pub(crate) fn all_pattern(p: &GraphPattern, visitor: &mut impl Visitor) -> bool {
    visitor.pattern(p)
        && (!visitor.descend(p) || match p {
            GraphPattern::Bgp { .. } | GraphPattern::Path { .. } | GraphPattern::Values { .. } => {
                true
            }
            GraphPattern::Service { inner, .. } => all_pattern(inner, visitor),
            GraphPattern::Join { left, right }
            | GraphPattern::Union { left, right }
            | GraphPattern::Minus { left, right } => {
                all_pattern(left, visitor) && all_pattern(right, visitor)
            }
            // `Lateral` (SEP-0006) is unconditionally present — the workspace enables
            // spargebra's `sep-0006`, which is a spargebra feature, not one of ours.
            GraphPattern::Lateral { left, right } => {
                all_pattern(left, visitor) && all_pattern(right, visitor)
            }
            GraphPattern::LeftJoin {
                left,
                right,
                expression,
            } => {
                all_pattern(left, visitor)
                    && all_pattern(right, visitor)
                    && expression
                        .as_ref()
                        .map(|e| all_expr(e, visitor))
                        .unwrap_or(true)
            }
            GraphPattern::Filter { expr, inner } => {
                all_expr(expr, visitor) && all_pattern(inner, visitor)
            }
            GraphPattern::Graph { inner, .. }
            | GraphPattern::Distinct { inner }
            | GraphPattern::Reduced { inner }
            | GraphPattern::Project { inner, .. }
            | GraphPattern::Slice { inner, .. } => all_pattern(inner, visitor),
            GraphPattern::Extend {
                inner, expression, ..
            } => all_pattern(inner, visitor) && all_expr(expression, visitor),
            GraphPattern::OrderBy { inner, expression } => {
                all_pattern(inner, visitor)
                    && expression.iter().all(|o| {
                        let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = o;
                        all_expr(e, visitor)
                    })
            }
            GraphPattern::Group {
                inner, aggregates, ..
            } => {
                all_pattern(inner, visitor)
                    && aggregates.iter().all(|(_, a)| all_aggregate(a, visitor))
            }
        })
}

fn all_aggregate(a: &AggregateExpression, visitor: &mut impl Visitor) -> bool {
    visitor.aggregate(a)
        && match a {
            AggregateExpression::CountSolutions { .. } => true,
            AggregateExpression::FunctionCall { expr, .. } => all_expr(expr, visitor),
        }
}

pub(crate) fn all_expr(e: &Expression, visitor: &mut impl Visitor) -> bool {
    visitor.expression(e)
        && match e {
            Expression::NamedNode(_)
            | Expression::Literal(_)
            | Expression::Variable(_)
            | Expression::Bound(_) => true,
            Expression::Or(a, b)
            | Expression::And(a, b)
            | Expression::Equal(a, b)
            | Expression::SameTerm(a, b)
            | Expression::Greater(a, b)
            | Expression::GreaterOrEqual(a, b)
            | Expression::Less(a, b)
            | Expression::LessOrEqual(a, b)
            | Expression::Add(a, b)
            | Expression::Subtract(a, b)
            | Expression::Multiply(a, b)
            | Expression::Divide(a, b) => all_expr(a, visitor) && all_expr(b, visitor),
            Expression::UnaryPlus(a) | Expression::UnaryMinus(a) | Expression::Not(a) => {
                all_expr(a, visitor)
            }
            Expression::In(a, list) => {
                all_expr(a, visitor) && list.iter().all(|e| all_expr(e, visitor))
            }
            Expression::If(a, b, c) => {
                all_expr(a, visitor) && all_expr(b, visitor) && all_expr(c, visitor)
            }
            Expression::Coalesce(list) => list.iter().all(|e| all_expr(e, visitor)),
            // EXISTS contains a graph pattern, including inside other expressions.
            Expression::Exists(inner) => all_pattern(inner, visitor),
            Expression::FunctionCall(_, args) => args.iter().all(|e| all_expr(e, visitor)),
        }
}

/// Whether evaluating `p` again over the same data gives the same solutions. Calls into code
/// that the engine can't inspect count as different: SERVICE, extension functions and aggregates.
pub(crate) fn is_deterministic(p: &GraphPattern) -> bool {
    struct Deterministic;
    impl Visitor for Deterministic {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            !matches!(p, GraphPattern::Service { .. })
        }
        fn expression(&mut self, e: &Expression) -> bool {
            let Expression::FunctionCall(f, args) = e else {
                return true;
            };
            match f {
                Function::Now
                | Function::Rand
                | Function::Uuid
                | Function::StrUuid
                | Function::BNode => false,
                Function::Custom(iri) => args.len() == 1 && crate::is_builtin_cast(iri.as_str()),
                _ => true,
            }
        }
        fn aggregate(&mut self, a: &AggregateExpression) -> bool {
            !matches!(
                a,
                AggregateExpression::FunctionCall {
                    name: AggregateFunction::Custom(_),
                    ..
                }
            )
        }
    }
    all_pattern(p, &mut Deterministic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_that_can_change_are_not_deterministic() {
        let of = |body: &str| {
            let agg = oxrdf::NamedNode::new_unchecked("http://e/agg");
            let q = format!(
                "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT * WHERE {{ {body} }}"
            );
            let parser = spargebra::SparqlParser::new().with_custom_aggregate_function(agg);
            match parser.parse_query(&q).unwrap() {
                spargebra::Query::Select { pattern, .. } => is_deterministic(&pattern),
                _ => unreachable!(),
            }
        };
        assert!(of(
            "?s ?p ?o FILTER(xsd:integer(?o) > 3 && REGEX(STR(?s), \"a\"))"
        ));
        assert!(of(
            "{ SELECT ?s (SUM(?o) AS ?n) WHERE { ?s ?p ?o } GROUP BY ?s }"
        ));
        for body in [
            "SERVICE <http://e/> { ?s ?p ?o }",
            "?s ?p ?o OPTIONAL { SERVICE SILENT <http://e/> { ?s ?p ?x } }",
            "?s ?p ?o FILTER(<http://e/f>(?o))",
            "?s ?p ?o FILTER(xsd:integer(?o, 1))",
            "?s ?p ?o BIND(STRUUID() AS ?x)",
            "?s ?p ?o BIND(UUID() AS ?x)",
            "?s ?p ?o BIND(BNODE() AS ?x)",
            "?s ?p ?o FILTER(RAND() < 0.5)",
            "?s ?p ?o FILTER EXISTS { ?s ?p ?x FILTER(NOW() > ?x) }",
            "{ SELECT (<http://e/agg>(DISTINCT ?o) AS ?n) WHERE { ?s ?p ?o } }",
        ] {
            assert!(!of(body), "{body}");
        }
    }
}
