//! `SERVICE` next to the rest of a query: the blank nodes of an answer, the place of a pushed
//! `VALUES` block, and the values that `EXISTS` puts into its pattern.

use super::*;
use spargebra::algebra::{AggregateExpression, Function, OrderExpression};
use sparq_engine_service::service::{pushable_term, remote_request_cap};
use std::sync::Arc;

/// The local names of the blank nodes of one results document. A label means nothing outside its
/// document, so it must not meet the same label in the local data or in another answer.
#[derive(Default)]
pub(super) struct RemoteNodes(FxHashMap<oxrdf::BlankNode, oxrdf::BlankNode>);

impl RemoteNodes {
    pub(super) fn rename(&mut self, row: &mut [Option<Term>]) {
        row.iter_mut()
            .flatten()
            .for_each(|term| self.rename_in(term));
    }

    fn rename_in(&mut self, term: &mut Term) {
        match term {
            Term::BlankNode(node) => self.rename_node(node),
            Term::Triple(triple) => {
                if let oxrdf::NamedOrBlankNode::BlankNode(node) = &mut triple.subject {
                    self.rename_node(node);
                }
                self.rename_in(&mut triple.object);
            }
            Term::NamedNode(_) | Term::Literal(_) => {}
        }
    }

    fn rename_node(&mut self, node: &mut oxrdf::BlankNode) {
        *node = self.0.entry(node.clone()).or_default().clone();
    }
}

/// Orders the operands of a join so that a `SERVICE ?endpoint` comes after what binds its
/// endpoint. `None` if they already are, or if nothing here binds it.
pub(super) fn endpoints_first(p: &GraphPattern) -> Option<GraphPattern> {
    fn operands<'a>(p: &'a GraphPattern, out: &mut Vec<&'a GraphPattern>) {
        match p {
            GraphPattern::Join { left, right } => {
                operands(left, out);
                operands(right, out);
            }
            _ => out.push(p),
        }
    }
    let binds = |p: &GraphPattern, var: &Variable| {
        let mut found = false;
        p.on_in_scope_variable(|v| found |= v == var);
        found
    };
    let mut waiting = Vec::new();
    operands(p, &mut waiting);
    let dynamic = |p: &&GraphPattern| {
        matches!(
            p,
            GraphPattern::Service {
                name: NamedNodePattern::Variable(_),
                ..
            }
        )
    };
    if !waiting.iter().any(dynamic) {
        return None;
    }
    let mut ordered: Vec<&GraphPattern> = Vec::new();
    let mut moved = false;
    while !waiting.is_empty() {
        let next = waiting.iter().position(|p| match p {
            GraphPattern::Service {
                name: NamedNodePattern::Variable(var),
                ..
            } => ordered.iter().any(|p| binds(p, var)),
            _ => true,
        })?;
        moved |= next > 0;
        ordered.push(waiting.remove(next));
    }
    moved.then(|| {
        let join = |left, right: &GraphPattern| GraphPattern::Join {
            left: Box::new(left),
            right: Box::new(right.clone()),
        };
        ordered[1..]
            .iter()
            .fold(ordered[0].clone(), |left, right| join(left, right))
    })
}

/// Whether a `VALUES` block for `keys` can stand at the start of the group `p` and only join
/// with its solutions. It must not bind a variable before `p` tests, assigns or matches it.
pub(super) fn takes_values(p: &GraphPattern, keys: &[Variable]) -> bool {
    let certain = |p| {
        let mut certain = FxHashSet::default();
        certain_vars(p, &mut certain);
        keys.iter().all(|key| certain.contains(key))
    };
    match p {
        GraphPattern::Join { left, right } => takes_values(left, keys) && takes_values(right, keys),
        GraphPattern::LeftJoin { left: inner, .. }
        | GraphPattern::Minus { left: inner, .. }
        | GraphPattern::Filter { inner, .. }
        | GraphPattern::Extend { inner, .. } => certain(inner) && takes_values(inner, keys),
        GraphPattern::Lateral { .. } => false,
        // One element of the group, or a triples block.
        _ => true,
    }
}

/// `SERVICE` inside `EXISTS`, which puts the values of the solution that it tests into its pattern
/// (SPARQL 1.1, section 18.6). The endpoint gets them too. `None` if the pattern reads none.
pub(super) fn eval_service_in_exists(
    graph: &Graph,
    local: &mut LocalVocab,
    name: &NamedNodePattern,
    inner: &GraphPattern,
    silent: bool,
) -> Result<Option<Bindings>, String> {
    let mut service = GraphPattern::Service {
        name: name.clone(),
        inner: Box::new(inner.clone()),
        silent,
    };
    // A limit on endpoints counts them before the first request, which `EXISTS` can't: it comes
    // here once for every solution. So `?endpoint` stays an error there.
    if matches!(name, NamedNodePattern::Variable(_)) && remote_request_cap().is_some() {
        return Ok(None);
    }
    let outer: FxHashMap<_, _> = local
        .correlation
        .iter()
        .filter(|(var, _)| antijoin::pattern_has_var(&service, var))
        .map(|(var, term)| (var.clone(), term.clone()))
        .collect();
    if outer.is_empty() {
        return Ok(None);
    }
    Substitution(&outer).pattern(&mut service);
    let GraphPattern::Service { name, inner, .. } = &service else {
        unreachable!()
    };
    if matches!(name, NamedNodePattern::Variable(v) if outer.contains_key(v)) {
        // Not an IRI, so there is no endpoint: a failure if SILENT, otherwise no solution.
        let rows = if silent { vec![Row::new()] } else { Vec::new() };
        return Ok(Some(Bindings::unsorted(Vec::new(), rows)));
    }
    let mut b = eval_service(graph, local, name, inner, silent)?;
    let outer: Vec<_> = b
        .vars
        .iter()
        .enumerate()
        .filter_map(|(column, var)| outer.get(var).map(|term| (column, term, graph.id_of(term))))
        .collect();
    b.rows.retain(|row| {
        outer.iter().all(|(column, term, id)| {
            exists_domain::compatible_cell(local, row[*column], term, *id)
        })
    });
    Ok(Some(b))
}

