//! Exact values of public numeric expressions.
//!
//! The engine evaluates an expression over public terms, but it rounds an
//! integer that leaves 64 bits. Replace every such operation by its result
//! in the prover's own tower first, or refuse the query, so that a public
//! operand has the same value as a private one. The same holds for a date
//! or dateTime outside the engine's timeline.
use super::Builder;
use crate::{
    numeric::{beyond, direct, evaluate, plain, result, Number, Source},
    plan::{Compare, TermOp},
    temporal::place,
    Error,
};
use oxrdf::{vocab::xsd, Literal, Term, Variable};
use spargebra::algebra::{
    AggregateExpression, AggregateFunction, Expression as E, Function as F, GraphPattern as G,
};
use spargebra::term::GroundTerm;
use sparq_core::Graph;
use sparq_substrate::numeric::ArithOp;

/// The operation of a numeric expression and its operands.
fn operation(e: &E) -> Option<(TermOp, Vec<&E>)> {
    Some(match e {
        E::Add(a, b) => (TermOp::Add, vec![a, b]),
        E::Subtract(a, b) => (TermOp::Sub, vec![a, b]),
        E::Multiply(a, b) => (TermOp::Mul, vec![a, b]),
        E::Divide(a, b) => (TermOp::Div, vec![a, b]),
        E::UnaryMinus(a) => (TermOp::Negative, vec![a]),
        E::UnaryPlus(a) => (TermOp::Positive, vec![a]),
        E::FunctionCall(function, args) => {
            let [arg] = args.as_slice() else { return None };
            let op = match function {
                F::Abs => TermOp::Abs,
                F::Round => TermOp::Round,
                F::Ceil => TermOp::Ceil,
                F::Floor => TermOp::Floor,
                F::Custom(iri) => match iri.as_ref() {
                    xsd::INTEGER => TermOp::CastInteger,
                    xsd::DECIMAL => TermOp::CastDecimal,
                    xsd::FLOAT => TermOp::CastFloat,
                    xsd::DOUBLE => TermOp::CastDouble,
                    xsd::BOOLEAN => TermOp::CastBoolean,
                    _ => return None,
                },
                _ => return None,
            };
            (op, vec![arg])
        }
        _ => return None,
    })
}

/// The two operands of a value comparison.
fn comparison(e: &E) -> Option<(Compare, &E, &E)> {
    Some(match e {
        E::Equal(a, b) => (Compare::Equal, a, b),
        E::Less(a, b) => (Compare::Less, a, b),
        E::LessOrEqual(a, b) => (Compare::LessOrEqual, a, b),
        E::Greater(a, b) => (Compare::Greater, a, b),
        E::GreaterOrEqual(a, b) => (Compare::GreaterOrEqual, a, b),
        _ => return None,
    })
}

/// Refuse a calendar function of a value without an instant.
fn check_calendar(e: &E, operand: &Term) -> Result<(), Error> {
    let E::FunctionCall(function, _) = e else {
        return Ok(());
    };
    let cast = matches!(function, F::Custom(iri) if *iri == xsd::DATE_TIME);
    let accessor = matches!(
        function,
        F::Year | F::Month | F::Day | F::Hours | F::Minutes | F::Seconds | F::Timezone | F::Tz
    );
    let Term::Literal(l) = operand else {
        return Ok(());
    };
    let (text, dt) = if cast && l.datatype() == xsd::STRING {
        let text = l.value().trim_matches([' ', '\t', '\r', '\n']);
        (text, xsd::DATE_TIME)
    } else {
        (l.value(), l.datatype())
    };
    if (cast || accessor) && dt != xsd::DATE {
        place(text, dt.as_str())?;
    }
    Ok(())
}

/// Whether the engine reads this valid literal as malformed.
fn far(term: &Term) -> bool {
    matches!(term, Term::Literal(l) if place(l.value(), l.datatype().as_str()).is_err())
}

/// Whether the engine reads this term as something other than an integer.
fn wide(term: &Term) -> bool {
    let Term::Literal(l) = term else { return false };
    Number::of(l).map_or_else(|| plain(l), Number::wide)
}

fn expression(term: Term) -> Option<E> {
    match term {
        Term::Literal(l) => Some(E::Literal(l)),
        Term::NamedNode(n) => Some(E::NamedNode(n)),
        _ => None,
    }
}

/// One solution of a VALUES block.
#[derive(Clone, Copy)]
pub(super) struct Row<'a> {
    pub(super) graph: &'a Graph,
    pub(super) variables: &'a [Variable],
    pub(super) values: &'a [Option<GroundTerm>],
}

impl Builder {
    fn engine_value(&self, e: &E, row: Row<'_>) -> Result<Option<Term>, Error> {
        match e {
            E::Literal(l) => return Ok(Some(l.clone().into())),
            E::NamedNode(n) => return Ok(Some(n.clone().into())),
            E::Variable(v) => {
                let column = row.variables.iter().position(|x| x == v);
                return Ok(column.and_then(|i| row.values[i].clone().map(Term::from)));
            }
            _ => (),
        }
        let target = Variable::new_unchecked("#scalar-result");
        let mut rows = self.public_rows(
            row.graph,
            vec![target.clone()],
            G::Extend {
                variable: target,
                expression: e.clone(),
                inner: Box::new(G::Values {
                    variables: row.variables.to_vec(),
                    bindings: vec![row.values.to_vec()],
                }),
            },
        )?;
        if rows.len() != 1 || rows[0].len() != 1 {
            return Err(Error::Invalid("public expression shape".into()));
        }
        Ok(rows.remove(0).remove(0))
    }

