//! Follow lexical reads back to their possible sources in the public plan.

use crate::{
    interp::Lexical,
    interp_closed_group::AggregateKind,
    plan::{Operator, Parameter, ParameterId, Plan, Slot},
    plan_closed::ClosedOperator as C,
    Error,
};
use std::collections::BTreeSet;

impl Plan {
    // A synthetic graph identity is derived from the request and slot. It
    // cannot be reopened by supplying an ordinary credential IRI spelling.
    // Check public ORDER columns too, before split_disclosure peels aliases.
    pub(crate) fn check_lexical_sources(&self) -> Result<(), Error> {
        if self.lexical_sources(true).1 {
            return Err(Error::Unsupported("graph name as lexical operand".into()));
        }
        if self.read_terms().any(|term| !Lexical::fits(term)) {
            return Err(Error::Capacity("public lexical operand".into()));
        }
        Ok(())
    }

    pub(crate) fn read_terms(&self) -> impl Iterator<Item = &oxrdf::Term> {
        self.lexical_sources(false).0.into_iter().filter_map(|id| {
            match &self.parameters[id as usize] {
                Parameter::Term(term) => Some(term),
                _ => None,
            }
        })
    }

    fn lexical_sources(&self, disclosed: bool) -> (BTreeSet<ParameterId>, bool) {
        let mut reads = vec![BTreeSet::new(); self.nodes.len()];
        let mut terms = BTreeSet::new();
        let mut graph = false;
        if disclosed {
            for key in &self.disclosure.order {
                reads[self.result as usize].insert(self.result_schema().variables[key.column]);
            }
        }
        for (i, node) in self.nodes.iter().enumerate().rev() {
            let mut used = std::mem::take(&mut reads[i]);
            if let Some(site) = self.text_filter(&node.operator) {
                used.insert(self.nodes[site.input as usize].output.variables[site.column]);
                terms.insert(site.parameter);
            }
            match &node.operator {
                Operator::Ordered { input, keys, .. } => {
                    let vars = &self.nodes[*input as usize].output.variables;
                    used.extend(keys.iter().filter_map(|key| key.column.map(|c| vars[c])));
                }
                Operator::Concat { input, column, .. } => {
                    used.insert(self.nodes[*input as usize].output.variables[*column]);
                }
                Operator::Values(rows) => {
                    for (c, var) in node.output.variables.iter().enumerate() {
                        if used.contains(var) {
                            terms.extend(rows.iter().filter_map(|row| row[c]));
                        }
                    }
                }
                Operator::Closed(C::Extend {
                    variable, value, ..
                }) if used.contains(variable) => match value {
                    Slot::Variable(v) => {
                        used.insert(*v);
                    }
                    Slot::Parameter(p) => {
                        terms.insert(*p);
                    }
                },
                Operator::Closed(C::GraphScan { selector, .. } | C::Graph { selector, .. }) => {
                    graph |= matches!(selector, Slot::Variable(v) if used.contains(v));
                }
                Operator::Closed(C::Group { aggregates, .. }) => {
                    for a in aggregates {
                        if used.contains(&a.variable)
                            && matches!(
                                a.kind,
                                AggregateKind::Min | AggregateKind::Max | AggregateKind::Sample
                            )
                        {
                            used.extend(a.operand);
                        }
                    }
                }
                Operator::Closed(C::PathMatch { input, .. }) if !used.is_empty() => {
                    if let Operator::Closed(C::PathReach { seed: Some(p), .. }) =
                        self.nodes[*input as usize].operator
                    {
                        terms.insert(p);
                    }
                }
                _ => {}
            }
            if !used.is_empty() {
                for input in node.operator.inputs() {
                    let vars = &self.nodes[input as usize].output.variables;
                    reads[input as usize].extend(vars.iter().copied().filter(|v| used.contains(v)));
                }
            }
        }
        (terms, graph)
    }
}

/// A relational FILTER on a derived string needs the complete spelling.
/// String prefix keys cannot distinguish terms with a long common prefix.
#[derive(Clone, Copy)]
pub(crate) struct TextFilter {
    pub input: crate::plan::NodeId,
    pub column: usize,
    pub parameter: ParameterId,
    pub descending: bool,
    pub inclusive: bool,
}

impl Plan {
    pub(crate) fn text_filter(&self, operator: &Operator) -> Option<TextFilter> {
        use crate::plan::{Compare, Expr};
        use crate::plan_closed::Predicate;
        let (input, expr) = match operator {
            Operator::Filter(input, expr)
            | Operator::Closed(C::Filter {
                input,
                predicate: Predicate::Expression(expr),
                context: None,
            }) => (*input, expr),
            _ => return None,
        };
        let Expr::Compare(op, left, right) = expr else {
            return None;
        };
        if *op == Compare::Equal
            || !self.nodes[..=input as usize]
                .iter()
                .any(|node| matches!(node.operator, Operator::Concat { .. }))
        {
            return None;
        }
        let (variable, parameter, reverse) = match (left.as_ref(), right.as_ref()) {
            (Expr::Term(Slot::Variable(v)), Expr::Term(Slot::Parameter(p))) => (*v, *p, false),
            (Expr::Term(Slot::Parameter(p)), Expr::Term(Slot::Variable(v))) => (*v, *p, true),
            _ => return None,
        };
        let Parameter::Term(oxrdf::Term::Literal(l)) = &self.parameters[parameter as usize] else {
            return None;
        };
        if l.datatype() != oxrdf::vocab::xsd::STRING {
            return None;
        }
        let column = self.nodes[input as usize]
            .output
            .variables
            .iter()
            .position(|v| *v == variable)?;
        Some(TextFilter {
            input,
            column,
            parameter,
            descending: reverse ^ matches!(op, Compare::Greater | Compare::GreaterOrEqual),
            inclusive: matches!(op, Compare::LessOrEqual | Compare::GreaterOrEqual),
        })
    }
}
