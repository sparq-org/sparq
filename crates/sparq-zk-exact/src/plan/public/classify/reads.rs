//! Data dependence is independent of the admissible operator set. In
//! particular, a UNION of VALUES is read-free even when it cannot be used.
use super::*;

// Walk iteratively, including operators outside the depth-limited unary
// grammar. A structural limit must never masquerade as a data access.
pub(super) fn reads_nothing(pattern: &G) -> bool {
    let mut nodes = vec![pattern];
    let mut expressions = Vec::new();
    while let Some(node) = nodes.pop() {
        match node {
            G::Bgp { patterns } => {
                if !patterns.is_empty() {
                    return false;
                }
            }
            G::Values { .. } => (),
            G::Path { .. } | G::Graph { .. } | G::Service { .. } => return false,
            G::Join { left, right }
            | G::Union { left, right }
            | G::Minus { left, right }
            | G::Lateral { left, right } => {
                nodes.push(left);
                nodes.push(right);
            }
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                nodes.push(left);
                nodes.push(right);
                expressions.extend(expression);
            }
            G::Filter { inner, expr }
            | G::Extend {
                inner,
                expression: expr,
                ..
            } => {
                nodes.push(inner);
                expressions.push(expr);
            }
            G::OrderBy { inner, expression } => {
                nodes.push(inner);
                for key in expression {
                    match key {
                        OrderExpression::Asc(e) | OrderExpression::Desc(e) => expressions.push(e),
                    }
                }
            }
            G::Group {
                inner, aggregates, ..
            } => {
                nodes.push(inner);
                for (_, aggregate) in aggregates {
                    match aggregate {
                        A::CountSolutions { .. } => (),
                        A::FunctionCall { expr, .. } => expressions.push(expr),
                    }
                }
            }
            G::Project { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Slice { inner, .. } => nodes.push(inner),
        }
    }
    while let Some(e) = expressions.pop() {
        use E::*;
        match e {
            NamedNode(_) | Literal(_) | Variable(_) | Bound(_) => (),
            Exists(_) => return false,
            Or(a, b)
            | And(a, b)
            | Equal(a, b)
            | SameTerm(a, b)
            | Greater(a, b)
            | GreaterOrEqual(a, b)
            | Less(a, b)
            | LessOrEqual(a, b)
            | Add(a, b)
            | Subtract(a, b)
            | Multiply(a, b)
            | Divide(a, b) => {
                expressions.push(a);
                expressions.push(b);
            }
            UnaryPlus(a) | UnaryMinus(a) | Not(a) => expressions.push(a),
            In(a, rest) => {
                expressions.push(a);
                expressions.extend(rest);
            }
            If(a, b, c) => {
                expressions.push(a);
                expressions.push(b);
                expressions.push(c);
            }
            Coalesce(args) | FunctionCall(_, args) => expressions.extend(args),
        }
    }
    true
}
