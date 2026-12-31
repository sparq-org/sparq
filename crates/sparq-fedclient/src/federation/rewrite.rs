//! Less data for the same answer: move filters and limits to where the solutions come from, and
//! find out which variables of a part the rest of the query needs.

use super::algebra::{
    all_of, certain, exists, expressions, joined, reads, repeatable, scope, walk, with_inner, Vars,
};
use oxrdf::Variable;
use spargebra::algebra::{
    AggregateExpression, AggregateFunction as Function, Expression as E, GraphPattern as G,
    OrderExpression,
};
use spargebra::term::NamedNodePattern;

/// What the rest of the query needs of the solutions of a part.
#[derive(Clone)]
pub(super) struct Want {
    pub vars: Vars,
    /// Whether it doesn't matter how often a solution occurs.
    pub set: bool,
}

impl Want {
    pub fn all(g: &G) -> Want {
        Want {
            vars: scope(g).into_iter().collect(),
            set: false,
        }
    }

    pub fn and(&self, more: impl IntoIterator<Item = Variable>) -> Want {
        let mut want = self.clone();
        want.vars.extend(more);
        want
    }

    /// What the operator `outer` needs of its only operand.
    pub fn inside(&self, outer: &G) -> Want {
        let expressions = expressions(outer);
        let mut want = self.and(expressions.iter().flat_map(|e| mentions(e)));
        want.set &= expressions.iter().all(|e| repeatable(e));
        match outer {
            G::Project { variables, .. } => want.vars.retain(|v| variables.contains(v)),
            G::Distinct { .. } | G::Reduced { .. } if !self.set => {
                want = Want::all(outer);
                want.set = true;
            }
            G::Slice { .. } => want.set = false,
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                want.vars = variables.iter().cloned().collect();
                want.set = true;
                for (_, a) in aggregates {
                    match a {
                        AggregateExpression::CountSolutions { distinct } => {
                            want.set &= distinct;
                            if *distinct {
                                want.vars.extend(scope(inner));
                            }
                        }
                        AggregateExpression::FunctionCall {
                            name,
                            expr,
                            distinct,
                        } => {
                            let once = matches!(name, Function::Min | Function::Max);
                            want.set &= (*distinct || once) && repeatable(expr);
                            want.vars.extend(mentions(expr));
                        }
                    }
                }
            }
            _ => {}
        }
        want
    }

    /// `g` without the variables that nobody needs. It keeps one, so that its solutions can
    /// still be counted.
    pub fn of(&self, g: &G) -> G {
        let (inner, all) = match g {
            G::Slice { .. } | G::OrderBy { .. } | G::Values { .. } => return g.clone(),
            G::Distinct { .. } | G::Reduced { .. } if !self.set => return g.clone(),
            G::Project { inner, variables } => (&**inner, variables.clone()),
            g => (g, scope(g)),
        };
        let mut variables = all.clone();
        variables.retain(|v| self.vars.contains(v));
        if variables.is_empty() {
            variables.extend(all.first().cloned());
        }
        if variables.is_empty() || variables.len() == scope(inner).len() {
            return g.clone();
        }
        let narrow = G::Project {
            inner: Box::new(inner.clone()),
            variables,
        };
        if self.set {
            let inner = Box::new(narrow);
            return G::Distinct { inner };
        }
        narrow
    }
}

/// All variables in the expression, also those in the patterns of an EXISTS.
pub(super) fn mentions(e: &E) -> Vars {
    let mut vars = reads(e);
    for g in exists(e) {
        walk(g, &mut |g| {
            vars.extend(scope(g));
            vars.extend(expressions(g).into_iter().flat_map(reads));
        });
    }
    vars
}

pub(super) fn conjuncts(e: &E) -> Vec<E> {
    match e {
        E::And(a, b) => [conjuncts(a), conjuncts(b)].concat(),
        e => vec![e.clone()],
    }
}

/// `g` with these filters around it.
pub(super) fn filter(g: G, filters: Vec<E>) -> G {
    let all = filters.into_iter().reduce(|a, b| E::And(Box::new(a), Box::new(b)));
    match all {
        Some(expr) => G::Filter {
            expr,
            inner: Box::new(g),
        },
        None => g,
    }
}

