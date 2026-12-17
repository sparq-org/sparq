//! Data dependence is independent of the admissible operator set. In
//! particular, a UNION of VALUES is read-free even when it cannot be used.
use super::*;

#[derive(Default)]
pub(super) struct Access {
    pub reads: bool,
    pub adjust: bool,
    pub too_deep: bool,
    pub ambiguous_extremum: bool,
    pub sliced: bool,
}

// Walk iteratively, including operators outside the depth-limited unary
// grammar. A structural limit must never masquerade as a data access.
pub(super) fn access(pattern: &G) -> Access {
    let mut result = Access::default();
    let mut nodes = vec![(pattern, 1)];
    let mut expressions: Vec<(&E, usize)> = Vec::new();
    // Inspect calls even after seeing a read. Enabling the complete
    // Function enum must not admit ADJUST in a skipped branch.
    while !nodes.is_empty() || !expressions.is_empty() {
        if let Some((node, depth)) = nodes.pop() {
            result.too_deep |= depth > DEPTH;
            let next = depth + 1;
            match node {
                G::Bgp { patterns } => {
                    if !patterns.is_empty() {
                        result.reads = true;
                    }
                }
                G::Values { .. } => (),
                G::Path { path, .. } => {
                    result.reads = true;
                    result.too_deep |= deep_path(path, next);
                }
                G::Graph { inner, .. } | G::Service { inner, .. } => {
                    result.reads = true;
                    nodes.push((inner, next));
                }
                G::Join { left, right }
                | G::Union { left, right }
                | G::Minus { left, right }
                | G::Lateral { left, right } => {
                    nodes.push((left, next));
                    nodes.push((right, next));
                }
                G::LeftJoin {
                    left,
                    right,
                    expression,
                } => {
                    nodes.push((left, next));
                    nodes.push((right, next));
                    expressions.extend(expression.iter().map(|arg| (arg, next)));
                }
                G::Filter { inner, expr }
                | G::Extend {
                    inner,
                    expression: expr,
                    ..
                } => {
                    nodes.push((inner, next));
                    expressions.push((expr, next));
                }
                G::OrderBy { inner, expression } => {
                    nodes.push((inner, next));
                    for key in expression {
                        match key {
                            OrderExpression::Asc(e) | OrderExpression::Desc(e) => {
                                expressions.push((e, next))
                            }
                        }
                    }
                }
                G::Group {
                    inner,
                    variables,
                    aggregates,
                } => {
                    nodes.push((inner, next));
                    for (_, aggregate) in aggregates {
                        match aggregate {
                            A::CountSolutions { .. } => (),
                            A::FunctionCall { expr, name, .. } => {
                                if matches!(name, F::Min | F::Max) {
                                    result.ambiguous_extremum |=
                                        !unique_choice(inner, variables, expr, name);
                                }
                                expressions.push((expr, next));
                            }
                        }
                    }
                }
                G::Project { inner, .. } | G::Distinct { inner } | G::Reduced { inner } => {
                    nodes.push((inner, next))
                }
                G::Slice { inner, .. } => {
                    result.sliced = true;
                    nodes.push((inner, next));
                }
            }
        } else if let Some((e, depth)) = expressions.pop() {
            result.too_deep |= depth > DEPTH;
            let next = depth + 1;
            use E::*;
            match e {
                NamedNode(_) | Literal(_) | Variable(_) | Bound(_) => (),
                Exists(inner) => {
                    result.reads = true;
                    nodes.push((inner, next));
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
                    expressions.push((a, next));
                    expressions.push((b, next));
                }
                UnaryPlus(a) | UnaryMinus(a) | Not(a) => expressions.push((a, next)),
                In(a, rest) => {
                    expressions.push((a, next));
                    expressions.extend(rest.iter().map(|arg| (arg, next)));
                }
                If(a, b, c) => {
                    expressions.push((a, next));
                    expressions.push((b, next));
                    expressions.push((c, next));
                }
                Coalesce(args) => expressions.extend(args.iter().map(|arg| (arg, next))),
                FunctionCall(f, args) => {
                    result.adjust |= matches!(f, spargebra::algebra::Function::Adjust);
                    expressions.extend(args.iter().map(|arg| (arg, next)));
                }
            }
        }
    }
    result
}

// A FILTER can remove occurrences, never add a different spelling. A
// group key is already one RDF identity per group. In every other case
// require a column whose possible ties are known identical before reading
// any data. Even a projected constant can observe a tie through HAVING.
fn unique_choice(mut input: &G, keys: &[Variable], expr: &E, name: &F) -> bool {
    if matches!(expr, E::Variable(v) if keys.contains(v)) {
        return true;
    }
    while let G::Filter { inner, .. } = input {
        input = inner;
    }
    aggregate_column(input, expr, name).is_ok()
}

fn deep_path(path: &spargebra::algebra::PropertyPathExpression, depth: usize) -> bool {
    use spargebra::algebra::PropertyPathExpression::*;
    let mut stack = vec![(path, depth)];
    while let Some((path, depth)) = stack.pop() {
        if depth > DEPTH {
            return true;
        }
        match path {
            NamedNode(_) | NegatedPropertySet(_) => (),
            Reverse(p) | ZeroOrMore(p) | OneOrMore(p) | ZeroOrOne(p) => stack.push((p, depth + 1)),
            Sequence(a, b) | Alternative(a, b) => {
                stack.push((a, depth + 1));
                stack.push((b, depth + 1));
            }
        }
    }
    false
}
