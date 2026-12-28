//! The SPARQL value of an expression over public terms.
//!
//! The planner folds constants and compiles an expression once per tuple of a
//! public domain. Both take the value from here. Every operation is the one
//! that the holder's evaluator applies to a private term.
use super::{scalar::comparison, Builder};
use crate::{
    lexical,
    numeric::{beyond, plain, result, Number},
    plan::{Compare, TermOp},
    temporal::place,
    value::{self, logical},
    Error,
};
use oxrdf::{Literal, Term, Variable};
use spargebra::algebra::{
    AggregateExpression, AggregateFunction, Expression as E, Function as F, GraphPattern as G,
};
use spargebra::term::GroundTerm;
use sparq_core::Graph;
use sparq_substrate::numeric::ArithOp;

/// The operation of a function on RDF terms.
pub(super) fn function(function: &F) -> Option<TermOp> {
    Some(match function {
        F::Abs => TermOp::Abs,
        F::Round => TermOp::Round,
        F::Ceil => TermOp::Ceil,
        F::Floor => TermOp::Floor,
        F::Str => TermOp::Str,
        F::Lang => TermOp::Lang,
        F::Datatype => TermOp::Datatype,
        F::StrLen => TermOp::StrLen,
        F::EncodeForUri => TermOp::EncodeForUri,
        F::Iri => TermOp::MakeIri,
        F::UCase => TermOp::UCase,
        F::LCase => TermOp::LCase,
        F::Regex => TermOp::Regex,
        F::Replace => TermOp::Replace,
        F::StrStarts => TermOp::StrStarts,
        F::StrEnds => TermOp::StrEnds,
        F::Contains => TermOp::Contains,
        F::StrBefore => TermOp::StrBefore,
        F::StrAfter => TermOp::StrAfter,
        F::Concat => TermOp::Concat,
        F::LangMatches => TermOp::LangMatches,
        F::StrLang => TermOp::StrLang,
        F::StrDt => TermOp::StrDt,
        F::SubStr => TermOp::SubStr,
        F::Sha256 => TermOp::Sha256,
        F::Sha384 => TermOp::Sha384,
        F::Sha512 => TermOp::Sha512,
        F::Year => TermOp::Year,
        F::Month => TermOp::Month,
        F::Day => TermOp::Day,
        F::Hours => TermOp::Hours,
        F::Minutes => TermOp::Minutes,
        F::Seconds => TermOp::Seconds,
        F::Tz => TermOp::Tz,
        F::Timezone => TermOp::Timezone,
        F::Custom(iri) => {
            use oxrdf::vocab::xsd;
            match iri.as_ref() {
                xsd::INTEGER => TermOp::CastInteger,
                xsd::DECIMAL => TermOp::CastDecimal,
                xsd::FLOAT => TermOp::CastFloat,
                xsd::DOUBLE => TermOp::CastDouble,
                xsd::BOOLEAN => TermOp::CastBoolean,
                xsd::STRING => TermOp::CastString,
                xsd::DATE_TIME => TermOp::DateTime,
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// One solution of a public domain.
#[derive(Clone, Copy)]
pub(super) struct Row<'a> {
    pub(super) variables: &'a [Variable],
    pub(super) values: &'a [Option<GroundTerm>],
    /// The base IRI of the query, or an empty string.
    pub(super) base: &'a str,
}

impl Row<'_> {
    fn variable(&self, v: &Variable) -> Option<Term> {
        let column = self.variables.iter().position(|x| x == v)?;
        self.values[column].clone().map(Term::from)
    }

    fn call(&self, op: TermOp, args: &[&E]) -> Result<Option<Term>, Error> {
        let mut terms = Vec::with_capacity(args.len());
        for arg in args {
            let Some(term) = self.value(arg)? else {
                return Ok(None);
            };
            terms.push(term);
        }
        lexical::call(op, &terms.iter().collect::<Vec<_>>())
    }

    /// The value of a pure expression, or `None` for a SPARQL error. A
    /// conditional evaluates only the branch that it selects, so an unused
    /// branch cannot refuse the query.
    pub(super) fn value(&self, e: &E) -> Result<Option<Term>, Error> {
        let boolean = |b: bool| Term::from(Literal::from(b));
        if let Some((op, a, b)) = comparison(e) {
            return Ok(self.compare(op, self.value(a)?, b)?.map(boolean));
        }
        Ok(match e {
            E::Literal(l) => Some(l.clone().into()),
            E::NamedNode(n) => Some(n.clone().into()),
            E::Variable(v) => self.variable(v),
            E::Bound(v) => Some(boolean(self.variable(v).is_some())),
            E::Not(a) => self.boolean(a)?.map(|b| boolean(!b)),
            E::And(a, b) | E::Or(a, b) => {
                let decisive = matches!(e, E::Or(..));
                any(
                    [a, b].map(|x| move || self.boolean(x)).into_iter(),
                    decisive,
                )?
                .map(boolean)
            }
            // A match decides a list whatever the other members are.
            E::In(a, list) => {
                let a = if list.is_empty() {
                    None
                } else {
                    self.value(a)?
                };
                any(
                    list.iter()
                        .map(|b| || self.compare(Compare::Equal, a.clone(), b)),
                    true,
                )?
                .map(boolean)
            }
            E::If(c, yes, no) => match self.boolean(c)? {
                Some(true) => self.value(yes)?,
                Some(false) => self.value(no)?,
                None => None,
            },
            E::Coalesce(args) => {
                for arg in args {
                    if let Some(term) = self.value(arg)? {
                        return Ok(Some(term));
                    }
                }
                None
            }
            E::SameTerm(a, b) => {
                let pair = self.value(a)?.zip(self.value(b)?);
                pair.map(|(a, b)| boolean(a == b))
            }
            E::Add(a, b) => self.call(TermOp::Add, &[a, b])?,
            E::Subtract(a, b) => self.call(TermOp::Sub, &[a, b])?,
            E::Multiply(a, b) => self.call(TermOp::Mul, &[a, b])?,
            E::Divide(a, b) => self.call(TermOp::Div, &[a, b])?,
            E::UnaryMinus(a) => self.call(TermOp::Negative, &[a])?,
            E::UnaryPlus(a) => self.call(TermOp::Positive, &[a])?,
            E::FunctionCall(f, args) => self.function(f, args)?,
            E::Exists(_) => return Err(Error::Unsupported("EXISTS in a public value".into())),
            _ => unreachable!("comparison"),
        })
    }

    fn function(&self, f: &F, args: &[E]) -> Result<Option<Term>, Error> {
        let kind = |test: fn(&Term) -> bool| {
            Ok(self
                .value(&args[0])?
                .map(|t| Literal::from(test(&t)).into()))
        };
        match f {
            F::IsIri => kind(|t| matches!(t, Term::NamedNode(_))),
            F::IsBlank => kind(|t| matches!(t, Term::BlankNode(_))),
            F::IsLiteral => kind(|t| matches!(t, Term::Literal(_))),
            F::IsNumeric => kind(|t| matches!(t, Term::Literal(l) if value::is_number(l))),
            F::Concat => {
                let mut terms = Vec::with_capacity(args.len());
                for arg in args {
                    let term = self.value(arg)?;
                    let Some(term) = term.filter(|t| lexical::text_literal(t).is_some()) else {
                        return Ok(None);
                    };
                    terms.push(term);
                }
                let Some(first) = terms.first().cloned() else {
                    return Ok(Some(Literal::new_simple_literal("").into()));
                };
                terms[1..].iter().try_fold(Some(first), |text, next| {
                    let text = text.expect("concatenation of strings");
                    lexical::call(TermOp::Concat, &[&text, next])
                })
            }
            _ => {
                let op = function(f).ok_or_else(|| Error::Unsupported(f.to_string()))?;
                let base = E::Literal(Literal::new_simple_literal(self.base));
                let mut args: Vec<_> = args.iter().collect();
                if op == TermOp::MakeIri {
                    args.push(&base);
                }
                self.call(op, &args)
            }
        }
    }

    fn compare(&self, op: Compare, a: Option<Term>, b: &E) -> Result<Option<bool>, Error> {
        let Some((a, b)) = a.zip(self.value(b)?) else {
            return Ok(None);
        };
        value::compare(op, (&a).into(), (&b).into())
    }

    fn boolean(&self, e: &E) -> Result<Option<bool>, Error> {
        let term = self.value(e)?;
        Ok(term.and_then(|t| value::effective_boolean((&t).into())))
    }
}

/// `||` over the arms, or `&&` if false is decisive. A decisive arm gives the
/// value even if another arm is outside the supported range.
fn any<A: FnOnce() -> Result<Option<bool>, Error>>(
    arms: impl Iterator<Item = A>,
    decisive: bool,
) -> Result<Option<bool>, Error> {
    let mut result = Ok(Some(!decisive));
    for arm in arms {
        let arm = arm();
        if matches!(arm, Ok(Some(b)) if b == decisive) {
            return arm;
        }
        result = result.and_then(|r| Ok(logical(r, arm?, decisive)));
    }
    result
}

impl Builder {
    pub(super) fn base(&self) -> &str {
        self.scalar_query.base_iri().map_or("", |iri| iri.as_str())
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
            for values in &source.1 {
                let row = Row {
                    variables: &source.0,
                    values,
                    base: self.base(),
                };
                members.push(row.value(expr)?);
            }
            let total = matches!(name, AggregateFunction::Sum | AggregateFunction::Avg);
            let failed = total.then(|| Literal::new_simple_literal("").into());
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
                    let row = Row {
                        variables: &columns,
                        values,
                        base: self.base(),
                    };
                    let value = row.value(expr)?;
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