    /// The value of a pure expression, or `None` for a SPARQL error.
    pub(super) fn exact_value(&self, e: &E, row: Row<'_>) -> Result<Option<Term>, Error> {
        self.engine_value(&self.exact(e, row)?, row)
    }

    // Conditionals evaluate only the branch that they select. An unused
    // branch cannot refuse the query.
    fn exact(&self, e: &E, row: Row<'_>) -> Result<E, Error> {
        let child = |a: &E| self.exact(a, row).map(Box::new);
        let children = |args: &[E]| -> Result<Vec<E>, Error> {
            args.iter().map(|a| self.exact(a, row)).collect()
        };
        let node = match e {
            E::Variable(_) | E::Literal(_) | E::NamedNode(_) | E::Bound(_) | E::Exists(_) => {
                return Ok(e.clone())
            }
            E::If(c, yes, no) => {
                let c = child(c)?;
                let test = |b: bool| Box::new(E::Literal(Literal::from(b)));
                let chosen = self.engine_value(&E::If(c.clone(), test(true), test(false)), row)?;
                return if chosen == Some(Literal::from(true).into()) {
                    Ok(E::If(c, child(yes)?, no.clone()))
                } else if chosen.is_some() {
                    Ok(E::If(c, yes.clone(), child(no)?))
                } else {
                    Ok(E::If(c, yes.clone(), no.clone()))
                };
            }
            E::Coalesce(args) => {
                let mut out = args.clone();
                for arg in &mut out {
                    *arg = self.exact(arg, row)?;
                    if self.engine_value(arg, row)?.is_some() {
                        break;
                    }
                }
                return Ok(E::Coalesce(out));
            }
            E::Not(a) => E::Not(child(a)?),
            E::UnaryMinus(a) => E::UnaryMinus(child(a)?),
            E::UnaryPlus(a) => E::UnaryPlus(child(a)?),
            E::And(a, b) => E::And(child(a)?, child(b)?),
            E::Or(a, b) => E::Or(child(a)?, child(b)?),
            E::Equal(a, b) => E::Equal(child(a)?, child(b)?),
            E::SameTerm(a, b) => E::SameTerm(child(a)?, child(b)?),
            E::Less(a, b) => E::Less(child(a)?, child(b)?),
            E::LessOrEqual(a, b) => E::LessOrEqual(child(a)?, child(b)?),
            E::Greater(a, b) => E::Greater(child(a)?, child(b)?),
            E::GreaterOrEqual(a, b) => E::GreaterOrEqual(child(a)?, child(b)?),
            E::Add(a, b) => E::Add(child(a)?, child(b)?),
            E::Subtract(a, b) => E::Subtract(child(a)?, child(b)?),
            E::Multiply(a, b) => E::Multiply(child(a)?, child(b)?),
            E::Divide(a, b) => E::Divide(child(a)?, child(b)?),
            E::In(a, list) => E::In(child(a)?, children(list)?),
            E::FunctionCall(f, args) => E::FunctionCall(f.clone(), children(args)?),
        };
        if let E::In(a, list) = &node {
            let value = |e| self.engine_value(e, row);
            let mut members = std::iter::once(&**a).chain(list);
            if members.try_fold(false, |any, e| Ok(any | value(e)?.is_some_and(|t| far(&t))))? {
                let equal = |b: &E| E::Equal(a.clone(), Box::new(b.clone()));
                let test = list
                    .iter()
                    .map(equal)
                    .reduce(|a, b| E::Or(a.into(), b.into()));
                return self.exact(&test.expect("nonempty list"), row);
            }
            return Ok(node);
        }
        if let Some((op, a, b)) = comparison(&node) {
            let pair = self.engine_value(a, row)?.zip(self.engine_value(b, row)?);
            let Some((x, y)) = pair.filter(|(x, y)| far(x) || far(y)) else {
                return Ok(node);
            };
            let source = |term| Source {
                term: Some(term),
                blank: None,
            };
            let value = direct(op, source(&x), source(&y))?;
            return Ok(value.map_or(node, |v| E::Literal(v.into())));
        }
        let Some((op, args)) = operation(&node) else {
            if let E::FunctionCall(_, args) = &node {
                if let [arg] = args.as_slice() {
                    if let Some(term) = self.engine_value(arg, row)? {
                        check_calendar(&node, &term)?;
                    }
                }
            }
            return Ok(node);
        };
        let mut operands = Vec::with_capacity(args.len());
        for arg in args {
            let Some(term) = self.engine_value(arg, row)? else {
                return Ok(node);
            };
            operands.push(term);
        }
        let value = evaluate(op, &operands[0], operands.get(1))?;
        // The engine agrees on every other operation, and its own result
        // keeps the documented spelling.
        let exact = value.filter(|v| wide(v) || operands.iter().any(wide));
        Ok(exact.and_then(expression).unwrap_or(node))
    }

