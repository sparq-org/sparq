//! Initial expressions occupy a separate seam from lane D's expression compiler.

use super::Builder;
use crate::{plan::*, Error};
use spargebra::{
    algebra::{
        AggregateExpression, AggregateFunction as Agg, Expression, Function, GraphPattern,
        OrderExpression,
    },
    term::{NamedNodePattern, TermPattern, Variable},
};
use sparq_merkle_suite::keys::key_class;

impl Builder {
    pub(super) fn slot(&mut self, term: &TermPattern) -> Result<Slot, Error> {
        Ok(match term {
            TermPattern::Variable(v) => Slot::Variable(self.variable(v.as_str())),
            TermPattern::NamedNode(n) => {
                Slot::Parameter(self.parameter(Parameter::Term(n.clone().into())))
            }
            TermPattern::Literal(n) => {
                Slot::Parameter(self.parameter(Parameter::Term(n.clone().into())))
            }
            TermPattern::BlankNode(b) => {
                // Parser-generated anonymous and list labels are randomized. Only
                // first occurrence order enters the plan or the variable names.
                let next = self.blanks.len();
                let name = format!("#blank#{next}");
                let v = if let Some(v) = self.blanks.get(b.as_str()) {
                    *v
                } else {
                    let v = self.variable(&name);
                    self.blanks.insert(b.as_str().into(), v);
                    v
                };
                Slot::Variable(v)
            }
            TermPattern::Triple(_) => return Err(Error::Excluded("triple term".into())),
        })
    }
    pub(super) fn named_slot(&mut self, term: &NamedNodePattern) -> Slot {
        match term {
            NamedNodePattern::Variable(v) => Slot::Variable(self.variable(v.as_str())),
            NamedNodePattern::NamedNode(n) => {
                Slot::Parameter(self.parameter(Parameter::Term(n.clone().into())))
            }
        }
    }
    pub(super) fn expression(&mut self, e: &Expression) -> Result<Expr, Error> {
        use Expression as E;
        if let Some(constant) = signed_constant(e) {
            return Ok(Expr::Term(match constant {
                SignedConstant::Value(term) => {
                    Slot::Parameter(self.parameter(Parameter::Term(term.into())))
                }
                // No SPARQL variable can have this name. A missing slot is an
                // expression error in both evaluators, including under NOT.
                SignedConstant::Invalid => Slot::Variable(self.variable("#invalid-numeric")),
            }));
        }
        let boxed = |s: &mut Self, e: &E| s.expression(e).map(Box::new);
        Ok(match e {
            E::Variable(v) => Expr::Term(Slot::Variable(self.variable(v.as_str()))),
            E::NamedNode(n) => Expr::Term(Slot::Parameter(
                self.parameter(Parameter::Term(n.clone().into())),
            )),
            E::Literal(n) => Expr::Term(Slot::Parameter(
                self.parameter(Parameter::Term(n.clone().into())),
            )),
            E::Equal(a, b) => Expr::Compare(Compare::Equal, boxed(self, a)?, boxed(self, b)?),
            E::Less(a, b) => Expr::Compare(Compare::Less, boxed(self, a)?, boxed(self, b)?),
            E::LessOrEqual(a, b) => {
                Expr::Compare(Compare::LessOrEqual, boxed(self, a)?, boxed(self, b)?)
            }
            E::Greater(a, b) => Expr::Compare(Compare::Greater, boxed(self, a)?, boxed(self, b)?),
            E::GreaterOrEqual(a, b) => {
                Expr::Compare(Compare::GreaterOrEqual, boxed(self, a)?, boxed(self, b)?)
            }
            E::And(a, b) => Expr::And(boxed(self, a)?, boxed(self, b)?),
            E::Or(a, b) => Expr::Or(boxed(self, a)?, boxed(self, b)?),
            E::Not(a) => Expr::Not(boxed(self, a)?),
            E::In(a, bs) => {
                if bs.len() > IN_CAPACITY {
                    return Err(Error::Capacity("IN list".into()));
                }
                let constants = bs
                    .iter()
                    .map(|b| match b {
                        E::NamedNode(n) => Some(oxrdf::Term::NamedNode(n.clone())),
                        E::Literal(l) => Some(oxrdf::Term::Literal(l.clone())),
                        _ => match signed_constant(b)? {
                            SignedConstant::Value(l) => Some(oxrdf::Term::Literal(l)),
                            SignedConstant::Invalid => None,
                        },
                    })
                    .collect::<Option<Vec<_>>>();
                if let Some(constants) = constants {
                    let value = boxed(self, a)?;
                    let start = self.plan.parameters.len() as u32;
                    for i in 0..IN_CAPACITY {
                        let term = constants.get(i).cloned().unwrap_or_else(|| {
                            oxrdf::Literal::new_typed_literal(
                                "0",
                                oxrdf::NamedNode::new_unchecked(
                                    "http://www.w3.org/2001/XMLSchema#integer",
                                ),
                            )
                            .into()
                        });
                        self.parameter(Parameter::Term(term));
                    }
                    let count = self.parameter(Parameter::Index(constants.len() as u32));
                    Expr::InList {
                        value,
                        start,
                        count,
                    }
                } else {
                    Expr::In(
                        boxed(self, a)?,
                        bs.iter()
                            .map(|b| self.expression(b))
                            .collect::<Result<_, _>>()?,
                    )
                }
            }
            E::Bound(v) => {
                let var = self.variable(v.as_str());
                self.call(TermOp::Bound, vec![Expr::Term(Slot::Variable(var))])
            }
            E::SameTerm(a, b) => {
                let args = vec![self.expression(a)?, self.expression(b)?];
                self.call(TermOp::SameTerm, args)
            }
            E::FunctionCall(f, args) => {
                let op = match f {
                    Function::IsIri => TermOp::Iri,
                    Function::IsBlank => TermOp::Blank,
                    Function::IsLiteral => TermOp::Literal,
                    Function::IsNumeric => TermOp::Numeric,
                    _ => {
                        return self
                            .constant_scalar(e)?
                            .ok_or_else(|| Error::Unsupported(f.to_string()))
                    }
                };
                let arg = self.expression(&args[0])?;
                self.call(op, vec![arg])
            }
            E::Exists(_) => return Err(Error::Unsupported("EXISTS / NOT EXISTS".into())),
            E::If(c, yes, no) => {
                let args = vec![
                    self.expression(c)?,
                    self.expression(yes)?,
                    self.expression(no)?,
                ];
                self.call(TermOp::If, args)
            }
            E::Coalesce(args) => self.coalesce(args, Self::expression)?,
            E::Add(_, _)
            | E::Subtract(_, _)
            | E::Multiply(_, _)
            | E::Divide(_, _)
            | E::UnaryPlus(_)
            | E::UnaryMinus(_) => {
                return self
                    .constant_scalar(e)?
                    .ok_or_else(|| Error::Unsupported(format!("arithmetic expression {e}")))
            }
        })
    }
}

