//! Property path lowering. Quantified paths use bounded reachability tables.

use super::Builder;
use crate::{
    plan::{NodeId, Operator, Parameter, Slot, Var},
    plan_closed::{ClosedOperator as C, PathQuantifier},
    Error,
};
use spargebra::{algebra::PropertyPathExpression as P, term::TermPattern};

// Preserve admission of the paths the parser normally expands into a BGP.
pub(super) fn is_fixed_bgp(path: &P) -> bool {
    match path {
        P::NamedNode(_) => true,
        P::Reverse(inner) => is_fixed_bgp(inner),
        P::Sequence(a, b) => is_fixed_bgp(a) && is_fixed_bgp(b),
        _ => false,
    }
}

fn contains_nullable(path: &P) -> bool {
    match path {
        P::ZeroOrMore(_) | P::ZeroOrOne(_) => true,
        P::OneOrMore(a) | P::Reverse(a) => contains_nullable(a),
        P::Sequence(a, b) | P::Alternative(a, b) => contains_nullable(a) || contains_nullable(b),
        P::NamedNode(_) | P::NegatedPropertySet(_) => false,
    }
}

fn nullable_composition() -> Error {
    Error::Unsupported("nullable path composition".into())
}

pub(super) fn variables(slots: &[Slot]) -> Vec<Var> {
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

type PathContext = Option<(NodeId, Option<u32>)>;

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
        scope: PathContext,
    ) -> Result<NodeId, Error> {
        let start = self.slot(subject)?;
        let end = self.slot(object)?;
        let input = self.path(path, [start, end], scope)?;
        if scope.is_none() && self.plan.form == crate::plan::ResultForm::Ask {
            self.plan.reserve_members(input);
        }
        Ok(input)
    }

    fn path(&mut self, path: &P, ends: [Slot; 2], scope: PathContext) -> Result<NodeId, Error> {
        let [start, end] = ends.clone();
        let graph_scope = scope.and_then(|(context, graph)| Some((context, graph?)));
        match path {
            P::NamedNode(p) => {
                let predicate = Slot::Parameter(self.parameter(Parameter::Term(p.clone().into())));
                let pattern = [start, predicate, end];
                let vars = variables(&pattern);
                let op = if let Some((context, credential)) = scope {
                    Operator::Closed(C::Scan {
                        pattern,
                        context,
                        credential,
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
                self.plan.reserve_members(left);
                self.plan.reserve_members(right);
                let joined = self.join(left, right)?;
                self.push(Operator::Project(joined), variables(&ends))
            }
            P::Alternative(a, b) => {
                let left = self.path(a, ends.clone(), scope)?;
                let right = self.path(b, ends.clone(), scope)?;
                self.push(Operator::Closed(C::Union { left, right }), variables(&ends))
            }
            P::OneOrMore(inner) | P::ZeroOrMore(inner) | P::ZeroOrOne(inner) => {
                // Taking a positive closure of an optional edge is exactly
                // reflexive transitive closure, even for an absent fixed seed.
                let mut inner = inner.as_ref();
                let mut reflexive = false;
                while let P::ZeroOrOne(step) | P::ZeroOrMore(step) | P::OneOrMore(step) = inner {
                    if matches!(path, P::ZeroOrOne(_)) {
                        return self.path(inner, ends, scope);
                    }
                    reflexive |= !matches!(inner, P::OneOrMore(_));
                    inner = step;
                }
                if contains_nullable(inner) {
                    return Err(nullable_composition());
                }
                let quantifier = match path {
                    P::OneOrMore(_) if !reflexive => PathQuantifier::OneOrMore,
                    P::OneOrMore(_) => PathQuantifier::ZeroOrMore,
                    P::ZeroOrMore(_) => PathQuantifier::ZeroOrMore,
                    _ => PathQuantifier::ZeroOrOne,
                };
                if quantifier != PathQuantifier::OneOrMore && scope.is_none() {
                    if let [Slot::Parameter(a), Slot::Parameter(b)] = &ends {
                        // A fixed term reaches itself even if absent. Unit binds
                        // that public identity result without listing any edges.
                        if self.plan.parameters[*a as usize] == self.plan.parameters[*b as usize] {
                            return self.push(Operator::Unit, vec![]);
                        }
                    }
                }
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
                self.plan.reserve_members(edges);
                let reach = self.push(
                    Operator::Closed(C::PathReach {
                        edges,
                        seed,
                        quantifier,
                        scope: graph_scope,
                    }),
                    vec![source, target],
                )?;
                // A fixed target or repeated variable filters the closure. Its
                // private rows can exceed the final endpoint count. A seeded
                // search needs at most the two endpoints per input quad. A
                // single forward predicate has at most D starts and D ends.
                if scope.is_none() {
                    if matches!(ends, [Slot::Parameter(_), Slot::Parameter(_)]) {
                        self.plan.reserve_dataset_rows(reach, 2);
                    } else if ends[0] == ends[1] {
                        let bounds = self.plan.bounds;
                        let domain = bounds.credentials * bounds.quads_per_credential;
                        let directed = quantifier == PathQuantifier::OneOrMore
                            && matches!(inner, P::NamedNode(_));
                        self.plan.reserve_dataset_rows(
                            reach,
                            if directed { domain } else { 4 * domain },
                        );
                    }
                }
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
                        scope: graph_scope,
                    }),
                    vars,
                )
            }
        }
    }
}
