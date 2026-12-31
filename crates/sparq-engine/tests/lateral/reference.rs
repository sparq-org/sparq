//! `LATERAL` by its definition, for comparison: write the terms of each left solution into
//! the right side, evaluate that as a query of its own, and merge. The queries that the
//! engine gets from here contain no `LATERAL`.
//!
//! VALUES cannot hold a blank node, so the data must not have any.

use oxrdf::{NamedNode, Term, Variable};
use sparq_core::Graph;
use sparq_engine::{query_prepared, PreparedQuery};
use spargebra::algebra::{AggregateExpression, Expression, GraphPattern, OrderExpression};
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
        self.rows(self.plain(&pattern, None), None)
    }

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

    fn solutions(&self, p: &GraphPattern, at: Option<&NamedNode>) -> Vec<Solution> {
        let (vars, rows) = self.rows(self.plain(p, at), at);
        let cell = |(v, t): (&Variable, Option<Term>)| Some((v.clone(), GroundTerm::try_from(t?).unwrap()));
        rows.into_iter().map(|row| vars.iter().zip(row).filter_map(cell).collect()).collect()
    }

    /// Replace every LATERAL by a table of its solutions. `at` is the graph around `p`.
    fn plain(&self, p: &GraphPattern, at: Option<&NamedNode>) -> GraphPattern {
        use GraphPattern as G;
        let b = |p: &GraphPattern| Box::new(self.plain(p, at));
        match p {
            G::Lateral { left, right } => {
                let variables = in_scope(p);
                let mut bindings = Vec::new();
                for solution in self.solutions(left, at) {
                    for mut found in self.solutions(&inject(right, &solution), at) {
                        let same = |(v, t)| found.iter().all(|(w, u)| w != v || u == t);
                        if solution.iter().map(|(v, t)| (v, t)).all(same) {
                            found.extend(solution.iter().cloned());
                            let value = |v| found.iter().find(|(w, _)| w == v).map(|(_, t)| t.clone());
                            bindings.push(variables.iter().map(value).collect());
                        }
                    }
                }
                G::Values { variables, bindings }
            }
            G::Graph { name: NamedNodePattern::NamedNode(n), inner } => {
                G::Graph { name: n.clone().into(), inner: Box::new(self.plain(inner, Some(n))) }
            }
            G::Graph { name: NamedNodePattern::Variable(v), inner } => {
                let one = |n: &NamedNode| G::Join {
                    left: Box::new(values(vec![(v.clone(), n.clone().into())])),
                    right: Box::new(G::Graph {
                        name: n.clone().into(),
                        inner: Box::new(self.plain(inner, Some(n))),
                    }),
                };
                let mut graphs = self.named.iter().map(one);
                let first = graphs.next().expect("a named graph");
                graphs.fold(first, |left, right| G::Union { left: Box::new(left), right: Box::new(right) })
            }
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } | G::Service { .. } => p.clone(),
            G::Join { left, right } => G::Join { left: b(left), right: b(right) },
            G::Union { left, right } => G::Union { left: b(left), right: b(right) },
            G::Minus { left, right } => G::Minus { left: b(left), right: b(right) },
            G::LeftJoin { left, right, expression } => {
                G::LeftJoin { left: b(left), right: b(right), expression: expression.clone() }
            }
            G::Filter { expr, inner } => G::Filter { expr: expr.clone(), inner: b(inner) },
            G::Extend { inner, variable, expression } => G::Extend {
                inner: b(inner),
                variable: variable.clone(),
                expression: expression.clone(),
            },
            G::OrderBy { inner, expression } => {
                G::OrderBy { inner: b(inner), expression: expression.clone() }
            }
            G::Project { inner, variables } => {
                G::Project { inner: b(inner), variables: variables.clone() }
            }
            G::Distinct { inner } => G::Distinct { inner: b(inner) },
            G::Reduced { inner } => G::Reduced { inner: b(inner) },
            G::Slice { inner, start, length } => {
                G::Slice { inner: b(inner), start: *start, length: *length }
            }
            G::Group { inner, variables, aggregates } => G::Group {
                inner: b(inner),
                variables: variables.clone(),
                aggregates: aggregates.clone(),
            },
        }
    }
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

fn values(solution: Solution) -> GraphPattern {
    let (variables, terms): (Vec<_>, Vec<_>) = solution.into_iter().map(|(v, t)| (v, Some(t))).unzip();
    GraphPattern::Values { variables, bindings: vec![terms] }
}