pub(super) enum SignedConstant {
    Value(oxrdf::Literal),
    Invalid,
}

// Adjacent signs are part of a literal. Fold actual unary operators only
// on public constants, keeping the lexical form observable through BIND.
pub(super) fn signed_constant(e: &Expression) -> Option<SignedConstant> {
    use Expression as E;
    let (negative, child) = match e {
        E::UnaryPlus(e) => (false, e.as_ref()),
        E::UnaryMinus(e) => (true, e.as_ref()),
        _ => return None,
    };
    let literal = match child {
        E::Literal(l) => l.clone(),
        _ => match signed_constant(child)? {
            SignedConstant::Value(l) => l,
            SignedConstant::Invalid => return Some(SignedConstant::Invalid),
        },
    };
    let local = literal
        .datatype()
        .as_str()
        .strip_prefix("http://www.w3.org/2001/XMLSchema#")?;
    if !matches!(local, "integer" | "decimal" | "float" | "double") {
        return None;
    }
    // Validate before changing even one sign. A valid number outside the
    // key range must still reach the normal capacity check.
    if sparq_merkle_suite::comparison_key(&literal)[0] == key_class::NONE {
        return Some(SignedConstant::Invalid);
    }
    if !negative {
        return Some(SignedConstant::Value(literal));
    }
    // Use the engine's numeric tower. Refuse a lossy overflow promotion.
    let number = sparq_substrate::numeric::Num::of_literal(&literal)?.neg();
    if number.datatype() != literal.datatype() {
        return None;
    }
    let mut lexical = number.lexical();
    // Computed decimals retain at least their first fractional digit.
    if local == "decimal" {
        if let Some(point) = lexical.find('.') {
            lexical.truncate(lexical.trim_end_matches('0').len().max(point + 2));
        }
    }
    Some(SignedConstant::Value(oxrdf::Literal::new_typed_literal(
        lexical,
        literal.datatype().into_owned(),
    )))
}