    /// The rows of a GROUP over a literal VALUES block. `names` lists its
    /// grouping variables and then its aggregates.
    pub(super) fn exact_group(
        &self,
        graph: &Graph,
        names: Vec<Variable>,
        group: &G,
    ) -> Result<Vec<Vec<Option<Term>>>, Error> {
        let mut group = group.clone();
        let G::Group {
            inner,
            variables,
            aggregates,
        } = &mut group
        else {
            unreachable!("aggregate pattern")
        };
        let G::Values {
            variables: columns,
            bindings,
        } = &mut **inner
        else {
            unreachable!("literal VALUES bag")
        };
        // Compute the members of each aggregate first. A failed member is an
        // error of SUM and AVG, which no longer see an expression.
        let source = (columns.clone(), bindings.clone());
        for (i, (_, aggregate)) in aggregates.iter_mut().enumerate() {
            let AggregateExpression::FunctionCall { name, expr, .. } = aggregate else {
                continue;
            };
            if matches!(expr, E::Variable(_)) {
                continue;
            }
            let mut members = Vec::with_capacity(source.1.len());
            let mut rounded = false;
            for values in &source.1 {
                let row = Row {
                    graph,
                    variables: &source.0,
                    values,
                };
                let exact = self.exact(expr, row)?;
                rounded |= exact != *expr;
                members.push(self.engine_value(&exact, row)?);
            }
            if !rounded {
                continue;
            }
            let total = matches!(name, AggregateFunction::Sum | AggregateFunction::Avg);
            let unbound = matches!(expr, E::Coalesce(_) | E::If(..));
            let failed = (total && !unbound).then(|| Literal::new_simple_literal("").into());
            let column = Variable::new_unchecked(format!("#member-{i}"));
            columns.push(column.clone());
            for (row, member) in bindings.iter_mut().zip(members) {
                row.push(
                    member
                        .and_then(|t| GroundTerm::try_from(t).ok())
                        .or_else(|| failed.clone()),
                );
            }
            *expr = E::Variable(column);
        }
        let (variables, aggregates) = (variables.clone(), aggregates.clone());
        let (columns, bindings) = (columns.clone(), bindings.clone());
        let mut rows = self.public_rows(graph, names, group)?;
        for row in &mut rows {
            for (i, (_, aggregate)) in aggregates.iter().enumerate() {
                let AggregateExpression::FunctionCall {
                    name:
                        name @ (AggregateFunction::Sum
                        | AggregateFunction::Avg
                        | AggregateFunction::Min
                        | AggregateFunction::Max),
                    expr,
                    distinct,
                } = aggregate
                else {
                    continue;
                };
                let mut members = vec![];
                for values in &bindings {
                    let key = variables.iter().map(|v| {
                        let i = columns.iter().position(|c| c == v)?;
                        values[i].clone().map(Term::from)
                    });
                    if !key.eq(row[..variables.len()].iter().cloned()) {
                        continue;
                    }
                    let value = self.engine_value(
                        expr,
                        Row {
                            graph,
                            variables: &columns,
                            values,
                        },
                    )?;
                    if value.is_some() && !(*distinct && members.contains(&value)) {
                        members.push(value);
                    }
                }
                if matches!(name, AggregateFunction::Min | AggregateFunction::Max) {
                    for term in members.iter().flatten() {
                        if let Term::Literal(l) = term {
                            place(l.value(), l.datatype().as_str())?;
                        }
                    }
                    continue;
                }
                let cell = &mut row[variables.len() + i];
                let average = matches!(name, AggregateFunction::Avg);
                if let Some(total) = total(members.iter().flatten(), average, cell.is_some())? {
                    *cell = Some(total);
                }
            }
        }
        Ok(rows)
    }
}

/// The exact aggregate if the engine's leaves its integer tier. `defined`
/// states whether the engine found a number for every member.
fn total<'a>(
    members: impl Iterator<Item = &'a Term> + Clone,
    average: bool,
    defined: bool,
) -> Result<Option<Term>, Error> {
    if !defined {
        let mut outside = false;
        for term in members {
            let Term::Literal(l) = term else {
                return Ok(None);
            };
            if Number::of(l).is_none() {
                if !plain(l) {
                    return Ok(None);
                }
                outside = true;
            }
        }
        return if outside { Err(beyond()) } else { Ok(None) };
    }
    let mut sum = Number::integer(0);
    let mut count = 0;
    let mut rounded = false;
    for term in members {
        let Term::Literal(l) = term else {
            return Ok(None);
        };
        let Some(value) = Number::of(l) else {
            return Ok(None);
        };
        sum = sum.binop(value, ArithOp::Add)?.expect("numeric sum");
        rounded |= value.wide() || sum.wide();
        count += 1;
    }
    if average && count != 0 {
        sum = sum
            .binop(Number::integer(count), ArithOp::Div)?
            .expect("nonzero count");
    }
    Ok(rounded.then(|| result(sum, !average)))
}
