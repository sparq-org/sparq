//! Data dependence is independent of the admissible operator set. In
//! particular, a UNION of VALUES is read-free even when it cannot be used.
use super::*;

#[derive(Default)]
pub(super) struct Access {
    pub reads: bool,
    pub adjust: bool,
}

// Walk iteratively, including operators outside the depth-limited unary
// grammar. A structural limit must never masquerade as a data access.
pub(super) fn access(pattern: &G) -> Access {
    let mut result = Access::default();
    let mut nodes = vec![pattern];
    let mut expressions = Vec::new();
    // Inspect calls even after seeing a read. Enabling the complete
    // Function enum must not admit ADJUST in a skipped branch.
    while !nodes.is_empty() || !expressions.is_empty() {
        if let Some(node) = nodes.pop() {
            match node {
                G::Bgp { patterns } => {
                    if !patterns.is_empty() {
                        result.reads = true;
                    }
                }
                G::Values { .. } => (),
                G::Path { .. } => result.reads = true,
                G::Graph { inner, .. } | G::Service { inner, .. } => {
                    result.reads = true;
                    nodes.push(inner);
                }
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
                            OrderExpression::Asc(e) | OrderExpression::Desc(e) => {
                                expressions.push(e)
                            }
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
        } else if let Some(e) = expressions.pop() {
            use E::*;
            match e {
                NamedNode(_) | Literal(_) | Variable(_) | Bound(_) => (),
                Exists(inner) => {
                    result.reads = true;
                    nodes.push(inner);
                }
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
                Coalesce(args) => expressions.extend(args),
                FunctionCall(f, args) => {
                    result.adjust |= matches!(f, spargebra::algebra::Function::Adjust);
                    expressions.extend(args);
                }
            }
        }
    }
    result
}
