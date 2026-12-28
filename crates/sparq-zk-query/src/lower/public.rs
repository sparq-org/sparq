//! The SPARQL value of an expression over public terms.
//!
//! The planner folds constants and compiles an expression once per tuple of a
//! public domain. Both take the value from here. Every operation is the one
//! that the holder's evaluator applies to a private term.
use super::{scalar::comparison, Builder};
use crate::{
    interp_closed_group::{extremum, total},
    lexical,
    plan::{Compare, TermOp},
    value::{self, logical},
    Error,
};
use oxrdf::{Literal, Term, Variable};
use spargebra::algebra::{AggregateExpression, AggregateFunction, Expression as E, Function as F};
use spargebra::term::GroundTerm;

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

    /// The rows of a group over a literal VALUES block, one per group in
    /// order of first occurrence: its keys and then its aggregates.
    pub(super) fn exact_group(
        &self,
        (columns, bindings): (&[Variable], &[Vec<Option<GroundTerm>>]),
        keys: &[Variable],
        aggregates: &[(Variable, AggregateExpression)],
    ) -> Result<Vec<Vec<Option<Term>>>, Error> {
        use AggregateFunction::{Avg, Count, Max, Min, Sum};
        let mut groups: Vec<(Vec<Option<Term>>, Vec<Row>)> = vec![];
        if keys.is_empty() {
            groups.push((vec![], vec![]));
        }
        for values in bindings {
            let row = Row {
                variables: columns,
                values,
                base: self.base(),
            };
            let key = keys.iter().map(|v| row.variable(v)).collect::<Vec<_>>();
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, members)) => members.push(row),
                None => groups.push((key, vec![row])),
            }
        }
        for (output, rows) in &mut groups {
            for (_, aggregate) in aggregates {
                let (name, expr, distinct) = match aggregate {
                    AggregateExpression::CountSolutions { distinct } => {
                        let mut values: Vec<_> = rows.iter().map(|r| r.values).collect();
                        if *distinct {
                            first_of_equal(&mut values);
                        }
                        output.push(Some(Literal::from(values.len() as i64).into()));
                        continue;
                    }
                    AggregateExpression::FunctionCall {
                        name,
                        expr,
                        distinct,
                    } => (name, expr, *distinct),
                };
                let mut values = rows
                    .iter()
                    .map(|row| row.value(expr))
                    .collect::<Result<Vec<_>, _>>()?;
                if distinct {
                    first_of_equal(&mut values);
                }
                let members: Vec<_> = values.iter().map(Option::as_ref).collect();
                output.push(match name {
                    Count => Some(Literal::from(members.iter().flatten().count() as i64).into()),
                    Sum | Avg => total(*name == Avg, &members)?,
                    Min | Max => extremum(*name == Max, &members)?.and_then(|i| values[i].clone()),
                    _ => unreachable!("folded aggregate"),
                });
            }
        }
        Ok(groups.into_iter().map(|(row, _)| row).collect())
    }
}

/// DISTINCT keeps the first of equal terms.
fn first_of_equal<T: PartialEq>(values: &mut Vec<T>) {
    let mut kept: Vec<T> = Vec::with_capacity(values.len());
    for value in values.drain(..) {
        if !kept.contains(&value) {
            kept.push(value);
        }
    }
    *values = kept;
}
