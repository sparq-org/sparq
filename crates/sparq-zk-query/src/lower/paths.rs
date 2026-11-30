//! Property path lowering. Quantified paths use bounded reachability tables.

use super::Builder;
use crate::{
    plan::{NodeId, Operator, Parameter, Slot, Var},
    plan_closed::{ClosedOperator as C, PathQuantifier},
    Error,
};
use spargebra::{algebra::PropertyPathExpression as P, term::TermPattern};

pub(super) fn is_midpoint(term: &TermPattern) -> bool {
    matches!(term, TermPattern::BlankNode(n) if n.as_str().starts_with("#sparq-path#"))
}

pub(super) fn contains_nullable(path: &P) -> bool {
    match path {
        P::ZeroOrMore(_) | P::ZeroOrOne(_) => true,
        P::OneOrMore(a) | P::Reverse(a) => contains_nullable(a),
        P::Sequence(a, b) | P::Alternative(a, b) => contains_nullable(a) || contains_nullable(b),
        P::NamedNode(_) | P::NegatedPropertySet(_) => false,
    }
}

pub(super) fn nullable_composition() -> Error {
    Error::Unsupported("nullable path composition".into())
}

fn variables(slots: &[Slot]) -> Vec<Var> {
    let mut vars = slots
        .iter()
        .filter_map(|s| match s {
            Slot::Variable(v) => Some(*v),
            Slot::Parameter(_) => None,
        })
        .collect::<Vec<_>>();
    vars.sort_unstable();
    vars.dedup();
    vars
}

type GraphScope = Option<(NodeId, u32)>;

impl Builder {
    pub(super) fn hidden_path_variable(&mut self) -> Var {
        let id = self.plan.variable_names.len() as Var;
        // These names cannot alias SPARQL variables. Canonical slots follow
        // allocation order, independently of the parser's internal labels.
        self.plan.variable_names.push(format!("#path#{id}"));
        id
    }

    pub(super) fn path_pattern(
        &mut self,
        subject: &TermPattern,
        path: &P,
        object: &TermPattern,
        scope: GraphScope,
    ) -> Result<NodeId, Error> {
        let start = self.slot(subject)?;
        let end = self.slot(object)?;
        self.path(path, [start, end], scope)
    }

    fn path(&mut self, path: &P, ends: [Slot; 2], scope: GraphScope) -> Result<NodeId, Error> {
        let [start, end] = ends.clone();
        match path {
            P::NamedNode(p) => {
                let predicate = Slot::Parameter(self.parameter(Parameter::Term(p.clone().into())));
                let pattern = [start, predicate, end];
                let vars = variables(&pattern);
                let op = if let Some((context, credential)) = scope {
                    Operator::Closed(C::Scan {
                        pattern,
                        context,
                        credential: Some(credential),
                    })
                } else {
                    Operator::Scan(pattern)
                };
                self.push(op, vars)
            }
            P::Reverse(inner) => self.path(inner, [end, start], scope),
            P::Sequence(a, b) => {
                if contains_nullable(path) {
                    return Err(nullable_composition());
                }
                let mid = Slot::Variable(self.hidden_path_variable());
                let left = self.path(a, [start, mid.clone()], scope)?;
                let right = self.path(b, [mid, end], scope)?;
                let joined = self.join(left, right)?;
                self.push(Operator::Project(joined), variables(&ends))
            }
            P::Alternative(a, b) => {
                let left = self.path(a, ends.clone(), scope)?;
                let right = self.path(b, ends.clone(), scope)?;
                self.push(Operator::Closed(C::Union { left, right }), variables(&ends))
            }
            P::OneOrMore(inner) | P::ZeroOrMore(inner) | P::ZeroOrOne(inner) => {
                if contains_nullable(inner) {
                    return Err(nullable_composition());
                }
                let quantifier = match path {
                    P::OneOrMore(_) => PathQuantifier::OneOrMore,
                    P::ZeroOrMore(_) => PathQuantifier::ZeroOrMore,
                    _ => PathQuantifier::ZeroOrOne,
                };
                let reverse = matches!((&start, &end), (Slot::Variable(_), Slot::Parameter(_)));
                let ends = if reverse { [end, start] } else { ends };
                let seed = match ends[0] {
                    Slot::Parameter(p) => Some(p),
                    Slot::Variable(_) => None,
                };
                let source = self.hidden_path_variable();
                let target = self.hidden_path_variable();
                let pair = [Slot::Variable(source), Slot::Variable(target)];
                let edges = self.path(
                    inner,
                    if reverse {
                        [pair[1].clone(), pair[0].clone()]
                    } else {
                        pair
                    },
                    scope,
                )?;
                let reach = self.push(
                    Operator::Closed(C::PathReach {
                        edges,
                        seed,
                        quantifier,
                        scope,
                    }),
                    vec![source, target],
                )?;
                let vars = variables(&ends);
                self.push(Operator::Closed(C::PathMatch { input: reach, ends }), vars)
            }
            P::NegatedPropertySet(predicates) => {
                let excluded = predicates
                    .iter()
                    .map(|p| self.parameter(Parameter::Term(p.clone().into())))
                    .collect();
                let vars = variables(&ends);
                self.push(
                    Operator::Closed(C::PathNegated {
                        ends,
                        excluded,
                        scope,
                    }),
                    vars,
                )
            }
        }
    }
}