/// Join each part of `p` that reads the graph with the values of the variables in it, and
/// write the values into the expressions.
fn inject(p: &GraphPattern, solution: &Solution) -> GraphPattern {
    use GraphPattern as G;
    let b = |p: &GraphPattern| Box::new(inject(p, solution));
    let e = |e: &Expression| expression(e, solution);
    let only = |vars: &[Variable]| -> Solution {
        solution.iter().filter(|(v, _)| vars.contains(v)).cloned().collect()
    };
    let joined = |vars: &[Variable], p: GraphPattern| {
        G::Join { left: Box::new(values(only(vars))), right: Box::new(p) }
    };
    match p {
        // The pattern stays, because a LATERAL around `p` can add values to it later.
        G::Bgp { patterns } if patterns.is_empty() => {
            G::Join { left: Box::new(values(solution.clone())), right: Box::new(p.clone()) }
        }
        G::Bgp { .. } | G::Path { .. } => joined(&in_scope(p), p.clone()),
        G::Graph { name, inner } => {
            let p = G::Graph { name: name.clone(), inner: b(inner) };
            match name {
                NamedNodePattern::Variable(v) => joined(std::slice::from_ref(v), p),
                NamedNodePattern::NamedNode(_) => p,
            }
        }
        G::Values { .. } => p.clone(),
        G::Service { .. } => panic!("the reference has no remote endpoints"),
        G::Join { left, right } => G::Join { left: b(left), right: b(right) },
        G::Union { left, right } => G::Union { left: b(left), right: b(right) },
        G::Minus { left, right } => G::Minus { left: b(left), right: b(right) },
        G::Lateral { left, right } => G::Lateral { left: b(left), right: b(right) },
        G::LeftJoin { left, right, expression } => {
            G::LeftJoin { left: b(left), right: b(right), expression: expression.as_ref().map(e) }
        }
        G::Filter { expr, inner } => G::Filter { expr: e(expr), inner: b(inner) },
        G::Extend { inner, variable, expression } => {
            G::Extend { inner: b(inner), variable: variable.clone(), expression: e(expression) }
        }
        G::OrderBy { inner, expression } => {
            let key = |o: &OrderExpression| match o {
                OrderExpression::Asc(x) => OrderExpression::Asc(e(x)),
                OrderExpression::Desc(x) => OrderExpression::Desc(e(x)),
            };
            G::OrderBy { inner: b(inner), expression: expression.iter().map(key).collect() }
        }
        // Other variables inside have the same name by chance.
        G::Project { inner, variables } => {
            G::Project { inner: Box::new(inject(inner, &only(variables))), variables: variables.clone() }
        }
        G::Group { inner, variables, aggregates } => {
            let visible = only(variables);
            let aggregate = |a: &AggregateExpression| match a {
                AggregateExpression::CountSolutions { .. } => a.clone(),
                AggregateExpression::FunctionCall { name, expr, distinct } => {
                    AggregateExpression::FunctionCall {
                        name: name.clone(),
                        expr: expression(expr, &visible),
                        distinct: *distinct,
                    }
                }
            };
            G::Group {
                inner: Box::new(inject(inner, &visible)),
                variables: variables.clone(),
                aggregates: aggregates.iter().map(|(v, a)| (v.clone(), aggregate(a))).collect(),
            }
        }
        G::Distinct { inner } => G::Distinct { inner: b(inner) },
        G::Reduced { inner } => G::Reduced { inner: b(inner) },
        G::Slice { inner, start, length } => {
            G::Slice { inner: b(inner), start: *start, length: *length }
        }
    }
}

fn expression(e: &Expression, solution: &Solution) -> Expression {
    use Expression as E;
    let b = |e: &Expression| Box::new(expression(e, solution));
    let value = |v: &Variable| solution.iter().find(|(w, _)| w == v).map(|(_, t)| t);
    match e {
        E::Variable(v) => match value(v) {
            Some(GroundTerm::NamedNode(n)) => n.clone().into(),
            Some(GroundTerm::Literal(l)) => l.clone().into(),
            _ => e.clone(),
        },
        E::Bound(v) if value(v).is_some() => oxrdf::Literal::from(true).into(),
        E::NamedNode(_) | E::Literal(_) | E::Bound(_) => e.clone(),
        E::Not(x) => E::Not(b(x)),
        E::Or(x, y) => E::Or(b(x), b(y)),
        E::And(x, y) => E::And(b(x), b(y)),
        E::Equal(x, y) => E::Equal(b(x), b(y)),
        E::SameTerm(x, y) => E::SameTerm(b(x), b(y)),
        E::Less(x, y) => E::Less(b(x), b(y)),
        E::Add(x, y) => E::Add(b(x), b(y)),
        E::In(x, list) => E::In(b(x), list.iter().map(|y| expression(y, solution)).collect()),
        E::FunctionCall(f, args) => {
            E::FunctionCall(f.clone(), args.iter().map(|x| expression(x, solution)).collect())
        }
        E::Exists(p) => E::Exists(Box::new(inject(p, solution))),
        _ => panic!("the generator does not write {e}"),
    }
}
