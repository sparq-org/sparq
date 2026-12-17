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
        mut input: NodeId,
        variables: &[Variable],
        aggregates: &[(Variable, AggregateExpression)],
        lexical: bool,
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
        // Reuse the same operand and missing-value marker across totals.
        // DISTINCT changes group membership only after projection.
        let mut operands = std::collections::HashMap::new();
        for (v, agg) in aggregates {
            let mut missing = None;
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
                        AggregateFunction::GroupConcat { .. } => {
                            return Err(Error::Unsupported(
                                "GROUP_CONCAT lexical opening required".into(),
                            ))
                        }
                        _ => return Err(Error::Unsupported(format!("aggregate {name}"))),
                    };
                    let key = (expr, matches!(kind, K::Sum | K::Avg));
                    let operand = if let Expression::Variable(arg) = expr {
                        self.variable(arg.as_str())
                    } else if let Some(&(var, marker)) = operands.get(&key) {
                        missing = marker;
                        var
                    } else {
                        let var = self.variable(&format!("#operand-{}-{}", input, specs.len()));
                        let value = self.computed_value(&mut input, expr)?;
                        let flag = if matches!(kind, K::Sum | K::Avg) {
                            self.missing_member(expr, &value)
                        } else {
                            None
                        };
                        input = self.bind_column(input, var, value)?;
                        if let Some(flag) = flag {
                            let bit = self.variable(&format!("#missing-{var}"));
                            input = self.bind_column(input, bit, flag)?;
                            missing = Some(bit);
                        }
                        operands.insert(key, (var, missing));
                        var
                    };
                    (kind, Some(operand), *distinct)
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
                expression: matches!(agg, AggregateExpression::FunctionCall { expr, .. }
                    if !matches!(expr, Expression::Variable(_))),
                lexical: lexical && matches!(kind, K::Sum | K::Avg | K::Min | K::Max),
                missing,
                distinct,
            });
        }
        if output.is_empty() {
            return Err(Error::Unsupported("GROUP BY without output columns".into()));
        }
        self.plan.scalar_program |= lexical;
        let id = self.push(
            Operator::Closed(ClosedOperator::Group {
                input,
                keys,
                aggregates: specs,
            }),
            output,
        )?;
        Ok(id)
    }
}