// Inspect excluded functions even when they sit below an operator admitted in a later stage.
fn check_expression<'a>(e: &'a Expression, reads: &mut Vec<&'a Variable>) -> Result<(), Error> {
    use Expression as E;
    match e {
        E::FunctionCall(f, args) => {
            if matches!(
                f,
                Function::Triple
                    | Function::Subject
                    | Function::Predicate
                    | Function::Object
                    | Function::IsTriple
            ) {
                return Err(Error::Excluded(f.to_string()));
            }
            if matches!(
                f,
                Function::Now | Function::Rand | Function::Uuid | Function::StrUuid
            ) || matches!(f, Function::BNode) && args.is_empty()
            {
                return Err(Error::Excluded(f.to_string()));
            }
            for arg in args {
                check_expression(arg, reads)?;
            }
        }
        E::Or(a, b)
        | E::And(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => {
            check_expression(a, reads)?;
            check_expression(b, reads)?;
        }
        E::In(a, bs) => {
            check_expression(a, reads)?;
            for b in bs {
                check_expression(b, reads)?;
            }
        }
        E::If(a, b, c) => {
            check_expression(a, reads)?;
            check_expression(b, reads)?;
            check_expression(c, reads)?;
        }
        E::Coalesce(args) => {
            for a in args {
                check_expression(a, reads)?;
            }
        }
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => check_expression(a, reads)?,
        E::Exists(g) => check_pattern(g, PatternUse::Existence, reads)?,
        E::Literal(literal) => check_term(&literal.clone().into())?,
        E::Variable(v) | E::Bound(v) => reads.push(v),
        E::NamedNode(_) => {}
    }
    Ok(())
}

fn check_term(term: &oxrdf::Term) -> Result<(), Error> {
    match term {
        oxrdf::Term::Triple(_) => Err(Error::Excluded("triple term".into())),
        oxrdf::Term::Literal(literal) if literal.direction().is_some() => {
            Err(Error::Unsupported("directional literal".into()))
        }
        _ => Ok(()),
    }
}

fn check_pattern_term(term: &TermPattern) -> Result<(), Error> {
    match term {
        TermPattern::Triple(_) => Err(Error::Excluded("triple term".into())),
        TermPattern::Literal(literal) => check_term(&literal.clone().into()),
        _ => Ok(()),
    }
}

pub(super) fn check_exclusions(g: &GraphPattern) -> Result<(), Error> {
    check_pattern(g, PatternUse::OutsideExists, &mut Vec::new())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PatternUse<'a> {
    OutsideExists,
    // Columns supplying an EXISTS expression, including through aliases.
    Capture(&'a [&'a Variable]),
    // A group or graph selector can also observe other input columns.
    CaptureInput,
    Existence,
    Cardinality,
    Bindings,
}

impl PatternUse<'_> {
    fn captures(self, variable: &Variable) -> bool {
        match self {
            Self::Capture(vars) => vars.contains(&variable),
            Self::CaptureInput => true,
            _ => false,
        }
    }

    fn required_columns<'a>(
        self,
        input: &'a GraphPattern,
        reads: &[&Variable],
    ) -> Vec<&'a Variable> {
        let mut required = Vec::new();
        input.on_in_scope_variable(|v| {
            if self.captures(v) || reads.contains(&v) {
                required.push(v);
            }
        });
        required
    }

    fn read_bindings(self) -> Self {
        match self {
            Self::OutsideExists => self,
            Self::Capture(_) | Self::CaptureInput => Self::CaptureInput,
            _ => Self::Bindings,
        }
    }
}