/// Replaces variables of a pattern by the terms that they have outside it.
struct Substitution<'a>(&'a FxHashMap<Variable, Arc<Term>>);

impl Substitution<'_> {
    fn pattern(&self, p: &mut GraphPattern) {
        use GraphPattern as G;
        match p {
            G::Bgp { .. } | G::Path { .. } => {
                let variables = in_scope_vars(p);
                self.restrict(p, variables);
            }
            G::Graph { name, inner } => {
                self.pattern(inner);
                if let NamedNodePattern::Variable(v) = name {
                    let variables = vec![v.clone()];
                    self.restrict(p, variables);
                }
            }
            G::Service { name, inner, .. } => {
                if let NamedNodePattern::Variable(v) = name {
                    if let Some(Term::NamedNode(n)) = self.0.get(v).map(|term| &**term) {
                        *name = n.clone().into();
                    }
                }
                self.pattern(inner);
            }
            G::Join { left, right }
            | G::Union { left, right }
            | G::Minus { left, right }
            | G::Lateral { left, right } => {
                self.pattern(left);
                self.pattern(right);
            }
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                self.pattern(left);
                self.pattern(right);
                expression.iter_mut().for_each(|e| self.expression(e));
            }
            G::Filter { expr: e, inner }
            | G::Extend {
                inner,
                expression: e,
                ..
            } => {
                self.pattern(inner);
                self.expression(e);
            }
            G::OrderBy { inner, expression } => {
                self.pattern(inner);
                for OrderExpression::Asc(e) | OrderExpression::Desc(e) in expression {
                    self.expression(e);
                }
            }
            G::Group {
                inner, aggregates, ..
            } => {
                self.pattern(inner);
                for (_, aggregate) in aggregates {
                    if let AggregateExpression::FunctionCall { expr, .. } = aggregate {
                        self.expression(expr);
                    }
                }
            }
            G::Project { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Slice { inner, .. } => {
                self.pattern(inner);
            }
            G::Values { .. } => {}
        }
    }

    /// Joins `p` with the values of its variables, which keeps them bound (`MINUS` compares them).
    /// The endpoint has none of our blank nodes, so nothing there matches one. A term that cannot
    /// be sent is compared here, once the answer is in.
    fn restrict(&self, p: &mut GraphPattern, mut variables: Vec<Variable>) {
        variables.retain(|v| {
            self.0
                .get(v)
                .is_some_and(|term| term.is_blank_node() || pushable_term(term))
        });
        if variables.is_empty() {
            return;
        }
        let row: Option<Vec<_>> = variables
            .iter()
            .map(|v| match &*self.0[v] {
                Term::NamedNode(n) => Some(Some(n.clone().into())),
                Term::Literal(l) => Some(Some(l.clone().into())),
                Term::BlankNode(_) | Term::Triple(_) => None,
            })
            .collect();
        let values = GraphPattern::Values {
            variables,
            bindings: row.into_iter().collect(),
        };
        *p = GraphPattern::Join {
            left: Box::new(values),
            right: Box::new(std::mem::take(p)),
        };
    }

    fn expression(&self, e: &mut Expression) {
        use Expression as E;
        match e {
            E::NamedNode(_) | E::Literal(_) => {}
            E::Bound(var) => {
                if self.0.contains_key(var) {
                    *e = E::Literal(true.into());
                }
            }
            E::Variable(var) => match self.0.get(var).map(|term| &**term) {
                Some(Term::NamedNode(n)) => *e = n.clone().into(),
                Some(Term::Literal(l)) => *e = l.clone().into(),
                // The endpoint gives this node a name of its own, the same throughout a solution.
                Some(Term::BlankNode(n)) => {
                    let label = Literal::new_simple_literal(n.as_str());
                    *e = E::FunctionCall(Function::BNode, vec![label.into()]);
                }
                Some(Term::Triple(_)) | None => {}
            },
            E::Or(a, b)
            | E::And(a, b)
            | E::Equal(a, b)
            | E::SameTerm(a, b)
            | E::Greater(a, b)
            | E::GreaterOrEqual(a, b)
            | E::Less(a, b)
            | E::LessOrEqual(a, b)
            | E::Add(a, b)
            | E::Subtract(a, b)
            | E::Multiply(a, b)
            | E::Divide(a, b) => [a, b].into_iter().for_each(|e| self.expression(e)),
            E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => self.expression(a),
            E::If(a, b, c) => [a, b, c].into_iter().for_each(|e| self.expression(e)),
            E::In(a, list) => {
                self.expression(a);
                list.iter_mut().for_each(|e| self.expression(e));
            }
            E::Coalesce(list) | E::FunctionCall(_, list) => {
                list.iter_mut().for_each(|e| self.expression(e));
            }
            E::Exists(p) => self.pattern(p),
        }
    }
}
