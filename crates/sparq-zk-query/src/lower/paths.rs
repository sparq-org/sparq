//! Property path lowering. Quantified paths use bounded reachability tables.

use super::Builder;
use crate::{
    plan::{NodeId, Operator, Parameter, Slot, Var},
    plan_closed::{ClosedOperator as C, PathQuantifier},
    Error,
};
use spargebra::{algebra::PropertyPathExpression as P, term::TermPattern};

// Expand only a fixed chain. Reversing a sequence also reverses the
// order of its steps. The admission pass only checks whether this succeeds.
fn visit_fixed<'a>(path: &'a P, reverse: bool, step: &mut impl FnMut(&'a P, bool)) -> bool {
    match path {
        P::NamedNode(_) => {
            step(path, reverse);
            true
        }
        P::Reverse(inner) => visit_fixed(inner, !reverse, step),
        P::Sequence(a, b) => {
            let (left, right) = if reverse { (b, a) } else { (a, b) };
            visit_fixed(left, reverse, step) && visit_fixed(right, reverse, step)
        }
        _ => false,
    }
}

pub(super) fn is_fixed_bgp(path: &P) -> bool {
    visit_fixed(path, false, &mut |_, _| {})
}

// Does the path admit (s, s) for a fixed start absent from the graph
// and a free end? A sequence midpoint is a variable. The second arm
// therefore cannot start at an absent term, even for two optional arms.
fn admits_absent_seed(path: &P) -> bool {
    match path {
        P::ZeroOrMore(_) | P::ZeroOrOne(_) => true,
        P::OneOrMore(a) | P::Reverse(a) => admits_absent_seed(a),
        P::Alternative(a, b) => admits_absent_seed(a) || admits_absent_seed(b),
        P::Sequence(..) | P::NamedNode(_) | P::NegatedPropertySet(_) => false,
    }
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
        existence_only: bool,
    ) -> Result<NodeId, Error> {
        let start = self.slot(subject)?;
        let end = self.slot(object)?;
        // Repeated variables close a cycle. A suffix may then depend on
        // the first endpoint as well as its immediate predecessor.
        if scope.is_none() && !(start == end && matches!(start, Slot::Variable(_))) {
            let mut steps = Vec::new();
            if visit_fixed(path, false, &mut |p, rev| steps.push((p, rev)))
                && (steps.len() > 2 || (existence_only && steps.len() == 2))
            {
                return self.fixed_chain(start, end, &steps, existence_only);
            }
        }
        let input = self.path(path, [start, end], scope)?;
        if scope.is_none() && self.plan.form == crate::plan::ResultForm::Ask {
            self.plan.reserve_members(input);
        }
        Ok(input)
    }

    // A backwards semijoin removes dead ends before expanding any
    // prefix. Each surviving prefix extends to at least one complete
    // solution, so its bag fits the final path table. Forward joins still
    // enumerate every compatible pair, including repeated routes.
    fn fixed_chain(
        &mut self,
        start: Slot,
        end: Slot,
        steps: &[(&P, bool)],
        existence_only: bool,
    ) -> Result<NodeId, Error> {
        let mut edges = Vec::with_capacity(steps.len());
        let mut from = start.clone();
        for (index, &(step, reverse)) in steps.iter().enumerate() {
            let to = if index + 1 == steps.len() {
                end.clone()
            } else {
                Slot::Variable(self.hidden_path_variable())
            };
            let mut ends = [from, to.clone()];
            if reverse {
                ends.swap(0, 1);
            }
            let edge = self.path(step, ends, None)?;
            self.plan.reserve_members(edge);
            edges.push((edge, variables(&[start.clone(), to.clone()])));
            from = to;
        }
        // For SELECT the first forward join checks the first edge.
        let first = usize::from(!existence_only);
        for i in (first..edges.len() - 1).rev() {
            edges[i].0 = self.private_semijoin(edges[i].0, edges[i + 1].0)?;
        }
        let mut input = edges[0].0;
        if !existence_only {
            for (step, columns) in edges.into_iter().skip(1) {
                let joined = self.join(input, step)?;
                input = self.push(Operator::Project(joined), columns)?;
            }
        }
        Ok(input)
    }

    // Every suffix pair starting at a matching midpoint contributes at
    // least one output occurrence when the end is free. Restrict only the
    // origins of the closure. Later steps can visit arbitrary graph nodes.
    fn restrict_origins(&mut self, left: NodeId, right: NodeId, mid: Var) -> bool {
        let Operator::Closed(C::PathMatch { input, ref ends }) =
            self.plan.nodes[right as usize].operator
        else {
            return false;
        };
        if ends[0] != Slot::Variable(mid) {
            return false;
        }
        let column = self.plan.nodes[left as usize]
            .output
            .variables
            .iter()
            .position(|&v| v == mid)
            .expect("sequence midpoint");
        let Operator::Closed(C::PathReach { origins, .. }) =
            &mut self.plan.nodes[input as usize].operator
        else {
            unreachable!("path match consumes the closure")
        };
        *origins = Some((left, column as u32));
        true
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
                let mid = self.hidden_path_variable();
                let left = self.path(a, [start, Slot::Variable(mid)], scope)?;
                let right = self.path(b, [Slot::Variable(mid), end], scope)?;
                self.plan.reserve_members(left);
                let free = matches!(ends[1], Slot::Variable(_)) && ends[0] != ends[1];
                if scope.is_some() || !free || !self.restrict_origins(left, right, mid) {
                    self.plan.reserve_members(right);
                }
                let joined = self.join(left, right)?;
                self.push(Operator::Project(joined), variables(&ends))
            }
            P::Alternative(a, b) => {
                let left = self.path(a, ends.clone(), scope)?;
                let right = self.path(b, ends.clone(), scope)?;
                self.push(Operator::Closed(C::Union { left, right }), variables(&ends))
            }
            P::OneOrMore(_) | P::ZeroOrMore(_) | P::ZeroOrOne(_) => {
                // Nested quantifiers admit zero steps if any is nullable,
                // and arbitrary length if any can repeat. In particular both
                // (p+)? and (p?)+ are p*, including for an absent fixed seed.
                let mut inner = path;
                let mut reflexive = false;
                let mut repeat = false;
                while let P::ZeroOrOne(step) | P::ZeroOrMore(step) | P::OneOrMore(step) = inner {
                    reflexive |= !matches!(inner, P::OneOrMore(_));
                    repeat |= !matches!(inner, P::ZeroOrOne(_));
                    inner = step;
                }
                reflexive |= admits_absent_seed(inner);
                let quantifier = match (reflexive, repeat) {
                    (false, _) => PathQuantifier::OneOrMore,
                    (true, true) => PathQuantifier::ZeroOrMore,
                    (true, false) => PathQuantifier::ZeroOrOne,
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
                        origins: None,
                        quantifier,
                        scope: graph_scope,
                    }),
                    vec![source, target],
                )?;
                // Endpoint filtering can hide most of the closure, just
                // like a subsequent ORDER window or aggregate.
                if matches!(ends, [Slot::Parameter(_), Slot::Parameter(_)]) || ends[0] == ends[1] {
                    self.plan.reserve_members(reach);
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
