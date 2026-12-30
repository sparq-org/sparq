//! Apply the modifiers above a `GRAPH` inside of it.
//!
//! Each named graph has a dictionary of its own, so every solution of a `GRAPH`
//! is translated, although the query may only count the solutions, or keep a
//! few of them or one of their variables. The rewrites here let each graph
//! drop what the query does not need, with the plans that exist for a query of
//! that graph alone. The modifiers outside stay if they still have to combine
//! the graphs.

use super::*;
use crate::algebra_walk::{all_expr, Visitor};
use std::borrow::Cow;
use GraphPattern as G;

#[cfg(test)]
thread_local! {
    /// Patterns that were changed.
    pub(super) static PUSHED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `p` with a part of its work moved into a `GRAPH` below it. Applied to its own
/// result, it soon returns `None`.
pub(super) fn push(graph: &Graph, local: &LocalVocab, p: &GraphPattern) -> Option<GraphPattern> {
    if !above_graph(p) || !restrict::allowed(local) {
        return None;
    }
    let dataset = local.dataset.unwrap_or(graph);
    let pushed = rewrite(dataset, p)?;
    debug_assert!(
        rewrite(dataset, &pushed)
            .and_then(|p| rewrite(dataset, &p))
            .is_none(),
        "no end: {p}"
    );
    if budget::keep_ordinary_plan() {
        return None;
    }
    #[cfg(test)]
    PUSHED.set(PUSHED.get() + 1);
    Some(pushed)
}

/// A cheap test for the shapes below.
fn above_graph(mut p: &GraphPattern) -> bool {
    loop {
        match p {
            G::Graph { .. } => return true,
            G::Project { inner, .. }
            | G::Distinct { inner }
            | G::Slice { inner, .. }
            | G::Group { inner, .. }
            | G::OrderBy { inner, .. }
            | G::Filter { inner, .. }
            | G::Extend { inner, .. } => p = inner,
            _ => return false,
        }
    }
}

fn rewrite(dataset: &Graph, p: &GraphPattern) -> Option<GraphPattern> {
    match p {
        G::Project { inner, variables } => {
            let below = Below::of(inner)?;
            let inner = below.project(|v| variables.contains(v), |p| p)?;
            Some(project(inner, variables.clone()))
        }
        G::Distinct { inner } => {
            let G::Project { inner, variables } = inner.as_ref() else {
                return None;
            };
            let below = Below::of(inner)?;
            // Do all solutions of the graphs differ then?
            let (kept, all) = below.kept(|v| variables.contains(v));
            let differ = !all
                && kept.iter().all(|v| variables.contains(v))
                && below.separate(dataset, variables);
            // One solution stands for all of a graph that differ in nothing else.
            let inner = below.project(|v| variables.contains(v), distinct)?;
            let inner = project(inner, variables.clone());
            Some(if differ { inner } else { distinct(inner) })
        }
        G::Slice {
            inner,
            start,
            length,
        } => {
            let first = length.and_then(|length| start.checked_add(length));
            let inner = first
                .and_then(|count| first_of_each(inner, count))
                .or_else(|| rewrite(dataset, inner))?;
            Some(slice(inner, *start, *length))
        }
        G::Group {
            inner,
            variables,
            aggregates,
        } => group(dataset, inner, variables, aggregates),
        _ => None,
    }
}

fn project(inner: GraphPattern, variables: Vec<Variable>) -> GraphPattern {
    let inner = Box::new(inner);
    G::Project { inner, variables }
}

fn slice(inner: GraphPattern, start: usize, length: Option<usize>) -> GraphPattern {
    let inner = Box::new(inner);
    G::Slice {
        inner,
        start,
        length,
    }
}

/// Solutions without a variable are all the same.
fn distinct(inner: GraphPattern) -> GraphPattern {
    match &inner {
        G::Project { variables, .. } if variables.is_empty() => slice(inner, 0, Some(1)),
        _ => G::Distinct {
            inner: Box::new(inner),
        },
    }
}

/// ORDER BY with a LIMIT: each graph only has to supply its first `count`
/// solutions.
fn first_of_each(p: &GraphPattern, count: usize) -> Option<GraphPattern> {
    let (p, differ) = match p {
        G::Distinct { inner } => (inner.as_ref(), true),
        p => (p, false),
    };
    let (p, variables) = match p {
        G::Project { inner, variables } => (inner.as_ref(), Some(variables)),
        p => (p, None),
    };
    let G::OrderBy { inner, expression } = p else {
        return None;
    };
    let keys = || expression.iter().map(order_key);
    let below = Below::of(inner)?;
    if count > TOP_K_ORDER_BY_THRESHOLD
        || !below.whole_graphs()
        // In one graph, a key that only depends on its name is the same for all.
        || !keys().all(|e| repeatable(e) && !(below.names(e) && below.varies(e)))
        || matches!(*below.inner, G::Slice { length: Some(length), .. } if length <= count)
    {
        return None;
    }
    let selected = |v: &Variable| variables.is_none_or(|vs| vs.contains(v));
    let (kept, all) = below.kept(|v| selected(v) || keys().any(|e| expr_has_var(e, v)));
    // Solutions that differ only in their keys can be the same above.
    if differ && !kept.iter().all(selected) {
        return None;
    }
    let ordered = |inner| G::OrderBy {
        inner: Box::new(inner),
        expression: expression.clone(),
    };
    let reduced = |p| if differ { distinct(p) } else { p };
    let mut p = ordered(below.around(|p| {
        let p = if all { p } else { project(p, kept) };
        slice(ordered(reduced(p)), 0, Some(count))
    }));
    if let Some(variables) = variables {
        p = project(p, variables.clone());
    }
    Some(reduced(p))
}

fn order_key(key: &OrderExpression) -> &Expression {
    let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = key;
    e
}

fn group(
    dataset: &Graph,
    inner: &GraphPattern,
    variables: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Option<GraphPattern> {
    use AggregateExpression as A;
    let below = Below::of(inner)?;
    let inside = |a: &AggregateExpression| match a {
        A::CountSolutions { .. } => true,
        A::FunctionCall { name, expr, .. } => {
            // These show the order of their solutions.
            use AggregateFunction as F;
            !matches!(name, F::Sample | F::GroupConcat { .. } | F::Custom(_))
                && repeatable(expr)
                && !below.names(expr)
        }
    };
    if below.whole_graphs() && aggregates.iter().all(|(_, a)| inside(a)) {
        let keys: Vec<Variable> = variables
            .iter()
            .filter(|v| !below.is_name(v))
            .cloned()
            .collect();
        // Without a key, there is one group even if the graph does not exist.
        let exists = match below.name {
            NamedNodePattern::NamedNode(name) if variables.is_empty() => {
                matches!(
                    view::named_graph(dataset, &name.clone().into()),
                    Ok(Some(_))
                )
            }
            _ => true,
        };
        let named = keys.len() < variables.len();
        if exists && below.separate(dataset, variables) {
            return Some(below.around(|p| groups(p, keys, aggregates.to_vec(), named)));
        }
        let counts = |a: &AggregateExpression| {
            use AggregateFunction::Count;
            matches!(
                a,
                A::CountSolutions { distinct: false }
                    | A::FunctionCall {
                        name: Count,
                        distinct: false,
                        ..
                    }
            )
        };
        if !aggregates.is_empty() && aggregates.iter().all(|(_, a)| counts(a)) {
            // The sum of the counts of all graphs.
            let parts: Vec<Variable> = (0..aggregates.len()).map(own_variable).collect();
            let sums = aggregates.iter().zip(&parts).map(|((v, _), part)| {
                let sum = A::FunctionCall {
                    name: AggregateFunction::Sum,
                    expr: Expression::Variable(part.clone()),
                    distinct: false,
                };
                (v.clone(), sum)
            });
            let sums = sums.collect();
            let parts = parts
                .into_iter()
                .zip(aggregates.iter().map(|(_, a)| a.clone()));
            let inner = below.around(|p| groups(p, keys, parts.collect(), named));
            return Some(plain_group(inner, variables.to_vec(), sums));
        }
    }
    let needed = |v: &Variable| {
        variables.contains(v)
            || aggregates.iter().any(|(_, a)| match a {
                A::CountSolutions { distinct } => *distinct,
                A::FunctionCall { expr, .. } => !repeatable(expr) || expr_has_var(expr, v),
            })
    };
    let inner = below.project(needed, |p| match aggregates {
        [] => distinct(p),
        _ => p,
    })?;
    Some(plain_group(inner, variables.to_vec(), aggregates.to_vec()))
}

/// A variable that no query can contain.
fn own_variable(i: usize) -> Variable {
    Variable::new_unchecked(format!("{i} in a graph"))
}

fn plain_group(
    inner: GraphPattern,
    variables: Vec<Variable>,
    aggregates: Vec<(Variable, AggregateExpression)>,
) -> GraphPattern {
    G::Group {
        inner: Box::new(inner),
        variables,
        aggregates,
    }
}

/// The groups of one graph. Without a key, there is one group even if there are
/// no solutions. But a graph that is `named` by its groups has none then.
fn groups(
    inner: GraphPattern,
    keys: Vec<Variable>,
    mut aggregates: Vec<(Variable, AggregateExpression)>,
    named: bool,
) -> GraphPattern {
    if !named || !keys.is_empty() {
        return plain_group(inner, keys, aggregates);
    }
    let results: Vec<Variable> = aggregates.iter().map(|(v, _)| v.clone()).collect();
    let all = AggregateExpression::CountSolutions { distinct: false };
    let count = match aggregates.iter().find(|(_, a)| *a == all) {
        Some((v, _)) => v.clone(),
        None => {
            let v = own_variable(aggregates.len());
            aggregates.push((v.clone(), all));
            v
        }
    };
    let some = Expression::Greater(
        Box::new(Expression::Variable(count)),
        Box::new(Expression::Literal(0.into())),
    );
    let groups = G::Filter {
        expr: some,
        inner: Box::new(plain_group(inner, keys, aggregates)),
    };
    project(groups, results)
}

/// Can `e` be evaluated in the named graph instead, and a different number of
/// times? EXISTS reads the graph outside.
fn repeatable(e: &Expression) -> bool {
    struct Repeatable;
    impl Visitor for Repeatable {
        fn pattern(&mut self, _: &GraphPattern) -> bool {
            false
        }
        fn expression(&mut self, e: &Expression) -> bool {
            !matches!(e, Expression::FunctionCall(f, _) if !can_skip_call(f))
        }
    }
    all_expr(e, &mut Repeatable)
}

/// A step between a modifier and the `GRAPH`.
enum Step<'a> {
    Filter(Expression),
    Extend(&'a Variable, &'a Expression),
    OrderBy(&'a [OrderExpression]),
}

/// What is below a modifier: a `GRAPH` with steps above it.
struct Below<'a> {
    name: &'a NamedNodePattern,
    /// The pattern inside, with the steps that do not need the name.
    inner: Cow<'a, GraphPattern>,
    moved: bool,
    /// The other steps. The first one is next to the `GRAPH`.
    outside: Vec<Step<'a>>,
}

impl<'a> Below<'a> {
    fn of(p: &'a GraphPattern) -> Option<Self> {
        match p {
            G::Graph { name, inner } => Some(Self {
                name,
                inner: Cow::Borrowed(inner),
                moved: false,
                outside: Vec::new(),
            }),
            G::Filter { expr, inner } => {
                let mut below = Self::of(inner)?;
                if !repeatable(expr) {
                    return None;
                }
                let (inside, outside): (Vec<_>, Vec<_>) =
                    split_and(expr).into_iter().partition(|e| below.can_move(e));
                let all = |es: Vec<&Expression>| {
                    let and = |a, b| Expression::And(Box::new(a), Box::new(b));
                    es.into_iter().cloned().reduce(and)
                };
                if let Some(expr) = all(inside) {
                    below.replace(|inner| G::Filter { expr, inner });
                }
                below.outside.extend(all(outside).map(Step::Filter));
                Some(below)
            }
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                let mut below = Self::of(inner)?;
                if !repeatable(expression) {
                    return None;
                }
                if below.can_move(expression) && !below.is_name(variable) {
                    below.replace(|inner| G::Extend {
                        inner,
                        variable: variable.clone(),
                        expression: expression.clone(),
                    });
                } else {
                    below.outside.push(Step::Extend(variable, expression));
                }
                Some(below)
            }
            G::OrderBy { inner, expression } => {
                let mut below = Self::of(inner)?;
                if !expression.iter().all(|key| repeatable(order_key(key))) {
                    return None;
                }
                below.outside.push(Step::OrderBy(expression));
                Some(below)
            }
            _ => None,
        }
    }

    fn replace(&mut self, step: impl FnOnce(Box<GraphPattern>) -> GraphPattern) {
        let inner = std::mem::replace(&mut self.inner, Cow::Owned(G::default()));
        self.inner = Cow::Owned(step(Box::new(inner.into_owned())));
        self.moved = true;
    }

    fn is_name(&self, v: &Variable) -> bool {
        matches!(self.name, NamedNodePattern::Variable(name) if name == v)
    }

    /// Do solutions of different graphs differ in `variables`?
    fn separate(&self, dataset: &Graph, variables: &[Variable]) -> bool {
        match self.name {
            NamedNodePattern::NamedNode(_) => true,
            NamedNodePattern::Variable(name) => {
                variables.contains(name) && !dataset.has_repeated_names()
            }
        }
    }

    /// Does `e` mention the name of the graph?
    fn names(&self, e: &Expression) -> bool {
        matches!(self.name, NamedNodePattern::Variable(name) if expr_has_var(e, name))
    }

    /// Can `e` differ between the solutions of a graph?
    fn varies(&self, e: &Expression) -> bool {
        in_scope_vars(&self.inner)
            .iter()
            .any(|v| expr_has_var(e, v))
    }

    /// Is `e` the same for a solution of the pattern inside?
    fn can_move(&self, e: &Expression) -> bool {
        let later = |step: &Step| matches!(step, Step::Extend(v, _) if expr_has_var(e, v));
        !self.names(e) && !self.outside.iter().any(later)
    }

    /// Does the query see all solutions of a graph, or none of them?
    fn whole_graphs(&self) -> bool {
        let of_name = |step: &Step| match step {
            Step::Filter(e) => !self.varies(e),
            Step::Extend(..) | Step::OrderBy(_) => false,
        };
        let inside = matches!(self.name, NamedNodePattern::Variable(name) if pattern_has_var(&self.inner, name));
        !inside && self.outside.iter().all(of_name)
    }

    /// The variables inside that are `needed` above, or by a step, and whether
    /// these are all.
    fn kept(&self, needed: impl Fn(&Variable) -> bool) -> (Vec<Variable>, bool) {
        let mut variables = in_scope_vars(&self.inner);
        let all = variables.len();
        variables.retain(|v| {
            needed(v)
                || self.is_name(v)
                || self.outside.iter().any(|step| match step {
                    Step::Filter(e) => expr_has_var(e, v),
                    Step::Extend(_, e) => expr_has_var(e, v),
                    Step::OrderBy(keys) => keys.iter().any(|key| expr_has_var(order_key(key), v)),
                })
        });
        let kept = variables.len();
        (variables, kept == all)
    }

    /// The steps and the `GRAPH`, with only the `needed` variables from inside.
    fn project(
        self,
        needed: impl Fn(&Variable) -> bool,
        reduce: impl FnOnce(GraphPattern) -> GraphPattern,
    ) -> Option<GraphPattern> {
        let (kept, all) = self.kept(needed);
        if all {
            return self.moved.then(|| self.around(|p| p));
        }
        Some(self.around(|p| reduce(project(p, kept))))
    }

    /// The steps and the `GRAPH` again, with a changed pattern inside.
    fn around(self, change: impl FnOnce(GraphPattern) -> GraphPattern) -> GraphPattern {
        let mut p = G::Graph {
            name: self.name.clone(),
            inner: Box::new(change(self.inner.into_owned())),
        };
        for step in self.outside {
            let inner = Box::new(p);
            p = match step {
                Step::Filter(expr) => G::Filter { expr, inner },
                Step::Extend(variable, expression) => G::Extend {
                    inner,
                    variable: variable.clone(),
                    expression: expression.clone(),
                },
                Step::OrderBy(expression) => G::OrderBy {
                    inner,
                    expression: expression.to_vec(),
                },
            };
        }
        p
    }
}