/// Whether the filter gives the same for a solution of `part` as after the join with `others`.
fn fits<'a>(e: &E, part: &G, others: impl IntoIterator<Item = &'a G>) -> bool {
    let elsewhere: Vars = others.into_iter().flat_map(scope).collect();
    let (vars, bound) = (reads(e), certain(part, false));
    let here = scope(part);
    movable(e)
        && vars.iter().any(|v| here.contains(v))
        && vars.iter().all(|v| bound.contains(v) || !elsewhere.contains(v))
}

/// Whether the condition can be tested earlier, or more than once.
pub(super) fn movable(e: &E) -> bool {
    repeatable(e) && exists(e).is_empty()
}

/// `Filter(inner)` with each condition as deep inside as one step takes it, if any can move.
pub(super) fn filter_inside(expr: &E, mut inner: &G) -> Option<G> {
    let mut filters = conjuncts(expr);
    while let G::Filter { expr, inner: next } = inner {
        filters.extend(conjuncts(expr));
        inner = next;
    }
    let all = filters.len();
    let (inner, stay) = sink(inner, filters);
    (stay.len() < all).then(|| filter(inner, stay))
}

/// Whether `g` is a basic graph pattern that one request reads in all graphs. With anything else
/// in the GRAPH, there would be a request for each graph.
fn in_all_graphs(g: &G) -> bool {
    let G::Graph { name, inner } = g else {
        return false;
    };
    matches!((name, &**inner), (NamedNodePattern::Variable(_), G::Bgp { .. }))
}

