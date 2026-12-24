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
        // Variables absent from every mapping still name legal group
        // keys and aggregate arguments. Project once to add the checked
        // unbound columns, exactly as for an absent SELECT variable.
        let original = self.schema(input);
        let mut schema = original.clone();
        // Query blank labels correlate matches but do not bind solution
        // variables. Project them away without changing bag multiplicity so
        // the interpreter and circuit use the same COUNT(DISTINCT *) tuple.
        if aggregates
            .iter()
            .any(|(_, a)| matches!(a, AggregateExpression::CountSolutions { distinct: true }))
        {
            schema.retain(|v| !self.blanks.values().any(|blank| blank == v));
        }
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
        input = if schema == original {
            input
        } else {
            self.push(Operator::Project(input), schema.clone())?
        };
        let mut output = keys.clone();
        let mut specs = vec![];
        let mut concatenations = vec![];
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
                        AggregateFunction::GroupConcat { separator } => {
                            let Expression::Variable(arg) = expr else {
                                return Err(Error::Unsupported("GROUP_CONCAT operand".into()));
                            };
                            let var = self.variable(arg.as_str());
                            concatenations.push((
                                self.variable(v.as_str()),
                                var,
                                *distinct,
                                separator.clone().unwrap_or_else(|| " ".into()),
                            ));
                            continue;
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
            let variable = self.variable(v.as_str());
            output.push(variable);
            specs.push(GroupAggregate {
                variable,
                kind,
                operand,
                evaluated: matches!(agg, AggregateExpression::FunctionCall { expr, .. }
                    if !matches!(expr, Expression::Variable(_))),
                lexical: lexical && matches!(kind, K::Sum | K::Avg | K::Min | K::Max),
                missing,
                distinct,
            });
        }
        // Compute may have inserted columns before the keys and concat operands.
        self.plan.scalar_program |= lexical;
        let schema = self.schema(input);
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
        for (variable, operand, distinct, separator) in concatenations {
            let column = schema
                .iter()
                .position(|v| *v == operand)
                .expect("concat operand");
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
