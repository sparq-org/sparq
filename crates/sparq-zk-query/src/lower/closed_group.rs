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
        // promoted_aggregate has checked the complete VALUES bag, including
        // multiplicities. A public operand in a join or filtered table does
        // not establish how often it contributes to SUM or AVG.
        let fixed_bag = matches!(
            self.plan.nodes[input as usize].operator,
            Operator::Values(_)
        );
        let mut output = keys.clone();
        let mut specs = vec![];
        // Reuse the same operand and missing-value marker across totals.
        // DISTINCT changes group membership only after projection.
        let mut operands = std::collections::HashMap::new();
        for (v, agg) in aggregates {
            let mut lexical = false;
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
                    if matches!(kind, K::Sum | K::Avg | K::Min | K::Max) {
                        lexical = (matches!(kind, K::Sum | K::Avg) && !fixed_bag)
                            || self.open_operand(input, expr)
                            || matches!(expr, Expression::If(..));
                    }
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
                lexical,
                missing,
                distinct,
            });
        }
        if output.is_empty() {
            return Err(Error::Unsupported("GROUP BY without output columns".into()));
        }
        // The comparison key alone loses tiny decimals and cannot represent
        // the engine's promotion to IEEE after a signed integer overflow.
        // Choose the accumulator before seeing any credential.
        if specs.iter().any(|a| a.lexical) {
            self.plan.scalar_program = true;
            // A mixed group shares membership but each numeric aggregate
            // consumes the lexical form of its own operand.
            for a in &mut specs {
                a.lexical = matches!(a.kind, K::Sum | K::Avg | K::Min | K::Max);
            }
        }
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
