//! **(g) Groups with a constant key.** `GROUP BY ?t HAVING(?t = :Person)` asks about one group.
//! Once `?t` is `:Person` in the patterns below, the group needs no key: it is there if there is
//! any solution, and the constant is added to its result. An index can often count such a group
//! without reading it. A `DISTINCT` whose columns are all constant stops at the first solution.

use super::expr_has_var;
use super::unused::pattern_calls_out;
use oxrdf::vocab::xsd;
use oxrdf::{BlankNode, Literal, Variable};
use spargebra::algebra::{AggregateExpression, Expression, GraphPattern};

#[cfg(test)]
mod tests;

/// The constants that the pattern adds last.
fn constants(p: &GraphPattern) -> impl Iterator<Item = &Variable> {
    let mut p = p;
    std::iter::from_fn(move || match p {
        GraphPattern::Extend {
            inner,
            variable,
            expression: Expression::NamedNode(_) | Expression::Literal(_),
        } => {
            p = inner;
            Some(variable)
        }
        _ => None,
    })
}

/// Whether [`group`] can take a key out.
pub(super) fn has_constant_key(inner: &GraphPattern, keys: &[Variable]) -> bool {
    constants(inner).any(|v| keys.contains(v))
}

pub(super) fn group(
    mut inner: Box<GraphPattern>,
    mut keys: Vec<Variable>,
    mut aggregates: Vec<(Variable, AggregateExpression)>,
) -> GraphPattern {
    let (mut taken, mut kept) = (Vec::new(), Vec::new());
    while constants(&inner).next().is_some() {
        let GraphPattern::Extend {
            inner: below,
            variable,
            expression,
        } = *inner
        else {
            unreachable!("this adds a constant")
        };
        inner = below;
        let is_key = keys.contains(&variable);
        let read = |a: &AggregateExpression| match a {
            AggregateExpression::CountSolutions { .. } => false,
            AggregateExpression::FunctionCall { expr, .. } => expr_has_var(expr, &variable),
        };
        if aggregates.iter().any(|(_, a)| read(a)) {
            kept.push((variable.clone(), expression.clone()));
        }
        if is_key {
            // A query can name a key twice.
            keys.retain(|k| *k != variable);
            taken.push((variable, expression));
        }
    }
    let extended = |p, by: Vec<(Variable, Expression)>| {
        by.into_iter()
            .rev()
            .fold(p, |inner, (variable, expression)| GraphPattern::Extend {
                inner: Box::new(inner),
                variable,
                expression,
            })
    };
    let inner = Box::new(extended(*inner, kept));
    if !keys.is_empty() || taken.is_empty() {
        return extended(
            GraphPattern::Group {
                inner,
                variables: keys,
                aggregates,
            },
            taken,
        );
    }
    // Without a key there is a group even without a solution.
    let all = AggregateExpression::CountSolutions { distinct: false };
    let number = match aggregates.iter().find(|(_, a)| *a == all) {
        Some((v, _)) => v.clone(),
        None => {
            // A new name, as the parser makes them.
            let v = Variable::new_unchecked(BlankNode::default().as_str());
            aggregates.push((v.clone(), all));
            v
        }
    };
    let not_empty = GraphPattern::Filter {
        expr: Expression::Greater(
            Box::new(number.into()),
            Box::new(Literal::new_typed_literal("0", xsd::INTEGER).into()),
        ),
        inner: Box::new(GraphPattern::Group {
            inner,
            variables: keys,
            aggregates,
        }),
    };
    extended(not_empty, taken)
}

/// Whether all solutions of a pattern are equal, and a caller doesn't see how many it computes.
pub(super) fn is_constant(p: &GraphPattern) -> bool {
    let GraphPattern::Project { inner, variables } = p else {
        return false;
    };
    variables.iter().all(|v| constants(inner).any(|w| v == w)) && !pattern_calls_out(inner)
}

pub(super) fn distinct(inner: Box<GraphPattern>) -> GraphPattern {
    if is_constant(&inner) {
        GraphPattern::Slice {
            inner,
            start: 0,
            length: Some(1),
        }
    } else {
        GraphPattern::Distinct { inner }
    }
}
