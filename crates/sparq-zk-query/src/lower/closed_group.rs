//! Group lowering stays in the closed-operator extension.
use super::Builder;
use crate::{
    interp_closed_group::AggregateKind as K,
    plan::*,
    plan_closed::{ClosedOperator, GroupAggregate},
    Error,
};
use spargebra::{
    algebra::{AggregateExpression, AggregateFunction, Expression},
    term::Variable,
};
impl Builder {
    pub(super) fn closed_group(
        &mut self,
        input: NodeId,
        variables: &[Variable],
        aggregates: &[(Variable, AggregateExpression)],
    ) -> Result<NodeId, Error> {
        let keys: Vec<_> = variables
            .iter()
            .map(|v| self.variable(v.as_str()))
            .collect();
        if keys.iter().any(|v| !self.schema(input).contains(v)) {
            return Err(Error::Unsupported(
                "GROUP BY variable outside input schema".into(),
            ));
        }
        let mut output = keys.clone();
        let mut specs = vec![];
        let mut concatenations = vec![];
        let schema = self.schema(input);
        for (v, agg) in aggregates {
            let (kind, operand, distinct) = match agg {
                AggregateExpression::CountSolutions { distinct } => (K::CountAll, None, *distinct),
                AggregateExpression::FunctionCall {
                    name,
                    expr,
                    distinct,
                } => {
                    let kind = match name {
                        AggregateFunction::Count => K::Count,
                        AggregateFunction::Sum => K::Sum,
                        AggregateFunction::Min => K::Min,
                        AggregateFunction::Max => K::Max,
                        AggregateFunction::Avg => K::Avg,
                        AggregateFunction::Sample => K::Sample,
                        AggregateFunction::GroupConcat { separator } => {
                            let Expression::Variable(arg) = expr else {
                                return Err(Error::Unsupported("GROUP_CONCAT operand".into()));
                            };
                            let var = self.variable(arg.as_str());
                            let column =
                                schema.iter().position(|v| *v == var).ok_or_else(|| {
                                    Error::Unsupported(
                                        "aggregate operand outside input schema".into(),
                                    )
                                })?;
                            concatenations.push((
                                self.variable(v.as_str()),
                                column,
                                *distinct,
                                separator.clone().unwrap_or_else(|| " ".into()),
                            ));
                            continue;
                        }
                        _ => return Err(Error::Unsupported(format!("aggregate {name}"))),
                    };
                    let Expression::Variable(arg) = expr else {
                        return Err(Error::Unsupported(
                            "aggregate expression operand (lane D)".into(),
                        ));
                    };
                    (kind, Some(self.variable(arg.as_str())), *distinct)
                }
            };
            if operand.is_some_and(|v| !self.schema(input).contains(&v)) {
                return Err(Error::Unsupported(
                    "aggregate operand outside input schema".into(),
                ));
            }
            let variable = self.variable(v.as_str());
            output.push(variable);
            specs.push(GroupAggregate {
                variable,
                kind,
                operand,
                distinct,
            });
        }
        let columns: Vec<_> = keys
            .iter()
            .map(|key| {
                schema
                    .iter()
                    .position(|v| v == key)
                    .expect("checked group key")
            })
            .collect();
        // The implicit global group exists even for an empty argument bag.
        let mut id = if output.is_empty() {
            if concatenations.is_empty() {
                return Err(Error::Unsupported("GROUP BY without output columns".into()));
            }
            self.push(Operator::Unit, vec![])?
        } else {
            self.push(
                Operator::Closed(ClosedOperator::Group {
                    input,
                    keys,
                    aggregates: specs,
                }),
                output.clone(),
            )?
        };
        for (variable, column, distinct, separator) in concatenations {
            output.push(variable);
            id = self.push(
                Operator::Concat {
                    input,
                    groups: id,
                    keys: columns.clone(),
                    column,
                    distinct,
                    separator,
                },
                output.clone(),
            )?;
        }
        Ok(id)
    }
}
