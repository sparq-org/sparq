//! **(f) Early filters.** SPARQL applies the filters of a group to the whole
//! group, so `?a :year ?y FILTER(?y = 1945) OPTIONAL { ?a :title ?t }` first joins
//! all titles and then drops most rows. A condition moves below an operator that
//! passes the same rows on:
//!
//! - `OPTIONAL`: the variables are certain on the left or missing on the right.
//!   Every left solution reaches the filter anyway.
//! - `UNION`: both sides are filtered.
//! - `BIND`: the condition does not mention the new variable.
//! - `MINUS`: the condition now also sees the solutions that `MINUS` drops. So only
//!   conditions move that pick a few values of a variable.
//! - Joins that are not one group of patterns and paths: like `OPTIONAL`, for each
//!   side, and like `MINUS`, because the join can drop solutions too.
//!
//! - The columns of a subquery, if it returns the variables of the condition.
//! - `DISTINCT`, and `GROUP BY` for its keys, if the condition is `?v = constant`.
//!   There are often far fewer groups than solutions, and an index can count them, so
//!   any other condition can take longer for the solutions than for the groups.
//!
//! `EXISTS`, extension functions and functions with a new value for each call
//! never move. A condition stays too if a call of an extension function or of a
//! `SERVICE` would then see fewer solutions, because it can fail the query.

use super::{
    certain_vars, constant_keys, fold_and, pattern_contains_var, rewrite_filter, triple_has_var, visit_conjuncts,
};
use crate::algebra_walk::{all_expr, all_pattern, Visitor};
use crate::exec::{can_skip_call, is_cast};
use oxrdf::Variable;
use spargebra::algebra::{AggregateExpression, AggregateFunction, Expression, Function, GraphPattern};
use std::borrow::Cow;

type Conditions<'a> = Vec<&'a Expression>;

/// Splits a filter into the conditions that can move into `inner` and the others.
/// `None` if none can.
pub(super) fn split<'a>(expr: &'a Expression, inner: &GraphPattern) -> Option<(Conditions<'a>, Conditions<'a>)> {
    use GraphPattern as G;
    let operator = match inner {
        G::LeftJoin { .. } | G::Union { .. } | G::Extend { .. } | G::Minus { .. } => true,
        G::Project { .. } | G::Distinct { .. } | G::Reduced { .. } | G::Group { .. } => true,
        G::Join { .. } => !is_group(inner),
        _ => false,
    };
    if !operator || !fits(expr, inner) || !all_pattern(inner, &mut CannotFail { moves: false }) {
        return None;
    }
    let (mut early, mut late) = (Vec::new(), Vec::new());
    visit_conjuncts(expr, &mut |e| if moves(e, inner) { early.push(e) } else { late.push(e) });
    (!early.is_empty() && late.iter().all(|e| all_expr(e, &mut CannotFail { moves: false }))).then_some((early, late))
}

/// Puts the conditions that [`split`] found below the first operator.
pub(super) fn place(early: &[&Expression], inner: GraphPattern) -> GraphPattern {
    use GraphPattern as G;
    let all = |p| filtered(early.iter().copied(), p);
    match inner {
        G::LeftJoin { left, right, expression } => G::LeftJoin { left: all(left), right, expression },
        G::Minus { left, right } => G::Minus { left: all(left), right },
        G::Union { left, right } => G::Union { left: all(left), right: all(right) },
        G::Extend { inner, variable, expression } => G::Extend { inner: all(inner), variable, expression },
        G::Project { inner, variables } => G::Project { inner: all(inner), variables },
        G::Distinct { inner } => constant_keys::distinct(all(inner)),
        G::Reduced { inner } => G::Reduced { inner: all(inner) },
        G::Group { inner, variables, aggregates } => constant_keys::group(all(inner), variables, aggregates),
        G::Join { left, right } => {
            let (mut on_left, mut on_right) = (early.to_vec(), early.to_vec());
            on_left.retain(|e| same_value(e, &left, &right));
            on_right.retain(|e| same_value(e, &right, &left));
            G::Join { left: filtered(on_left.into_iter(), left), right: filtered(on_right.into_iter(), right) }
        }
        _ => unreachable!("split only moves conditions into these operators"),
    }
}

fn filtered<'a>(conditions: impl Iterator<Item = &'a Expression>, p: Box<GraphPattern>) -> Box<GraphPattern> {
    match fold_and(conditions.cloned().collect()) {
        Some(expr) => Box::new(rewrite_filter(&expr, Cow::Owned(*p)).expect("an owned pattern comes back")),
        None => p,
    }
}

fn moves(e: &Expression, inner: &GraphPattern) -> bool {
    use GraphPattern as G;
    all_expr(e, &mut CannotFail { moves: true })
        && match inner {
            G::LeftJoin { left, right, .. } => same_value(e, left, right),
            G::Union { .. } => true,
            G::Extend { variable, .. } => all_variables(e, |v| v != variable),
            G::Minus { .. } => picks_values(e, 16),
            G::Project { variables, .. } => all_variables(e, |v| variables.contains(v)),
            G::Distinct { inner } | G::Reduced { inner } => finds_one_value(e, inner),
            G::Group { inner, variables, .. } => {
                all_variables(e, |v| variables.contains(v)) && finds_one_value(e, inner)
            }
            G::Join { left, right } => {
                picks_values(e, 16) && (same_value(e, left, right) || same_value(e, right, left))
            }
            _ => false,
        }
}

