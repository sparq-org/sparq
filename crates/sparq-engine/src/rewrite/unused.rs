//! **(c) Unused parts.** Generated queries often compute what nothing reads. This pass leaves
//! out:
//!
//! - a `BIND`, a computed column of a subquery and an aggregate that nothing reads;
//! - an `OPTIONAL` that binds nothing else, where the number of equal solutions doesn't count:
//!   below `DISTINCT`, `ASK`, `COUNT(DISTINCT ..)`, `MIN`, `MAX`, on the right of a `MINUS`, and
//!   in a `CONSTRUCT` without blank nodes in its template;
//! - an `ORDER BY` in a subquery whose order can't be seen, as below `COUNT(*)`;
//! - a `DISTINCT` whose solutions go straight into another one with fewer columns;
//! - a projection directly below another one or below a group.
//!
//! A variable is unused if the whole query mentions it nowhere else. Equal names in separate
//! scopes count as one variable, which keeps more than needed. Calls of extension functions and
//! `SERVICE` always stay, because a caller can see them.

use super::{certain_vars, join};
use crate::algebra_walk::{all_expr, all_pattern, Visitor};
use crate::exec::{can_skip_call, is_cast, MULTIPLICITY_FN_IRI};
use oxrdf::Variable;
use rustc_hash::{FxHashMap, FxHashSet};
use spargebra::algebra::{
    AggregateExpression, AggregateFunction, Expression, Function, GraphPattern, OrderExpression,
};
use spargebra::term::{NamedNodePattern, TermPattern, TriplePattern};
use spargebra::Query;

#[cfg(test)]
mod tests;

type Mentions = FxHashMap<Variable, usize>;

/// What the operators above a pattern see of its solutions.
#[derive(Clone, Copy)]
struct Seen {
    /// Every variable of the pattern, also those that nothing mentions.
    all: bool,
    /// How often equal solutions come. If not, the pattern may return any positive number.
    number: bool,
    /// The order of the solutions.
    order: bool,
    /// Something that removes duplicates comes next, and reads this many columns. With as many
    /// columns, or if anything is computed in between, one more `DISTINCT` can save time.
    distinct_next: Option<usize>,
}

const EVERYTHING: Seen = Seen {
    all: true,
    number: true,
    order: true,
    distinct_next: None,
};
/// Whether there is a solution for the variables that are mentioned.
const EXISTENCE: Seen = Seen {
    all: false,
    number: false,
    order: false,
    distinct_next: Some(0),
};

/// The query without its unused parts, or `None` if all are used.
pub(super) fn leave_out(query: &Query) -> Option<Query> {
    let (Query::Select { pattern, .. }
    | Query::Ask { pattern, .. }
    | Query::Construct { pattern, .. }
    | Query::Describe { pattern, .. }) = query;
    if all_pattern(pattern, &mut NoCandidate { projections: 0 })
        || !all_pattern(pattern, &mut NoMultiplicity)
    {
        return None;
    }
    let mut mentions = Mentions::default();
    let seen = match query {
        Query::Select { .. } | Query::Describe { .. } => EVERYTHING,
        Query::Ask { .. } => EXISTENCE,
        Query::Construct { template, .. } => {
            let mut new_nodes = false;
            for t in template {
                variables(
                    &GraphPattern::Bgp {
                        patterns: vec![t.clone()],
                    },
                    &mut |v| add(&mut mentions, v),
                );
                new_nodes |= has_blank_node(t);
            }
            Seen {
                all: false,
                number: new_nodes,
                ..EVERYTHING
            }
        }
    };
    all_pattern(pattern, &mut Each(|v: &Variable| add(&mut mentions, v)));
    let mut pass = Pass {
        mentions,
        looks: 64,
    };
    let mut rewritten = pass.pattern(pattern, seen)?;
    // What is gone can have been the only reader of a part further left.
    for _ in 0..3 {
        match pass.pattern(&rewritten, seen) {
            Some(again) => rewritten = again,
            None => break,
        }
    }
    let mut query = query.clone();
    let (Query::Select { pattern, .. }
    | Query::Ask { pattern, .. }
    | Query::Construct { pattern, .. }
    | Query::Describe { pattern, .. }) = &mut query;
    *pattern = rewritten;
    Some(query)
}

