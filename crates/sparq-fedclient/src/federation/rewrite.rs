//! Less data for the same answer: move filters and limits to where the solutions come from, and
//! find out which variables of a part the rest of the query needs.

use super::algebra::{
    all_of, certain, exists, expressions, joined, reads, repeatable, scope, walk, with_inner, Vars,
};
use crate::select::all_true;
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
    match all_true(filters) {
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
    (filter(right.clone(), inside), all_true(stay))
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

#[cfg(test)]
mod tests {
    use super::super::algebra::tests::{pattern, query, vars};
    use super::*;

    fn want(names: &str, set: bool) -> Want {
        Want {
            vars: vars(names),
            set,
        }
    }

    #[test]
    fn what_an_operator_needs() {
        for (text, before, after) in [
            ("SELECT ?s { ?s :p ?o }", ("s x", false), ("s", false)),
            ("SELECT DISTINCT ?s ?o { ?s :p ?o }", ("s", false), ("s o", true)),
            // Nobody cares about the other variables, nor how many solutions there are.
            ("SELECT DISTINCT ?s ?o { ?s :p ?o }", ("s", true), ("s", true)),
            ("SELECT * { ?s :p ?o } ORDER BY ?o LIMIT 1", ("s", true), ("s", false)),
        ] {
            let g = query(text);
            let found = want(before.0, before.1).inside(&g);
            assert_eq!((found.vars, found.set), (vars(after.0), after.1), "{text}");
        }
        for (values, names, set) in [
            ("(COUNT(DISTINCT *) AS ?n)", "s o x", true),
            ("(COUNT(DISTINCT ?o) AS ?n)", "s o", true),
            ("(MAX(?o) AS ?n) (MIN(?x) AS ?m)", "s o x", true),
            ("(SUM(?o) AS ?n)", "s o", false),
            ("(COUNT(*) AS ?n) (MAX(?o) AS ?m)", "s o", false),
            ("(SUM(?o) AS ?n) (COUNT(DISTINCT ?x) AS ?m)", "s o x", false),
            ("(MAX(?o * RAND()) AS ?n)", "s o", false),
        ] {
            let g = query(&format!("SELECT ?s {values} {{ ?s :p ?o ; :q ?x }} GROUP BY ?s"));
            let mut groups = 0;
            walk(&g, &mut |g| {
                if matches!(g, G::Group { .. }) {
                    let found = want("s", true).inside(g);
                    assert_eq!((found.vars, found.set), (vars(names), set), "{values}");
                    groups += 1;
                }
            });
            assert_eq!(groups, 1);
        }
    }

    #[test]
    fn only_what_is_needed() {
        for (text, needed, set, after) in [
            ("SELECT ?s ?o { ?s :p ?o }", "s", false, "SELECT ?s { ?s :p ?o }"),
            ("SELECT ?s ?o { ?s :p ?o }", "s", true, "SELECT DISTINCT ?s { ?s :p ?o }"),
            // The number of solutions would change.
            (
                "SELECT DISTINCT ?s ?o { ?s :p ?o }",
                "s",
                false,
                "SELECT DISTINCT ?s ?o { ?s :p ?o }",
            ),
            (
                "SELECT DISTINCT ?s ?o { ?s :p ?o }",
                "s",
                true,
                "SELECT DISTINCT ?s { { SELECT DISTINCT ?s ?o { ?s :p ?o } } }",
            ),
        ] {
            assert_eq!(want(needed, set).of(&query(text)), query(after), "{text}");
        }
    }

    fn moved(text: &str) -> Option<G> {
        match pattern(text) {
            G::Filter { expr, inner } => filter_inside(&expr, &inner),
            g => panic!("{g}"),
        }
    }

    #[test]
    fn filters_go_to_where_they_can_be_tested() {
        for (before, after) in [
            (
                "GRAPH :g { ?s :p ?o OPTIONAL { ?s :q ?x } } FILTER(?s = :a)",
                "GRAPH :g { ?s :p ?o OPTIONAL { ?s :q ?x } FILTER(?s = :a) }",
            ),
            (
                "GRAPH ?g { ?s :p ?o OPTIONAL { ?s :q ?x } } FILTER(?s = :a)",
                "GRAPH ?g { ?s :p ?o OPTIONAL { ?s :q ?x } FILTER(?s = :a) }",
            ),
            (
                "{ SELECT ?s { ?s :p ?o } } FILTER(?s = :a)",
                "{ SELECT ?s { ?s :p ?o FILTER(?s = :a) } }",
            ),
            (
                "{ SELECT ?s { ?s :p ?o } } FILTER(?x = :a)",
                "{ SELECT ?s { ?s :p ?o FILTER(?x = :a) } }",
            ),
        ] {
            assert_eq!(moved(before), Some(pattern(after)), "{before}");
        }
        for text in [
            // One request can read the pattern in all graphs with the filter.
            "GRAPH ?g { ?s :p ?o } FILTER(?s = :a)",
            // The variable has no value inside.
            "GRAPH ?g { ?s :p ?o OPTIONAL { ?s :q ?x } } FILTER(?g = :a)",
            // That is another `?o`.
            "{ SELECT ?s { ?s :p ?o } } FILTER(?o = :a)",
            "?s :p ?o OPTIONAL { ?s :q ?x } FILTER(?x = :a)",
            "?s :p ?o OPTIONAL { ?s :q ?x } FILTER(RAND() < 1)",
        ] {
            assert_eq!(moved(text), None, "{text}");
        }
    }

    #[test]
    fn limits_go_to_where_the_solutions_come_from() {
        for (before, after) in [
            (
                "GRAPH ?g { ?s :p ?o OPTIONAL { ?s :q ?x } }",
                "GRAPH ?g { SELECT ?s ?o ?x { ?s :p ?o OPTIONAL { ?s :q ?x } } LIMIT 3 }",
            ),
            (
                "{ SELECT * { ?s :p ?o BIND(1 AS ?x) } ORDER BY ?s }",
                "{ SELECT * { { SELECT ?s ?o { ?s :p ?o } ORDER BY ?s LIMIT 3 } BIND(1 AS ?x) } \
                 ORDER BY ?s }",
            ),
            (
                "{ SELECT * { ?s :p ?o OPTIONAL { ?s :q ?x } } ORDER BY ?s }",
                "{ SELECT * { { SELECT ?s ?o { ?s :p ?o } ORDER BY ?s LIMIT 3 } \
                 OPTIONAL { ?s :q ?x } } ORDER BY ?s }",
            ),
            (
                "{ SELECT * { { ?s :p ?o } UNION { ?s :q ?o } } ORDER BY ?s }",
                "{ SELECT * { { SELECT ?s ?o { ?s :p ?o } ORDER BY ?s LIMIT 3 } UNION \
                 { SELECT ?s ?o { ?s :q ?o } ORDER BY ?s LIMIT 3 } } ORDER BY ?s }",
            ),
        ] {
            assert_eq!(limited(&pattern(before), 3), pattern(after), "{before}");
        }
        for text in [
            // One request has all graphs, and the limit is for all of them.
            "GRAPH ?g { ?s :p ?o }",
            // Some of the first solutions may not agree with the name of the graph.
            "GRAPH ?g { ?s :p ?g OPTIONAL { ?s :q ?x } }",
            // The order depends on the other part, or on chance.
            "{ SELECT * { ?s :p ?o BIND(STR(?o) AS ?x) } ORDER BY ?x }",
            "{ SELECT * { ?s :p ?o OPTIONAL { ?s :q ?x } } ORDER BY ?s ?x }",
            "{ SELECT * { { ?s :p ?o } UNION { ?s :q ?o } } ORDER BY RAND() }",
        ] {
            let g = pattern(text);
            assert_eq!(limited(&g, 3), g, "{text}");
        }
    }
}
