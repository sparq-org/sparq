//! `EXISTS` as the SPARQL 1.2 draft defines it: every group inside starts with the tested
//! solution. The solution becomes a table (`VALUES`) in each group, and each `EXISTS` a
//! query of its own, so the queries that the engine gets from here contain no `EXISTS`.
//!
//! VALUES cannot hold a blank node, so the data must not have any.

use oxrdf::{Literal, NamedNode, Term, Variable};
use sparq_core::Graph;
use sparq_engine::{query_prepared, PreparedQuery};
use spargebra::algebra::{Expression, GraphPattern};
use spargebra::term::{GroundTerm, NamedNodePattern};
use spargebra::Query;

type Solution = Vec<(Variable, GroundTerm)>;

pub struct Reference<'g> {
    pub graph: &'g Graph,
    pub named: Vec<NamedNode>,
}

impl Reference<'_> {
    pub fn select(&self, query: &str) -> (Vec<Variable>, Vec<Vec<Option<Term>>>) {
        let Query::Select { pattern, .. } = spargebra::SparqlParser::new().parse_query(query).unwrap() else {
            panic!("not a SELECT: {query}")
        };
        self.rows(self.plain(&pattern, &Vec::new(), None), None)
    }

    /// The solutions of a pattern without EXISTS.
    fn rows(&self, p: GraphPattern, at: Option<&NamedNode>) -> (Vec<Variable>, Vec<Vec<Option<Term>>>) {
        let variables = in_scope(&p);
        let p = match at {
            Some(name) => GraphPattern::Graph { name: name.clone().into(), inner: Box::new(p) },
            None => p,
        };
        let pattern = GraphPattern::Project { inner: Box::new(p), variables };
        let query = Query::Select { dataset: None, pattern, base_iri: None };
        let result = query_prepared(self.graph, &PreparedQuery::from(query)).unwrap();
        (result.vars, result.rows)
    }

    fn solutions(&self, p: &GraphPattern, context: &Solution, at: Option<&NamedNode>) -> Vec<Solution> {
        let (vars, rows) = self.rows(self.plain(p, context, at), at);
        let cell = |(v, t): (&Variable, Option<Term>)| Some((v.clone(), GroundTerm::try_from(t?).unwrap()));
        rows.into_iter().map(|row| vars.iter().zip(row).filter_map(cell).collect()).collect()
    }

    /// Is `e` true for `solution`?
    fn holds(&self, e: &Expression, solution: &Solution, at: Option<&NamedNode>) -> bool {
        let expr = self.decided(e, solution, at);
        let p = GraphPattern::Filter { expr, inner: Box::new(table(vec![solution.clone()])) };
        !self.rows(p, None).1.is_empty()
    }

    /// `e` with the answer in place of each EXISTS.
    fn decided(&self, e: &Expression, solution: &Solution, at: Option<&NamedNode>) -> Expression {
        use Expression as E;
        let b = |e: &Expression| Box::new(self.decided(e, solution, at));
        match e {
            E::Exists(p) => {
                let p = self.braces(p, solution, at);
                Literal::from(!self.rows(p, at).1.is_empty()).into()
            }
            E::Not(x) => E::Not(b(x)),
            E::Or(x, y) => E::Or(b(x), b(y)),
            E::And(x, y) => E::And(b(x), b(y)),
            _ if !has_exists(e) => e.clone(),
            _ => panic!("the generator does not write {e}"),
        }
    }

    /// The pattern without any EXISTS, inside one for `context`. `at` is the graph around `p`.
    fn plain(&self, p: &GraphPattern, context: &Solution, at: Option<&NamedNode>) -> GraphPattern {
        use GraphPattern as G;
        let b = |p: &GraphPattern| Box::new(self.plain(p, context, at));
        // The table can go to each part of a group instead of the group: all of them are joined.
        let start = |p: GraphPattern| match context.is_empty() {
            true => p,
            false => G::Join { left: Box::new(table(vec![context.clone()])), right: Box::new(p) },
        };
        match p {
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => start(p.clone()),
            G::Join { left, right } => G::Join { left: b(left), right: b(right) },
            G::Union { left, right } => G::Union { left: b(left), right: b(right) },
            G::Minus { left, right } => {
                G::Minus { left: b(left), right: Box::new(self.braces(right, context, at)) }
            }
            G::LeftJoin { left, right, expression: Some(e) } if has_exists(e) => {
                let (left, right) = (self.solutions(left, context, at), self.solutions(right, context, at));
                let mut rows = Vec::new();
                for l in left {
                    let merged = right.iter().filter_map(|r| merge(&l, r));
                    let mut found: Vec<_> = merged.filter(|row| self.holds(e, row, at)).collect();
                    if found.is_empty() {
                        found.push(l);
                    }
                    rows.append(&mut found);
                }
                table_for(p, context, rows)
            }
            G::LeftJoin { left, right, expression } => {
                G::LeftJoin { left: b(left), right: b(right), expression: expression.clone() }
            }
            G::Filter { expr, inner } if has_exists(expr) => {
                let mut rows = self.solutions(inner, context, at);
                rows.retain(|row| self.holds(expr, row, at));
                table_for(p, context, rows)
            }
            G::Filter { expr, inner } => G::Filter { expr: expr.clone(), inner: b(inner) },
            G::Extend { inner, variable, expression } => {
                G::Extend { inner: b(inner), variable: variable.clone(), expression: expression.clone() }
            }
            G::Graph { name: NamedNodePattern::NamedNode(n), inner } => start(G::Graph {
                name: n.clone().into(),
                inner: Box::new(self.plain(inner, context, Some(n))),
            }),
            G::Graph { name: NamedNodePattern::Variable(v), inner } => {
                let one = |n: &NamedNode| G::Join {
                    left: Box::new(table(vec![vec![(v.clone(), n.clone().into())]])),
                    right: Box::new(G::Graph {
                        name: n.clone().into(),
                        inner: Box::new(self.plain(inner, context, Some(n))),
                    }),
                };
                let mut graphs = self.named.iter().map(one);
                let first = graphs.next().expect("a named graph");
                start(graphs.fold(first, |left, right| G::Union { left: Box::new(left), right: Box::new(right) }))
            }
            _ if is_select(p) => start(self.select_in(p, context, at)),
            _ => panic!("the generator does not write {p}"),
        }
    }

    /// `{ p }`. The braces around a sub-SELECT alone are no group.
    fn braces(&self, p: &GraphPattern, context: &Solution, at: Option<&NamedNode>) -> GraphPattern {
        if is_select(p) { self.select_in(p, context, at) } else { self.plain(p, context, at) }
    }

    /// A sub-SELECT with the table in its own groups, but not around it.
    fn select_in(&self, p: &GraphPattern, context: &Solution, at: Option<&NamedNode>) -> GraphPattern {
        use GraphPattern as G;
        let b = |p: &GraphPattern| Box::new(self.select_in(p, context, at));
        match p {
            G::Project { inner, variables } => G::Project { inner: b(inner), variables: variables.clone() },
            G::Distinct { inner } => G::Distinct { inner: b(inner) },
            G::Reduced { inner } => G::Reduced { inner: b(inner) },
            G::Slice { inner, start, length } => G::Slice { inner: b(inner), start: *start, length: *length },
            G::OrderBy { inner, expression } => G::OrderBy { inner: b(inner), expression: expression.clone() },
            G::Extend { inner, variable, expression } if matches!(**inner, G::Group { .. }) => {
                G::Extend { inner: b(inner), variable: variable.clone(), expression: expression.clone() }
            }
            G::Group { inner, variables, aggregates } => G::Group {
                inner: Box::new(self.plain(inner, context, at)),
                variables: variables.clone(),
                aggregates: aggregates.clone(),
            },
            _ => self.plain(p, context, at),
        }
    }
}