fn add(mentions: &mut Mentions, v: &Variable) {
    match mentions.get_mut(v) {
        Some(n) => *n += 1,
        None => {
            mentions.insert(v.clone(), 1);
        }
    }
}

struct Pass {
    /// How often what is left of the query mentions each variable.
    mentions: Mentions,
    /// How many more subtrees may be searched. This keeps the time linear.
    looks: usize,
}

impl Pass {
    fn pattern(&mut self, p: &GraphPattern, seen: Seen) -> Option<GraphPattern> {
        use GraphPattern as G;
        let below = |e: Option<&Expression>| Seen {
            // If a value can differ from one equal solution to the next, their number counts.
            number: seen.number || !e.is_none_or(repeats),
            distinct_next: None,
            ..seen
        };
        let joined = below(None);
        match p {
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } | G::Service { .. } => None,
            G::Join { left, right } => self
                .pair(left, joined, right, joined)
                .map(|(left, right)| join(*left, *right)),
            G::Union { left, right } => self
                .pair(left, joined, right, joined)
                .map(|(left, right)| G::Union { left, right }),
            G::Minus { left, right } => {
                let right_seen = Seen {
                    distinct_next: None,
                    ..EXISTENCE
                };
                self.pair(left, joined, right, right_seen)
                    .map(|(left, right)| G::Minus { left, right })
            }
            // The right side also reads the bindings of the left one.
            G::Lateral { left, right } => self.boxed(left, joined).map(|left| G::Lateral {
                left,
                right: right.clone(),
            }),
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                if !seen.number && !seen.all && self.binds_nothing(left, right, expression.as_ref())
                {
                    self.forget_pattern(right);
                    if let Some(e) = expression {
                        self.forget_expr(e);
                    }
                    return Some(self.or_clone(left, seen));
                }
                let below = below(expression.as_ref());
                self.pair(left, below, right, below)
                    .map(|(left, right)| G::LeftJoin {
                        left,
                        right,
                        expression: expression.clone(),
                    })
            }
            G::Filter { expr, inner } => {
                self.boxed(inner, below(Some(expr))).map(|inner| G::Filter {
                    expr: expr.clone(),
                    inner,
                })
            }
            G::Graph { name, inner } => self.boxed(inner, joined).map(|inner| G::Graph {
                name: name.clone(),
                inner,
            }),
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                if !seen.all && self.mentions.get(variable) == Some(&1) && !calls_out(expression) {
                    self.forget(variable);
                    self.forget_expr(expression);
                    return Some(self.or_clone(inner, seen));
                }
                self.boxed(inner, below(Some(expression)))
                    .map(|inner| G::Extend {
                        inner,
                        variable: variable.clone(),
                        expression: expression.clone(),
                    })
            }
            G::OrderBy { inner, expression } => {
                let keys = || {
                    expression
                        .iter()
                        .map(|(OrderExpression::Asc(e) | OrderExpression::Desc(e))| e)
                };
                if !seen.order && !keys().any(calls_out) {
                    keys().for_each(|e| self.forget_expr(e));
                    return Some(self.or_clone(inner, seen));
                }
                let number = seen.number || !keys().all(repeats);
                self.boxed(inner, Seen { number, ..joined })
                    .map(|inner| G::OrderBy {
                        inner,
                        expression: expression.clone(),
                    })
            }
            G::Project { inner, variables } => {
                let kept = if seen.all {
                    None
                } else {
                    self.read_columns(inner, variables)
                };
                let columns = kept.as_ref().unwrap_or(variables);
                let inner_seen = Seen {
                    all: false,
                    distinct_next: seen.distinct_next.map(|n| n.min(columns.len())),
                    ..seen
                };
                let new = self.pattern(inner, inner_seen);
                let below = self.without_projection(new.as_ref().unwrap_or(inner), |read| {
                    read.extend(columns.iter().cloned())
                });
                if kept.is_none() && new.is_none() && below.is_none() {
                    return None;
                }
                Some(G::Project {
                    inner: Box::new(below.or(new).unwrap_or_else(|| (**inner).clone())),
                    variables: kept.unwrap_or_else(|| variables.clone()),
                })
            }
            G::Distinct { inner } => {
                let columns = match &**inner {
                    G::Project { variables, .. } => variables.len(),
                    _ => 0,
                };
                if !seen.number && seen.distinct_next.is_some_and(|n| n < columns) {
                    return Some(self.or_clone(inner, seen));
                }
                let set = Seen {
                    all: true,
                    number: false,
                    order: seen.order,
                    distinct_next: Some(usize::MAX),
                };
                self.boxed(inner, set).map(|inner| G::Distinct { inner })
            }
            G::Reduced { inner } => self
                .boxed(inner, Seen { all: true, ..seen })
                .map(|inner| G::Reduced { inner }),
            G::Slice {
                inner,
                start,
                length,
            } => {
                let first = Seen {
                    all: seen.all,
                    ..EVERYTHING
                };
                self.boxed(inner, first).map(|inner| G::Slice {
                    inner,
                    start: *start,
                    length: *length,
                })
            }
            G::Group {
                inner,
                variables,
                aggregates,
            } => self.group(inner, variables, aggregates, seen),
        }
    }

    fn group(
        &mut self,
        inner: &GraphPattern,
        variables: &[Variable],
        aggregates: &[(Variable, AggregateExpression)],
        seen: Seen,
    ) -> Option<GraphPattern> {
        use AggregateFunction as F;
        let read = |mentions: &Mentions, (v, a): &(Variable, AggregateExpression)| {
            seen.all
                || mentions.get(v) != Some(&1)
                || matches!(a, AggregateExpression::FunctionCall { name, expr, .. } if matches!(name, F::Custom(_)) || calls_out(expr))
        };
        let (mut kept, mut unread): (Vec<_>, Vec<_>) = aggregates
            .iter()
            .cloned()
            .partition(|a| read(&self.mentions, a));
        // Without a key and an aggregate it would not be a group any more.
        if kept.is_empty() && variables.is_empty() {
            std::mem::swap(&mut kept, &mut unread);
        }
        for (v, a) in &unread {
            self.forget(v);
            if let AggregateExpression::FunctionCall { expr, .. } = a {
                self.forget_expr(expr);
            }
        }
        let number = |a: &AggregateExpression| match a {
            AggregateExpression::CountSolutions { distinct } => !distinct,
            AggregateExpression::FunctionCall {
                name,
                distinct,
                expr,
            } => match name {
                F::Min | F::Max => !repeats(expr),
                F::Count | F::Sum | F::Avg => !distinct || !repeats(expr),
                _ => true,
            },
        };
        let number = kept.iter().any(|(_, a)| number(a));
        let counts = |a: &AggregateExpression| {
            matches!(
                a,
                AggregateExpression::CountSolutions { .. }
                    | AggregateExpression::FunctionCall { name: F::Count, .. }
            )
        };
        // Other aggregates and expressions are slower with more solutions.
        let distinct_next = kept
            .iter()
            .all(|(_, a)| {
                matches!(
                    a,
                    AggregateExpression::FunctionCall {
                        name: F::Count,
                        expr: Expression::Variable(_),
                        ..
                    }
                )
            })
            .then_some(variables.len() + kept.len());
        let all = kept
            .iter()
            .any(|(_, a)| matches!(a, AggregateExpression::CountSolutions { distinct: true }));
        // The groups come in the order of their first solutions.
        let order = seen.order && !variables.is_empty() || !kept.iter().all(|(_, a)| counts(a));
        let new = self.pattern(
            inner,
            Seen {
                all,
                number,
                order,
                distinct_next,
            },
        );
        let below = if all {
            None
        } else {
            self.without_projection(new.as_ref().unwrap_or(inner), |read| {
                read.extend(variables.iter().cloned());
                let mut reads = Each(|v: &Variable| read.extend([v.clone()]));
                for (_, a) in &kept {
                    if let AggregateExpression::FunctionCall { expr, .. } = a {
                        all_expr(expr, &mut reads);
                    }
                }
            })
        };
        if new.is_none() && below.is_none() && unread.is_empty() {
            return None;
        }
        Some(GraphPattern::Group {
            inner: Box::new(below.or(new).unwrap_or_else(|| inner.clone())),
            variables: variables.to_vec(),
            aggregates: kept,
        })
    }

    fn boxed(&mut self, p: &GraphPattern, seen: Seen) -> Option<Box<GraphPattern>> {
        self.pattern(p, seen).map(Box::new)
    }

    fn or_clone(&mut self, p: &GraphPattern, seen: Seen) -> GraphPattern {
        self.pattern(p, seen).unwrap_or_else(|| p.clone())
    }

    fn pair(
        &mut self,
        left: &GraphPattern,
        left_seen: Seen,
        right: &GraphPattern,
        right_seen: Seen,
    ) -> Option<(Box<GraphPattern>, Box<GraphPattern>)> {
        let (l, r) = (self.boxed(left, left_seen), self.boxed(right, right_seen));
        if l.is_none() && r.is_none() {
            return None;
        }
        Some((
            l.unwrap_or_else(|| Box::new(left.clone())),
            r.unwrap_or_else(|| Box::new(right.clone())),
        ))
    }

    /// What a projection reads, if the operator above it reads none of the variables it hides.
    /// `reads` adds what that operator reads.
    fn without_projection(
        &mut self,
        p: &GraphPattern,
        reads: impl FnOnce(&mut FxHashSet<Variable>),
    ) -> Option<GraphPattern> {
        let GraphPattern::Project { inner, variables } = p else {
            return None;
        };
        self.looks = self.looks.checked_sub(1)?;
        let mut hidden = FxHashSet::default();
        reads(&mut hidden);
        for v in variables {
            hidden.remove(v);
        }
        let mut reads_hidden = false;
        inner.on_in_scope_variable(|v| reads_hidden |= hidden.contains(v));
        if reads_hidden {
            return None;
        }
        variables.iter().for_each(|v| self.forget(v));
        Some((**inner).clone())
    }

    /// Whether an `OPTIONAL` gives no variable a value that something else reads.
    fn binds_nothing(
        &mut self,
        left: &GraphPattern,
        right: &GraphPattern,
        on: Option<&Expression>,
    ) -> bool {
        let Some(looks) = self.looks.checked_sub(1) else {
            return false;
        };
        self.looks = looks;
        if pattern_calls_out(right) || on.is_some_and(calls_out) {
            return false;
        }
        let mut inside = Mentions::default();
        all_pattern(right, &mut Each(|v: &Variable| add(&mut inside, v)));
        let certain = certain_vars(left).collect();
        let bound_before = |v| certain.contains(v);
        if let Some(e) = on {
            all_expr(
                e,
                &mut Each(|v: &Variable| {
                    if inside.contains_key(v) {
                        add(&mut inside, v)
                    }
                }),
            );
        }
        inside
            .iter()
            .all(|(v, n)| self.mentions[v] == *n || bound_before(v))
    }

    /// The columns of a subquery that something outside mentions, if that is a real choice.
    fn read_columns(
        &mut self,
        inner: &GraphPattern,
        columns: &[Variable],
    ) -> Option<Vec<Variable>> {
        self.looks = self.looks.checked_sub(1)?;
        let mut inside = Mentions::default();
        all_pattern(inner, &mut Each(|v: &Variable| add(&mut inside, v)));
        columns.iter().for_each(|v| add(&mut inside, v));
        let (mut read, mut unread): (Vec<_>, Vec<_>) = columns
            .iter()
            .partition(|v| self.mentions[*v] != inside[*v]);
        if read.is_empty() && !unread.is_empty() {
            read.push(unread.remove(0));
        }
        if unread.is_empty() {
            return None;
        }
        unread.into_iter().for_each(|v| self.forget(v));
        Some(read.into_iter().cloned().collect())
    }

    fn forget(&mut self, v: &Variable) {
        *self.mentions.get_mut(v).expect("a counted variable") -= 1;
    }

    fn forget_expr(&mut self, e: &Expression) {
        all_expr(e, &mut Each(|v: &Variable| self.forget(v)));
    }

    fn forget_pattern(&mut self, p: &GraphPattern) {
        all_pattern(p, &mut Each(|v: &Variable| self.forget(v)));
    }
}

