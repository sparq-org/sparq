//! Finding `SERVICE` in a parsed request.
//!
//! The matches name every variant, so that a new one in the algebra has to be
//! decided here before this compiles.

use spargebra::algebra::{AggregateExpression, Expression, GraphPattern, OrderExpression};
use spargebra::Query;

/// What a request with `SERVICE` is refused with.
pub(super) const REASON: &str = "SERVICE would send a part of the request to another machine";

/// Whether evaluating `query` could ask another endpoint.
pub(super) fn in_query(query: &Query) -> bool {
    let (Query::Select { pattern, .. }
    | Query::Construct { pattern, .. }
    | Query::Describe { pattern, .. }
    | Query::Ask { pattern, .. }) = query;
    in_pattern(pattern)
}

/// Whether evaluating `pattern` could ask another endpoint.
pub(super) fn in_pattern(pattern: &GraphPattern) -> bool {
    match pattern {
        GraphPattern::Service { .. } => true,
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } | GraphPattern::Values { .. } => false,
        GraphPattern::Join { left, right }
        | GraphPattern::Lateral { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } => in_pattern(left) || in_pattern(right),
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => {
            in_pattern(left) || in_pattern(right) || expression.as_ref().is_some_and(in_expression)
        }
        GraphPattern::Filter { expr, inner } => in_expression(expr) || in_pattern(inner),
        GraphPattern::Extend {
            inner, expression, ..
        } => in_expression(expression) || in_pattern(inner),
        GraphPattern::Graph { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Project { inner, .. }
        | GraphPattern::Slice { inner, .. } => in_pattern(inner),
        GraphPattern::OrderBy { inner, expression } => {
            let by = |order: &OrderExpression| match order {
                OrderExpression::Asc(e) | OrderExpression::Desc(e) => in_expression(e),
            };
            expression.iter().any(by) || in_pattern(inner)
        }
        GraphPattern::Group {
            inner, aggregates, ..
        } => {
            let aggregate = |aggregate: &AggregateExpression| match aggregate {
                AggregateExpression::CountSolutions { .. } => false,
                AggregateExpression::FunctionCall { expr, .. } => in_expression(expr),
            };
            aggregates.iter().any(|(_, a)| aggregate(a)) || in_pattern(inner)
        }
    }
}

fn in_expression(expression: &Expression) -> bool {
    match expression {
        Expression::Exists(pattern) => in_pattern(pattern),
        Expression::NamedNode(_)
        | Expression::Literal(_)
        | Expression::Variable(_)
        | Expression::Bound(_) => false,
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
        | Expression::Divide(a, b) => in_expression(a) || in_expression(b),
        Expression::UnaryPlus(a) | Expression::UnaryMinus(a) | Expression::Not(a) => {
            in_expression(a)
        }
        Expression::If(a, b, c) => [a, b, c].into_iter().any(|e| in_expression(e)),
        Expression::In(a, list) => in_expression(a) || list.iter().any(in_expression),
        Expression::Coalesce(list) | Expression::FunctionCall(_, list) => {
            list.iter().any(in_expression)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE: &str = "SERVICE SILENT ?e { ?s ?p ?o }";

    fn found(query: &str) -> bool {
        let parsed = spargebra::SparqlParser::new().parse_query(query);
        in_query(&parsed.unwrap_or_else(|e| panic!("{query}: {e}")))
    }

    #[test]
    fn a_service_is_found_wherever_it_is() {
        for pattern in [
            "@",
            "{ SELECT DISTINCT ?s { @ } LIMIT 1 }",
            "?s ?p ?o { SELECT REDUCED ?s { @ } }",
            "@ ?s ?p ?o",
            "?s ?p ?o LATERAL { @ }",
            "GRAPH ?g { @ }",
            "{ ?s ?p ?o } UNION { @ }",
            "{ @ } UNION { ?s ?p ?o }",
            "?s ?p ?o MINUS { @ }",
            "?s ?p ?o OPTIONAL { @ }",
            "?s ?p ?o OPTIONAL { ?a ?b ?c FILTER EXISTS { @ } }",
            "@ FILTER(?s = 1)",
            "BIND(EXISTS { @ } AS ?x)",
            "FILTER NOT EXISTS { @ }",
            "FILTER(1 = 2 || EXISTS { @ })",
            "FILTER(EXISTS { @ } && 1 = 2)",
            "FILTER(1 < 2 + EXISTS { @ })",
            "FILTER(-EXISTS { @ } = 1)",
            "FILTER(1 IN (2, EXISTS { @ }))",
            "FILTER(EXISTS { @ } IN (2))",
            "FILTER(IF(true, false, EXISTS { @ }))",
            "FILTER(COALESCE(1, EXISTS { @ }))",
            "FILTER(STR(EXISTS { @ }) = '')",
            "{ SELECT (SUM(EXISTS { @ }) AS ?n) { ?s ?p ?o } }",
            "{ SELECT (COUNT(*) AS ?n) { @ } GROUP BY ?s }",
            "{ SELECT ?s { ?s ?p ?o } ORDER BY DESC(EXISTS { @ }) }",
        ] {
            for form in ["SELECT *", "ASK", "CONSTRUCT { ?s ?p ?o }", "DESCRIBE ?s"] {
                let query = |inner| format!("{form} WHERE {{ {} }}", pattern.replace('@', inner));
                assert!(found(&query(SERVICE)), "{pattern}");
                assert!(!found(&query("{ ?s ?p 'SERVICE <x> { }' }")), "{pattern}");
            }
        }
    }
}