fn is_select(p: &GraphPattern) -> bool {
    use GraphPattern as G;
    matches!(p, G::Project { .. } | G::Distinct { .. } | G::Reduced { .. } | G::Slice { .. })
}

fn in_scope(p: &GraphPattern) -> Vec<Variable> {
    let mut vars = Vec::new();
    p.on_in_scope_variable(|v| {
        if !vars.contains(v) {
            vars.push(v.clone());
        }
    });
    vars
}

fn merge(l: &Solution, r: &Solution) -> Option<Solution> {
    let mut merged = l.clone();
    for (v, t) in r {
        match l.iter().find(|(w, _)| w == v) {
            Some((_, u)) if u != t => return None,
            Some(_) => {}
            None => merged.push((v.clone(), t.clone())),
        }
    }
    Some(merged)
}

fn table(rows: Vec<Solution>) -> GraphPattern {
    let mut variables: Vec<Variable> = rows.iter().flatten().map(|(v, _)| v.clone()).collect();
    variables.sort();
    variables.dedup();
    values(variables, rows)
}

/// The solutions of `p`, with a column for each variable that `p` can bind.
fn table_for(p: &GraphPattern, context: &Solution, rows: Vec<Solution>) -> GraphPattern {
    let mut variables = in_scope(p);
    variables.extend(context.iter().map(|(v, _)| v).filter(|v| !in_scope(p).contains(v)).cloned());
    values(variables, rows)
}

fn values(variables: Vec<Variable>, rows: Vec<Solution>) -> GraphPattern {
    let cells = |row: Solution| {
        variables.iter().map(|v| row.iter().find(|(w, _)| w == v).map(|(_, t)| t.clone())).collect()
    };
    let bindings = rows.into_iter().map(cells).collect();
    GraphPattern::Values { variables, bindings }
}

fn has_exists(e: &Expression) -> bool {
    e.to_string().contains("EXISTS")
}