/// Move the filters around `g` one level into it. Returns the new `g` and the filters that have
/// to stay outside.
fn sink(g: &G, filters: Vec<E>) -> (G, Vec<E>) {
    let around = |g: &G, filters| Box::new(filter(g.clone(), filters));
    match g {
        g if in_all_graphs(g) => (g.clone(), filters),
        G::Join { .. } => {
            let parts = joined(g);
            let mut inside: Vec<Vec<E>> = vec![Vec::new(); parts.len()];
            let mut stay = Vec::new();
            for e in filters {
                let others = |i| parts.iter().enumerate().filter(move |(j, _)| *j != i);
                let fits = |i: &usize| fits(&e, parts[*i], others(*i).map(|(_, g)| *g));
                let into: Vec<usize> = (0..parts.len()).filter(fits).collect();
                if into.is_empty() {
                    stay.push(e.clone());
                }
                into.into_iter().for_each(|i| inside[i].push(e.clone()));
            }
            let parts = parts.iter().zip(inside).map(|(g, filters)| *around(g, filters));
            let join = |left, right| G::Join {
                left: Box::new(left),
                right: Box::new(right),
            };
            (parts.reduce(join).unwrap_or_default(), stay)
        }
        G::Union { left, right } => {
            let (inside, stay): (Vec<E>, _) = filters.into_iter().partition(movable);
            let left = around(left, inside.clone());
            let right = around(right, inside);
            (G::Union { left, right }, stay)
        }
        G::LeftJoin {
            left,
            right,
            expression,
        } => {
            let (inside, stay) = filters.into_iter().partition(|e| fits(e, left, [&**right]));
            let left = around(left, inside);
            let (right, expression) = (right.clone(), expression.clone());
            let g = G::LeftJoin {
                left,
                right,
                expression,
            };
            (g, stay)
        }
        G::Minus { left, right } => {
            let (inside, stay) = filters.into_iter().partition(|e| fits(e, left, []));
            let left = around(left, inside);
            let right = right.clone();
            (G::Minus { left, right }, stay)
        }
        G::Extend { inner, .. }
        | G::Graph { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::OrderBy { inner, .. }
        | G::Group { inner, .. } => {
            let same = |e: &E| {
                let vars = reads(e);
                movable(e)
                    && match g {
                        G::Extend { variable, .. } => !vars.contains(variable),
                        // In the GRAPH, its variable has no value.
                        G::Graph { name, .. } => {
                            !vars.iter().any(|v| *name == NamedNodePattern::from(v.clone()))
                        }
                        G::Project { variables, .. } => {
                            let hidden = scope(inner);
                            vars.iter().all(|v| variables.contains(v) || !hidden.contains(v))
                        }
                        G::Group { variables, .. } => {
                            !vars.is_empty() && vars.iter().all(|v| variables.contains(v))
                        }
                        _ => true,
                    }
            };
            let (inside, stay) = filters.into_iter().partition(same);
            (with_inner(g, *around(inner, inside)), stay)
        }
        g => (g.clone(), filters),
    }
}

/// The right side of an OPTIONAL with the filters that read nothing else, and the other filters.
pub(super) fn sink_right(left: &G, right: &G, e: Option<&E>) -> (G, Option<E>) {
    let filters = e.map(conjuncts).unwrap_or_default();
    let (inside, stay): (Vec<E>, Vec<E>) =
        filters.into_iter().partition(|e| fits(e, right, [left]));
    let stay = stay.into_iter().reduce(|a, b| E::And(Box::new(a), Box::new(b)));
    (filter(right.clone(), inside), stay)
}

/// `g` for a query that reads only its first `n` solutions. Its parts have limits where that
/// can't leave fewer of them.
pub(super) fn limited(g: &G, n: usize) -> G {
    let first = |g: &G| Box::new(first(g, None, n));
    match g {
        g if in_all_graphs(g) => g.clone(),
        G::Project { inner, .. } => with_inner(g, limited(inner, n)),
        // Not all solutions agree with the name of their graph.
        G::Graph {
            name: NamedNodePattern::Variable(name),
            inner,
        } if scope(inner).contains(name) => g.clone(),
        G::Extend { inner, .. } | G::Graph { inner, .. } => with_inner(g, *first(inner)),
        G::OrderBy { inner, expression } => with_inner(g, sorted(inner, expression, n)),
        G::Union { left, right } => G::Union {
            left: first(left),
            right: first(right),
        },
        // Each solution on the left gives one or more.
        G::LeftJoin {
            left,
            right,
            expression,
        } => G::LeftJoin {
            left: first(left),
            right: right.clone(),
            expression: expression.clone(),
        },
        G::Distinct { inner } | G::Reduced { inner } => {
            let (mut parts, mut shown) = (inner, scope(inner));
            while let G::Project { inner, variables } = &**parts {
                shown.retain(|v| variables.contains(v));
                parts = inner;
            }
            let G::Union { left, right } = &**parts else {
                return g.clone();
            };
            let first = |g: &G| {
                let inner = Box::new(G::Project {
                    inner: Box::new(g.clone()),
                    variables: shown.clone(),
                });
                first(&G::Distinct { inner })
            };
            let union = G::Union {
                left: first(left),
                right: first(right),
            };
            with_inner(g, union)
        }
        g => g.clone(),
    }
}

/// The same for the first solutions in the order of `keys`.
fn sorted(g: &G, keys: &[OrderExpression], n: usize) -> G {
    let read = || keys.iter().map(|(OrderExpression::Asc(e) | OrderExpression::Desc(e))| e);
    let first = |g: &G| Box::new(first(g, Some(keys), n));
    match g {
        _ if !read().all(movable) => g.clone(),
        G::Extend {
            inner, variable, ..
        } if !read().any(|e| reads(e).contains(variable)) => with_inner(g, *first(inner)),
        G::Union { left, right } => G::Union {
            left: first(left),
            right: first(right),
        },
        G::LeftJoin {
            left,
            right,
            expression,
        } if read().all(|e| fits(e, left, [&**right])) => G::LeftJoin {
            left: first(left),
            right: right.clone(),
            expression: expression.clone(),
        },
        g => g.clone(),
    }
}

/// The first `n` solutions of `g` in the order of `keys`.
fn first(g: &G, keys: Option<&[OrderExpression]>, n: usize) -> G {
    let inner = match keys {
        Some(keys) => G::OrderBy {
            inner: Box::new(g.clone()),
            expression: keys.to_vec(),
        },
        None => g.clone(),
    };
    let inner = match inner {
        G::Distinct { .. } => inner,
        inner => all_of(inner),
    };
    G::Slice {
        inner: Box::new(inner),
        start: 0,
        length: Some(n),
    }
}
