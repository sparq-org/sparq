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
    pub repeated_assignment: bool,
}

// Walk iteratively, including operators outside the depth-limited unary
// grammar. A structural limit must never masquerade as a data access.
pub(super) fn access(pattern: &G) -> Access {
    // A mask can contain nested aggregates. Read checks must not start
    // another walk of their masks while checking extremum eligibility.
    walk(pattern, None)
}

pub(super) fn access_for(pattern: &G, profile: u64) -> Access {
    walk(pattern, Some(profile))
}

// Whether a pattern keeps rows by comparing them.
fn cut(pattern: &G) -> bool {
    use spargebra::algebra::AggregateFunction::{Max, Min};
    match pattern {
        G::Slice { .. } => true,
        G::Group { aggregates, .. } => aggregates.iter().any(|(_, a)| {
            matches!(
                a,
                A::FunctionCall {
                    name: Min | Max,
                    ..
                }
            )
        }),
        _ => false,
    }
}

fn walk(pattern: &G, profile: Option<u64>) -> Access {
    let mut result = Access::default();
    // Each entry has its depth and the number of cuts around it.
    let mut nodes = vec![(pattern, (1, 0))];
    let mut expressions: Vec<(&E, (usize, usize))> = Vec::new();
    // Inspect calls even after seeing a read. Enabling the complete
    // Function enum must not admit ADJUST in a skipped branch.
    while !nodes.is_empty() || !expressions.is_empty() {
        if let Some((node, (depth, cuts))) = nodes.pop() {
            result.too_deep |= depth > DEPTH || cuts > CUTS;
            let next = (depth + 1, cuts + usize::from(cut(node)));
            match node {
                G::Bgp { patterns } => {
                    if !patterns.is_empty() {
                        result.reads = true;
                    }
                }
                G::Values { .. } => (),
                G::Path { path, .. } => {
                    result.reads = true;
                    result.too_deep |= deep_path(path, next.0);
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
                    // v11 keeps the restriction on repeated computed group
                    // keys local. After parsing, a fresh alias and an explicit
                    // BIND followed by two reads have the same algebra.
                    let mut keys = BTreeSet::new();
                    let repeated: BTreeSet<_> =
                        variables.iter().filter(|v| !keys.insert(*v)).collect();
                    if !repeated.is_empty() {
                        let mut source = inner.as_ref();
                        while let G::Extend {
                            variable, inner, ..
                        } = source
                        {
                            result.repeated_assignment |= repeated.contains(variable);
                            source = inner;
                        }
                    }
                    nodes.push((inner, next));
                    for (_, aggregate) in aggregates {
                        match aggregate {
                            A::CountSolutions { .. } => (),
                            A::FunctionCall { expr, .. } => {
                                if let Some(profile) = profile {
                                    result.ambiguous_extremum |=
                                        extremum_page(inner, variables, aggregate, profile)
                                            .is_err();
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
        } else if let Some((e, (depth, cuts))) = expressions.pop() {
            result.too_deep |= depth > DEPTH;
            let next = (depth + 1, cuts);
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

// A lexical boolean tie is observable with sameTerm. In a VALUES
// column the engine keeps the first minimum and the last maximum.
pub(in crate::plan) fn boolean_extremum(mut input: &G, aggregate: &A) -> bool {
    let A::FunctionCall {
        name: F::Min | F::Max,
        expr: E::Variable(v),
        ..
    } = aggregate
    else {
        return false;
    };
    while let G::Filter { inner, .. } = input {
        input = inner;
    }
    column(input, v).is_ok_and(|mut values| {
        values.all(|term| {
            matches!(term, Some(GroundTerm::Literal(l)) if l.datatype() == xsd::BOOLEAN
            && matches!(l.value(), "true" | "false" | "0" | "1"))
        })
    })
}

// Even a projected constant can observe a choice through HAVING. Check
// the original operand before any rewrite, then require the same signed
// page on the physical scan during lowering. Filters only mask rows.
pub(in crate::plan) fn extremum_page(
    mut input: &G,
    keys: &[Variable],
    aggregate: &A,
    profile: u64,
) -> Result<Option<usize>> {
    let A::FunctionCall {
        name: name @ (F::Min | F::Max),
        expr,
        ..
    } = aggregate
    else {
        return Ok(None);
    };
    let E::Variable(v) = expr else { return Err(NO) };
    // A private mask can expose the first or last eligible spelling
    // of an equal boolean value, just as an unordered private cut can.
    if boolean_extremum(input, aggregate) && !public_sample_input(input) {
        return Err(NO);
    }
    while let G::Filter { inner, .. } = input {
        input = inner;
    }
    // A group key has one identity per group. A canonical integer column
    // has one identity per value. Both keep the existing comparison.
    if keys.contains(v)
        || aggregate_column(input, expr, name).is_ok()
        || boolean_extremum(input, aggregate)
    {
        return Ok(None);
    }
    let G::Bgp { patterns } = input else {
        return Err(NO);
    };
    let [triple] = patterns.as_slice() else {
        return Err(NO);
    };
    // A short IRI or a plain string has a unique spelling for each
    // order key. On these scans a conditional bound can establish that
    // fact without relying on the issuer to break a private tie. Keep the
    // stricter rule for mixed object columns and temporal or numeric ties.
    if let N::NamedNode(p) = &triple.predicate {
        let name = p.as_str();
        let wide = profile != sparq_merkle_suite::columns::SCHEMA;
        let subject =
            matches!(&triple.subject, T::Variable(s) if s == v) && (wide || !table::ground(name));
        let object = matches!(&triple.object, T::Variable(o) if o == v)
            && (table::account_iri(name, profile) || (wide && name == table::NAME));
        if subject || object {
            return Ok(None);
        }
    }
    let (T::Variable(s), N::NamedNode(p), T::Variable(o)) =
        (&triple.subject, &triple.predicate, &triple.object)
    else {
        return Err(NO);
    };
    if o != v || o == s || !table::quantity(p.as_str(), profile) {
        return Err(NO);
    }
    Ok(Some(
        PAGES
            .iter()
            .position(|(iri, _)| *iri == p.as_str())
            .ok_or(NO)?,
    ))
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