// FILTER is evaluated after the BINDs in its group. Its own reads can
// affect the answer even when the EXISTS test was assigned to a variable.
fn binds_exists(mut input: &GraphPattern) -> bool {
    while let GraphPattern::Extend {
        inner, expression, ..
    } = input
    {
        if super::closed::has_exists(expression) {
            return true;
        }
        input = inner;
    }
    false
}

fn check_pattern<'a>(
    g: &'a GraphPattern,
    usage: PatternUse<'_>,
    reads: &mut Vec<&'a Variable>,
) -> Result<(), Error> {
    use GraphPattern as G;
    // Collect reads at the leaves, before a projection or MINUS can hide
    // them from the output schema. Nested expressions share this walk.
    if matches!(g, G::Bgp { .. } | G::Path { .. } | G::Values { .. }) {
        g.on_in_scope_variable(|v| reads.push(v));
    }
    match g {
        G::Service { .. } => return Err(Error::Excluded("SERVICE".into())),
        G::Lateral { left, right } => {
            check_pattern(left, usage.read_bindings(), reads)?;
            check_pattern(right, usage.read_bindings(), reads)?;
        }
        G::Union { left, right } => {
            check_pattern(left, usage, reads)?;
            check_pattern(right, usage, reads)?;
        }
        G::Join { left, right } | G::Minus { left, right } | G::LeftJoin { left, right, .. } => {
            let start = reads.len();
            let optional = matches!(g, G::LeftJoin { .. });
            let mut condition_captures = false;
            if let G::LeftJoin {
                expression: Some(e),
                ..
            } = g
            {
                check_expression(e, reads)?;
                condition_captures = super::closed::has_exists(e);
            }
            if matches!(usage, PatternUse::Capture(_))
                || (usage == PatternUse::OutsideExists && condition_captures)
            {
                // A lifted condition sees the merged row. Combine its reads
                // with later captures before deciding whether LIMIT 1 is inert.
                let [mut left_columns, mut right_columns] =
                    [left, right].map(|p| usage.required_columns(p, &reads[start..]));
                // At most one right match preserves each left occurrence.
                let independent = optional
                    && right_columns.is_empty()
                    && matches!(
                        **right,
                        G::Slice {
                            length: Some(1),
                            ..
                        }
                    );
                if !independent {
                    // Only shared columns can change compatibility. Unrelated
                    // aggregate outputs do not determine which rows match.
                    let mut left_vars = Vec::new();
                    left.on_in_scope_variable(|v| left_vars.push(v));
                    right.on_in_scope_variable(|v| {
                        if left_vars.contains(&v) {
                            left_columns.push(v);
                            right_columns.push(v);
                        }
                    });
                }
                for (input, columns, unrelated) in [
                    (left, left_columns, false),
                    (right, right_columns, independent),
                ] {
                    let operand = if unrelated
                        || (usage == PatternUse::OutsideExists && columns.is_empty())
                    {
                        PatternUse::OutsideExists
                    } else {
                        PatternUse::Capture(&columns)
                    };
                    check_pattern(input, operand, reads)?;
                }
            } else {
                // A left join is nonempty exactly when its left input is.
                // Counting its rows (e.g. for OFFSET) can still observe matches.
                let operand = if optional && usage == PatternUse::Existence {
                    usage
                } else {
                    usage.read_bindings()
                };
                check_pattern(left, operand, reads)?;
                check_pattern(right, operand, reads)?;
            }
        }
        G::Filter { inner, expr }
        | G::Extend {
            inner,
            expression: expr,
            ..
        } => {
            let start = reads.len();
            check_expression(expr, reads)?;
            // Filters can remove a row. An extension only contributes its
            // inputs if its target is needed or it tests EXISTS itself.
            let filter = matches!(g, G::Filter { .. });
            let observe = match usage {
                PatternUse::OutsideExists => {
                    super::closed::has_exists(expr) || (filter && binds_exists(inner))
                }
                PatternUse::Capture(_) => {
                    filter
                        || matches!(g, G::Extend { variable, .. } if usage.captures(variable))
                        || super::closed::has_exists(expr)
                }
                _ => false,
            };
            let required = if observe {
                usage.required_columns(inner, &reads[start..])
            } else {
                vec![]
            };
            let operand = if !required.is_empty() {
                PatternUse::Capture(&required)
            } else if filter {
                usage.read_bindings()
            } else {
                usage
            };
            check_pattern(inner, operand, reads)?;
        }
        G::OrderBy { inner, expression } => {
            check_pattern(inner, usage.read_bindings(), reads)?;
            for OrderExpression::Asc(e) | OrderExpression::Desc(e) in expression {
                check_expression(e, reads)?;
            }
        }
        G::Group {
            inner, aggregates, ..
        } => {
            check_pattern(inner, usage.read_bindings(), reads)?;
            for (output, agg) in aggregates {
                if let AggregateExpression::FunctionCall { name, expr, .. } = agg {
                    check_expression(expr, reads)?;
                    // SAMPLE and value-equal extrema can choose distinct RDF
                    // terms under engine input order and canonical encoding order.
                    if usage.captures(output) && matches!(name, Agg::Sample | Agg::Min | Agg::Max) {
                        return Err(Error::Unsupported(
                            "SAMPLE/MIN/MAX with observable bindings in EXISTS".into(),
                        ));
                    }
                }
            }
        }
        G::Graph {
            name: NamedNodePattern::Variable(v),
            inner,
        } => {
            reads.push(v);
            // The graph name must be compatible with the child's binding.
            check_pattern(inner, usage.read_bindings(), reads)?;
        }
        G::Distinct { inner } | G::Reduced { inner } if usage == PatternUse::Cardinality => {
            check_pattern(inner, usage.read_bindings(), reads)?;
        }
        G::Graph { inner, .. }
        | G::Project { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner } => check_pattern(inner, usage, reads)?,
        G::Slice {
            inner,
            start,
            length,
        } => {
            // EXISTS tests emptiness. OFFSET makes it depend on the child count,
            // and an intervening DISTINCT can make that count depend on bindings.
            let input_usage = match (usage, length) {
                (PatternUse::OutsideExists, _) => usage,
                (PatternUse::Capture(_) | PatternUse::CaptureInput, Some(0)) => {
                    PatternUse::OutsideExists
                }
                (_, Some(0)) => PatternUse::Existence,
                (PatternUse::Existence, _) if *start > 0 => PatternUse::Cardinality,
                _ => usage,
            };
            check_pattern(inner, input_usage, reads)?;
            if matches!(
                usage,
                PatternUse::Bindings | PatternUse::Capture(_) | PatternUse::CaptureInput
            ) && *length != Some(0)
                && (*start != 0 || length.is_some())
            {
                return Err(Error::Unsupported(
                    "LIMIT/OFFSET with observable bindings in EXISTS".into(),
                ));
            }
        }
        G::Bgp { patterns } => {
            for pattern in patterns {
                check_pattern_term(&pattern.subject)?;
                check_pattern_term(&pattern.object)?;
            }
        }
        G::Path {
            subject,
            path,
            object,
        } => {
            check_pattern_term(subject)?;
            check_pattern_term(object)?;
            if !matches!(
                usage,
                PatternUse::OutsideExists | PatternUse::Capture(_) | PatternUse::CaptureInput
            ) && !super::paths::is_fixed_bgp(path)
            {
                return Err(Error::Unsupported(
                    "residual property path in EXISTS".into(),
                ));
            }
        }
        G::Values { bindings, .. } => {
            for term in bindings.iter().flatten().flatten() {
                check_term(&term.clone().into())?;
            }
        }
    }
    Ok(())
}