/// Accepts what cannot fail the query, so that nothing changes if it sees fewer
/// solutions. A condition that `moves` must also have the same value each time.
struct CannotFail {
    moves: bool,
}

impl Visitor for CannotFail {
    fn pattern(&mut self, p: &GraphPattern) -> bool {
        !matches!(p, GraphPattern::Service { .. })
    }

    fn expression(&mut self, e: &Expression) -> bool {
        use Function as F;
        match e {
            Expression::Exists(_) => !self.moves,
            Expression::FunctionCall(F::Rand | F::Now | F::Uuid | F::StrUuid | F::BNode, _) => {
                !self.moves && cfg!(not(any(target_arch = "wasm32", target_os = "zkvm")))
            }
            Expression::FunctionCall(f, args) => can_skip_call(f) || is_cast(f, args),
            _ => true,
        }
    }

    fn aggregate(&mut self, a: &AggregateExpression) -> bool {
        !matches!(a, AggregateExpression::FunctionCall { name: AggregateFunction::Custom(_), .. })
    }
}

/// Whether a condition has the same value on a solution of `from` and on this
/// solution joined with one of `other`.
fn same_value(e: &Expression, from: &GraphPattern, other: &GraphPattern) -> bool {
    all_variables(e, |v| certain_vars(from).contains(v) || !pattern_contains_var(other, v))
}

/// The evaluator plans the patterns, paths and filters of a group together.
fn is_group(p: &GraphPattern) -> bool {
    match p {
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } => true,
        GraphPattern::Join { left, right } => is_group(left) && is_group(right),
        GraphPattern::Filter { inner, .. } => is_group(inner),
        _ => false,
    }
}

/// Whether a condition picks at most so many values of a variable. That costs little for
/// each row, and usually drops most of them.
fn picks_values(e: &Expression, most: usize) -> bool {
    fn count(e: &Expression) -> Option<usize> {
        use Expression as E;
        let constant = |e: &E| matches!(e, E::NamedNode(_) | E::Literal(_));
        match e {
            E::Equal(a, b) | E::SameTerm(a, b) => match (&**a, &**b) {
                (E::Variable(_), c) | (c, E::Variable(_)) => constant(c).then_some(1),
                _ => None,
            },
            E::In(v, list) => {
                (matches!(**v, E::Variable(_)) && list.iter().all(constant)).then_some(list.len())
            }
            E::Or(a, b) => Some(count(a)? + count(b)?),
            _ => None,
        }
    }
    count(e).is_some_and(|values| values <= most)
}

fn all_variables(e: &Expression, test: impl FnMut(&Variable) -> bool) -> bool {
    struct Variables<F>(F);
    impl<F: FnMut(&Variable) -> bool> Visitor for Variables<F> {
        fn expression(&mut self, e: &Expression) -> bool {
            match e {
                Expression::Variable(v) | Expression::Bound(v) => (self.0)(v),
                _ => true,
            }
        }
    }
    all_expr(e, &mut Variables(test))
}

/// Whether a condition is `?v = constant` and gets to a triple pattern with the variable. An
/// index then finds its solutions, while any other condition below a `DISTINCT` or a group has
/// to look at each solution: there can be far more of them than groups.
fn finds_one_value(e: &Expression, inner: &GraphPattern) -> bool {
    fn from_triples(p: &GraphPattern, v: &Variable) -> bool {
        use GraphPattern as G;
        match p {
            G::Bgp { patterns } => patterns.iter().any(|t| triple_has_var(t, v)),
            G::Join { left, right } => from_triples(left, v) || from_triples(right, v),
            G::Union { left, right } => from_triples(left, v) && from_triples(right, v),
            G::Project { inner, variables } | G::Group { inner, variables, .. } => {
                variables.contains(v) && from_triples(inner, v)
            }
            G::LeftJoin { left: inner, .. }
            | G::Minus { left: inner, .. }
            | G::Extend { inner, .. }
            | G::Filter { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner } => from_triples(inner, v),
            _ => false,
        }
    }
    picks_values(e, 1) && all_variables(e, |v| from_triples(inner, v))
}

/// Limits the time for one filter. Each operator that a condition passes looks up
/// its variables in the patterns below, and a `UNION` needs a copy.
fn fits(expr: &Expression, inner: &GraphPattern) -> bool {
    const MOST: usize = 1 << 20;
    #[derive(Default)]
    struct Size {
        operators: usize,
        nodes: usize,
        variables: usize,
    }
    impl Visitor for Size {
        fn pattern(&mut self, p: &GraphPattern) -> bool {
            self.operators += 1;
            self.nodes += match p {
                GraphPattern::Bgp { patterns } => patterns.len(),
                GraphPattern::Values { bindings, .. } => bindings.len(),
                _ => 1,
            };
            self.nodes <= MOST
        }
        fn expression(&mut self, e: &Expression) -> bool {
            self.nodes += 1;
            self.variables += usize::from(matches!(e, Expression::Variable(_) | Expression::Bound(_)));
            self.nodes <= MOST
        }
    }
    let (mut filter, mut pattern) = (Size::default(), Size::default());
    all_expr(expr, &mut filter)
        && all_pattern(inner, &mut pattern)
        && pattern.operators.saturating_mul(pattern.nodes).saturating_mul(filter.variables) <= MOST
        && pattern.operators.saturating_mul(filter.nodes) <= MOST
}
