//! Lower the SPARQL solution modifiers as one sequence. Re-canonicalizing
//! between ORDER, PROJECT, DISTINCT and SLICE would lose the hidden keys.
use super::Builder;
use crate::{plan::*, Error};
use spargebra::algebra::{Expression as E, Function, GraphPattern as G, OrderExpression};

impl Builder {
    pub(super) fn ordered(&mut self, pattern: &G, outer: bool) -> Result<Option<NodeId>, Error> {
        let (inner, start, length) = match pattern {
            G::Slice {
                inner,
                start,
                length,
            } => (inner.as_ref(), *start, *length),
            _ => (pattern, 0, None),
        };
        let (inner, distinct) = match inner {
            G::Distinct { inner } => (inner.as_ref(), true),
            G::Reduced { inner } => (inner.as_ref(), false),
            _ => (inner, false),
        };
        let (inner, projection) = match inner {
            G::Project { inner, variables } => (inner.as_ref(), Some(variables)),
            _ => (inner, None),
        };
        let G::OrderBy { inner, expression } = inner else {
            return Ok(None);
        };
        let input = self.member_input(|b| b.pattern(inner, false))?;
        let schema = self.schema(input);
        let mut keys = Vec::new();
        for item in expression {
            let (expr, descending) = match item {
                OrderExpression::Asc(expr) => (expr, false),
                OrderExpression::Desc(expr) => (expr, true),
            };
            let (expr, absolute) = match expr {
                E::FunctionCall(Function::Abs, args) if args.len() == 1 => (&args[0], true),
                _ => (expr, false),
            };
            let column = match expr {
                E::Variable(v) => {
                    let id = self.variable(v.as_str());
                    schema.iter().position(|x| *x == id)
                }
                // A constant (including an expression error) cannot distinguish
                // rows. Retain the operand in the verifier's request parameters.
                E::Literal(l) => {
                    self.parameter(Parameter::Term(l.clone().into()));
                    None
                }
                E::NamedNode(n) => {
                    self.parameter(Parameter::Term(n.clone().into()));
                    None
                }
                _ => return Err(Error::Unsupported("ORDER BY expression".into())),
            };
            keys.push(SortKey {
                column,
                absolute,
                descending,
            });
        }
        let output = projection.map_or(schema, |vars| {
            vars.iter().map(|v| self.variable(v.as_str())).collect()
        });
        let index = |n: usize| u32::try_from(n).map_err(|_| Error::Capacity("slice index".into()));
        let offset = self.parameter(Parameter::Index(index(start)?));
        let limit = length
            .map(|n| index(n).map(|n| self.parameter(Parameter::Index(n))))
            .transpose()?;
        let id = self.push(
            Operator::Ordered {
                input,
                keys,
                distinct,
                offset,
                limit,
            },
            output,
        )?;
        if outer && self.plan.form == ResultForm::Select {
            self.plan.nodes[id as usize].output.order = CanonicalOrder::Sequence;
        }
        Ok(Some(id))
    }
}
