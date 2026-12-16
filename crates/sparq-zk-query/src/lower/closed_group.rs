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
        // Variables absent from every mapping still name legal group
        // keys and aggregate arguments. Project once to add the checked
        // unbound columns, exactly as for an absent SELECT variable.
        let mut schema = self.schema(input);
        let width = schema.len();
        for &key in &keys {
            if !schema.contains(&key) {
                schema.push(key);
            }
        }
        for (_, aggregate) in aggregates {
            if let AggregateExpression::FunctionCall {
                expr: Expression::Variable(arg),
                ..
            } = aggregate
            {
                let variable = self.variable(arg.as_str());
                if !schema.contains(&variable) {
                    schema.push(variable);
                }
            }
        }
        let input = if schema.len() == width {
            input
        } else {
            self.push(Operator::Project(input), schema.clone())?
        };
        let mut output = keys.clone();
        let mut specs = vec![];
        let mut concatenations = vec![];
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
                            let column = schema
                                .iter()
                                .position(|v| *v == var)
                                .expect("projected aggregate operand");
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