/// Whether an expression has the same value on equal solutions.
fn repeats(e: &Expression) -> bool {
    all_expr(e, &mut CallsNothing { volatile: false })
}

/// Whether evaluating an expression calls code that the engine doesn't know, or could fail
/// for the whole query.
pub(super) fn calls_out(e: &Expression) -> bool {
    !all_expr(e, &mut CallsNothing { volatile: true })
}

/// The same for a pattern.
pub(super) fn pattern_calls_out(p: &GraphPattern) -> bool {
    !all_pattern(p, &mut CallsNothing { volatile: true })
}

struct CallsNothing {
    /// Functions with a new value for each call are fine.
    volatile: bool,
}

impl Visitor for CallsNothing {
    fn pattern(&mut self, p: &GraphPattern) -> bool {
        !matches!(p, GraphPattern::Service { .. })
    }
    fn expression(&mut self, e: &Expression) -> bool {
        use Function as F;
        match e {
            Expression::FunctionCall(F::Now, _) => true,
            Expression::FunctionCall(F::Rand | F::Uuid | F::StrUuid | F::BNode, _) => self.volatile,
            Expression::FunctionCall(f, args) => can_skip_call(f) || is_cast(f, args),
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

/// Stops at an operator that this pass could leave out, and at a subquery.
struct NoCandidate {
    projections: usize,
}

impl Visitor for NoCandidate {
    fn pattern(&mut self, p: &GraphPattern) -> bool {
        use GraphPattern as G;
        self.projections += usize::from(matches!(p, G::Project { .. }));
        self.projections < 2 && !matches!(p, G::LeftJoin { .. } | G::Extend { .. })
    }
}

/// `MULTIPLICITY()` counts equal solutions, so it reads the columns that nothing mentions.
struct NoMultiplicity;

impl Visitor for NoMultiplicity {
    fn expression(&mut self, e: &Expression) -> bool {
        !matches!(e, Expression::FunctionCall(Function::Custom(f), _) if f.as_str() == MULTIPLICITY_FN_IRI)
    }
}

/// Calls the function for each mention of a variable, also within `EXISTS`.
pub(super) struct Each<F>(pub(super) F);

impl<F: FnMut(&Variable)> Visitor for Each<F> {
    fn pattern(&mut self, p: &GraphPattern) -> bool {
        variables(p, &mut self.0);
        true
    }
    fn expression(&mut self, e: &Expression) -> bool {
        if let Expression::Variable(v) | Expression::Bound(v) = e {
            (self.0)(v);
        }
        true
    }
}

/// The variables that an operator itself mentions, without those of its operands.
pub(super) fn variables(p: &GraphPattern, visit: &mut impl FnMut(&Variable)) {
    use GraphPattern as G;
    match p {
        G::Bgp { .. } | G::Path { .. } | G::Values { .. } => p.on_in_scope_variable(visit),
        G::Graph { name, .. } | G::Service { name, .. } => {
            if let NamedNodePattern::Variable(v) = name {
                visit(v);
            }
        }
        G::Extend { variable, .. } => visit(variable),
        G::Project { variables, .. } => variables.iter().for_each(visit),
        G::Group {
            variables,
            aggregates,
            ..
        } => variables
            .iter()
            .chain(aggregates.iter().map(|(v, _)| v))
            .for_each(visit),
        _ => {}
    }
}

fn has_blank_node(t: &TriplePattern) -> bool {
    let term = |t: &TermPattern| match t {
        TermPattern::BlankNode(_) => true,
        TermPattern::Triple(t) => has_blank_node(t),
        _ => false,
    };
    term(&t.subject) || term(&t.object)
}
